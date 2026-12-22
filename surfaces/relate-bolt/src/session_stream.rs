//! The streamed RUN and auto-commit result lifecycle (ADR-0682).

use std::collections::BTreeMap;
use std::time::Instant;

use relate::{Connection, Executed};

use crate::results::{fails_run, Body};
use crate::stream::{Ending, Finished, StreamBody, StreamHandle, Wait};

use super::session_batch::BatchPipeline;
use super::session_pages::{plan_batch_step, write_rows, BatchStep, RecordError, StreamStep};
use super::session_run::RunHeadline;
use super::*;

pub(super) struct AutoCommitResult {
    pub(super) body: AutoCommitBody,
    pub(super) streamed: Duration,
    pub(super) notification_config: NotificationConfig,
}

impl AutoCommitResult {
    pub(super) fn into_conn(self) -> Box<Connection> {
        self.body.into_conn()
    }

    pub(super) fn conn_mut(&mut self) -> Option<&mut Connection> {
        self.body.conn_mut()
    }
}

pub(super) enum AutoCommitBody {
    Stream(StreamBody),
    Buffered { conn: Box<Connection>, body: Body },
}

impl AutoCommitBody {
    pub(super) fn into_conn(self) -> Box<Connection> {
        match self {
            Self::Stream(stream) => stream.into_conn(),
            Self::Buffered { conn, .. } => conn,
        }
    }

    pub(super) fn conn_mut(&mut self) -> Option<&mut Connection> {
        match self {
            Self::Stream(stream) => stream.conn_mut(),
            Self::Buffered { conn, .. } => Some(conn),
        }
    }

    pub(super) fn initial_rows(&self) -> &[Vec<Value>] {
        match self {
            Self::Stream(StreamBody::Active { rows, .. }) => rows,
            Self::Stream(StreamBody::Finished { .. })
            | Self::Buffered {
                body: Body::Failed(_),
                ..
            } => &[],
            Self::Buffered {
                body: Body::Rows { result, .. },
                ..
            } => &result.rows,
        }
    }
}

pub(super) enum BufferedStage {
    Staged(Body, RunHeadline),
    EngineError(relate::Error),
    IoError(std::io::Error),
}

pub(super) enum AutoCommitStage {
    Staged(AutoCommitBody, RunHeadline),
    EngineError(Box<Connection>, relate::Error),
    Stalled(Box<Connection>),
    IoError(Box<Connection>, std::io::Error),
    Lost(std::io::Error),
}

pub(super) enum StreamConsume {
    Ended {
        conn: Box<Connection>,
        metadata: summary::Metadata,
    },
    HasMore(StreamBody),
    Failed {
        conn: Box<Connection>,
        error: relate::Error,
    },
    OverCap {
        conn: Box<Connection>,
    },
    Stalled {
        conn: Box<Connection>,
    },
    DepthExceeded {
        conn: Box<Connection>,
    },
}

pub(super) fn stage_buffered<W: Write>(
    conn: &mut Connection,
    stream: &mut W,
    cypher: &str,
    params: BTreeMap<String, Value>,
    config: &ConnConfig,
) -> BufferedStage {
    let staged = match crate::keepalive::run_statement(
        conn,
        stream,
        cypher,
        params,
        config.limits.keep_alive_interval,
    ) {
        Ok(Ok(staged)) => staged,
        Ok(Err(e)) => return BufferedStage::EngineError(e),
        Err(e) => return BufferedStage::IoError(e),
    };
    match into_tx_body(staged) {
        Ok((body, headline)) => BufferedStage::Staged(body, headline),
        Err(e) => BufferedStage::EngineError(e),
    }
}

pub(super) fn stage_auto_commit<W: Write>(
    mut conn: Box<Connection>,
    stream: &mut W,
    cypher: &str,
    params: BTreeMap<String, Value>,
    pipeline: BatchPipeline,
    config: &ConnConfig,
) -> AutoCommitStage {
    match pipeline {
        BatchPipeline::PipelinedPending | BatchPipeline::PipelinedArmed => {
            match stage_buffered(&mut conn, stream, cypher, params, config) {
                BufferedStage::Staged(body, headline) => {
                    AutoCommitStage::Staged(AutoCommitBody::Buffered { conn, body }, headline)
                }
                BufferedStage::EngineError(e) => AutoCommitStage::EngineError(conn, e),
                BufferedStage::IoError(e) => AutoCommitStage::IoError(conn, e),
            }
        }
        BatchPipeline::Single => stage_streamed(conn, stream, cypher, params, config),
    }
}

fn stage_streamed<W: Write>(
    conn: Box<Connection>,
    stream: &mut W,
    cypher: &str,
    params: BTreeMap<String, Value>,
    config: &ConnConfig,
) -> AutoCommitStage {
    if let Err(e) = crate::stream::require_interval(config.limits.keep_alive_interval) {
        return AutoCommitStage::IoError(conn, e);
    }
    let started = Instant::now();
    let namespace = conn.namespace();
    let mut handle = match StreamHandle::start(
        conn,
        cypher.to_string(),
        params,
        config.limits.pull_idle_timeout,
    ) {
        Ok(handle) => handle,
        Err((conn, e)) => return AutoCommitStage::IoError(conn, e),
    };
    let waited = match handle.wait(stream, config.limits.keep_alive_interval) {
        Ok(waited) => waited,
        Err(e) => {
            return match handle.abandon() {
                Ok(conn) => AutoCommitStage::IoError(conn, e),
                Err(_) => AutoCommitStage::Lost(e),
            };
        }
    };
    match waited {
        Wait::Batch(rows) => {
            let columns = handle.take_columns();
            let first = rows.first().expect("a delivered batch is never empty");
            let column_types = (0..columns.len())
                .map(|i| {
                    let cell = first
                        .get(i)
                        .expect("engine rows are rectangular: one value per column");
                    relate_core::column_type_name(cell).to_string()
                })
                .collect();
            let headline = RunHeadline {
                columns,
                column_types,
                t_first: started.elapsed(),
            };
            let body = AutoCommitBody::Stream(StreamBody::Active {
                handle,
                rows,
                cursor: 0,
                namespace,
            });
            AutoCommitStage::Staged(body, headline)
        }
        Wait::Done(done) => {
            let Finished { conn, ending } = *done;
            match ending {
                Ending::Completed(result) => match *result {
                    Err(e) => AutoCommitStage::EngineError(conn, e),
                    Ok(executed) => match into_tx_body(executed) {
                        Ok((Body::Rows { result, .. }, headline)) => {
                            let namespace = result.header.namespace;
                            AutoCommitStage::Staged(
                                AutoCommitBody::Stream(StreamBody::Finished {
                                    conn,
                                    result,
                                    namespace,
                                }),
                                headline,
                            )
                        }
                        Ok((body @ Body::Failed(_), headline)) => AutoCommitStage::Staged(
                            AutoCommitBody::Buffered { conn, body },
                            headline,
                        ),
                        Err(e) => AutoCommitStage::EngineError(conn, e),
                    },
                },
                Ending::Stalled => AutoCommitStage::Stalled(conn),
            }
        }
    }
}

struct ElapsedCharge<'a> {
    total: &'a mut Duration,
    started: Instant,
}

impl<'a> ElapsedCharge<'a> {
    fn start(total: &'a mut Duration) -> Self {
        Self {
            total,
            started: Instant::now(),
        }
    }

    fn snapshot(&mut self) -> Duration {
        let now = Instant::now();
        *self.total += now.saturating_duration_since(self.started);
        self.started = now;
        *self.total
    }
}

impl Drop for ElapsedCharge<'_> {
    fn drop(&mut self) {
        *self.total += self.started.elapsed();
    }
}

pub(super) fn consume_stream<W: Write>(
    dialect: Dialect,
    stream: &mut W,
    body: StreamBody,
    step: StreamStep<'_>,
    config: &ConnConfig,
) -> std::io::Result<StreamConsume> {
    let StreamStep {
        request,
        mode,
        streamed,
        notifications,
    } = step;
    let mut elapsed = ElapsedCharge::start(streamed);
    match body {
        StreamBody::Finished {
            conn,
            result,
            namespace,
        } => {
            let codec = ValueCodec::new(dialect, namespace);
            // No batch was ever delivered: the rows, if any, are the
            // buffered result's own.
            let metadata = summary::ending(
                &result,
                elapsed.snapshot(),
                codec,
                notifications,
                !result.rows.is_empty(),
            )?;
            Ok(StreamConsume::Ended { conn, metadata })
        }
        StreamBody::Active {
            mut handle,
            mut rows,
            mut cursor,
            namespace,
        } => {
            let codec = ValueCodec::new(dialect, namespace);
            let mut cap = request.cap;
            loop {
                let (take, next_demand) = match plan_batch_step(rows.len(), cursor, cap, mode) {
                    BatchStep::ServePartial { take } => (take, None),
                    BatchStep::ServeAndDemand {
                        take,
                        demand,
                        cap_left,
                    } => (take, Some((demand, cap_left))),
                };
                match write_rows(stream, mode, &rows[cursor..cursor + take], codec) {
                    Err(RecordError::Fatal(e)) => return Err(e),
                    Err(RecordError::DepthExceeded) => {
                        return Ok(StreamConsume::DepthExceeded {
                            conn: handle.reclaim(),
                        });
                    }
                    Ok(()) => {}
                }
                let Some((demand, cap_left)) = next_demand else {
                    cursor += take;
                    return Ok(StreamConsume::HasMore(StreamBody::Active {
                        handle,
                        rows,
                        cursor,
                        namespace,
                    }));
                };
                cap = cap_left;
                handle.demand(demand);
                match handle.wait(stream, config.limits.keep_alive_interval)? {
                    Wait::Batch(next_rows) => {
                        if exceeds_cap(&next_rows, config.limits.max_result_bytes) {
                            return Ok(StreamConsume::OverCap {
                                conn: handle.reclaim(),
                            });
                        }
                        rows = next_rows;
                        cursor = 0;
                    }
                    Wait::Done(done) => {
                        let Finished { conn, ending } = *done;
                        return match ending {
                            Ending::Stalled => Ok(StreamConsume::Stalled { conn }),
                            Ending::Completed(result) => match *result {
                                Ok(Executed::Rows(result)) => {
                                    // This stream delivered batches, and a
                                    // delivered batch is never empty, while
                                    // the streamed result carries no rows.
                                    let metadata = summary::ending(
                                        &result,
                                        elapsed.snapshot(),
                                        codec,
                                        notifications,
                                        true,
                                    )?;
                                    Ok(StreamConsume::Ended { conn, metadata })
                                }
                                Err(error)
                                | Ok(Executed::Failed(relate::ExecutionFailure {
                                    error, ..
                                })) => Ok(StreamConsume::Failed { conn, error }),
                            },
                        };
                    }
                }
            }
        }
    }
}

fn into_tx_body(executed: Executed) -> relate::Result<(Body, RunHeadline)> {
    match executed {
        Executed::Rows(result) => {
            let headline = RunHeadline {
                columns: result.header.columns.clone(),
                column_types: result.header.column_types.clone(),
                t_first: result.header.elapsed,
            };
            Ok((
                Body::Rows {
                    result: Box::new(result),
                    cursor: 0,
                },
                headline,
            ))
        }
        Executed::Failed(failure) if fails_run(&failure.error) => Err(failure.error),
        Executed::Failed(failure) => Ok((
            Body::Failed(failure.error),
            RunHeadline {
                columns: failure.header.columns,
                column_types: failure.header.column_types,
                t_first: failure.header.elapsed,
            },
        )),
    }
}

fn exceeds_cap(rows: &[Vec<Value>], limit: u64) -> bool {
    limit != 0 && relate_core::logical_bytes_within(rows.iter().flatten(), limit).is_none()
}
