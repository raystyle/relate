//! One Bolt session: the handshake, the version's auth shape, one statement
//! per call, and the pipelined RUN+PULL outbox the imports drain.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::num::NonZeroUsize;
use std::time::Duration;

use relate_bolt::packstream::{try_struct_msg, Pack};

use super::messages::{
    classify_reply, describe, hello_entries, int_params, is_success, logon_entries, pull_fields,
    record_int, run_fields, run_pull_frame, server_failure, summary_bookmark, tag,
    unexpected_reply, WireReply, RUN_PULL_ARITY,
};
use super::version::{BoltVersion, MAGIC, PROPOSALS};

/// The default socket read timeout: one statement can build hundreds of
/// thousands of relationships before the server writes a byte back.
pub(super) const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainExit {
    Recovered,
    Unrecovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairMode {
    Single,
    Pipelined,
}

enum PairOutcome {
    Applied {
        records: usize,
        bookmark: Option<String>,
    },
    ServerFailure {
        phase: &'static str,
        msg: Vec<u8>,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Pipeline {
    #[default]
    Idle,
    Queued {
        outbox: Vec<u8>,
        pairs: NonZeroUsize,
    },
    Flushed {
        in_flight: NonZeroUsize,
    },
    Draining,
    Broken,
}

impl Pipeline {
    fn queued_error(op: &str, pairs: NonZeroUsize) -> String {
        format!("cannot {op} while {pairs} queued batch pair(s) await flush and drain_batch")
    }

    fn flushed_error(op: &str, in_flight: NonZeroUsize) -> String {
        format!("cannot {op} while {in_flight} flushed batch pair(s) await drain_batch")
    }

    fn draining_error(op: &str) -> String {
        format!("cannot {op} while a batch drain is in progress")
    }

    fn broken_error(op: &str) -> String {
        format!("cannot {op}: pipeline is broken after a failed flush, drain, or reset")
    }

    fn ensure_idle(&self, op: &str) -> Result<(), String> {
        match self {
            Self::Idle => Ok(()),
            Self::Queued { pairs, .. } => Err(Self::queued_error(op, *pairs)),
            Self::Flushed { in_flight } => Err(Self::flushed_error(op, *in_flight)),
            Self::Draining => Err(Self::draining_error(op)),
            Self::Broken => Err(Self::broken_error(op)),
        }
    }

    fn enqueue_with(
        &mut self,
        encode: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        match self {
            Self::Idle => {
                let outbox = encode()?;
                *self = Self::Queued {
                    outbox,
                    pairs: NonZeroUsize::MIN,
                };
                Ok(())
            }
            Self::Queued { outbox, pairs } => {
                let next_pairs = pairs
                    .checked_add(1)
                    .ok_or_else(|| "pipelined batch pair count overflow".to_string())?;
                outbox.extend(encode()?);
                *pairs = next_pairs;
                Ok(())
            }
            Self::Flushed { in_flight } => Err(Self::flushed_error("enqueue", *in_flight)),
            Self::Draining => Err(Self::draining_error("enqueue")),
            Self::Broken => Err(Self::broken_error("enqueue")),
        }
    }

    fn flush_with(
        &mut self,
        write: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Idle => Ok(()),
            Self::Queued { outbox, pairs } => {
                let in_flight = *pairs;
                match write(outbox) {
                    Ok(()) => {
                        *self = Self::Flushed { in_flight };
                        Ok(())
                    }
                    Err(err) => {
                        *self = Self::Broken;
                        Err(err)
                    }
                }
            }
            Self::Flushed { in_flight } => Err(Self::flushed_error("flush", *in_flight)),
            Self::Draining => Err(Self::draining_error("flush")),
            Self::Broken => Err(Self::broken_error("flush")),
        }
    }

    fn begin_drain(&mut self) -> Result<usize, String> {
        match self {
            Self::Idle => {
                *self = Self::Draining;
                Ok(0)
            }
            Self::Queued { pairs, .. } => Err(Self::queued_error("drain_batch", *pairs)),
            Self::Flushed { in_flight } => {
                let count = in_flight.get();
                *self = Self::Draining;
                Ok(count)
            }
            Self::Draining => Err(Self::draining_error("drain_batch")),
            Self::Broken => Err(Self::broken_error("drain_batch")),
        }
    }

    fn finish(&mut self, expected: &Self, exit: DrainExit) {
        *self = match exit {
            DrainExit::Recovered if *self == *expected => Self::Idle,
            DrainExit::Recovered | DrainExit::Unrecovered => Self::Broken,
        };
    }

    fn finish_drain(&mut self, exit: DrainExit) {
        self.finish(&Self::Draining, exit);
    }

    fn finish_single(&mut self, exit: DrainExit) {
        self.finish(&Self::Idle, exit);
    }
}

pub struct Session {
    stream: TcpStream,
    /// The version the handshake negotiated (ADR-0484): the HELLO and LOGON
    /// auth shapes branch on it.
    version: BoltVersion,
    /// How long one read waits for the server's next byte: one shape statement
    /// can build hundreds of thousands of relationships before the server
    /// writes a byte back.
    read_timeout: Duration,
    pipeline: Pipeline,
}

/// Outcome of draining one pipelined batch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BatchOutcome {
    #[default]
    AllApplied,
    Failed {
        first_failure: String,
    },
}

impl BatchOutcome {
    fn first_failure(phase: &str, msg: &[u8]) -> Self {
        Self::Failed {
            first_failure: server_failure(phase, msg),
        }
    }
}

/// The responses of one drained pipelined batch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatchDrain {
    pairs: usize,
    outcome: BatchOutcome,
    /// One entry per applied pair, in order: the ending summary's
    /// `bookmark` (ADR-0310), `None` for a statement that committed nothing
    /// at its own boundary.
    bookmarks: Vec<Option<String>>,
}

impl BatchDrain {
    /// Whether every pair applied or the batch failed at its first rejected pair.
    pub fn outcome(&self) -> &BatchOutcome {
        &self.outcome
    }

    /// First FAILURE text and rejected pair count when the batch failed, or
    /// `None` when every pair applied.
    pub fn failure(&self) -> Option<(&str, usize)> {
        match &self.outcome {
            BatchOutcome::AllApplied => None,
            BatchOutcome::Failed { first_failure } => {
                Some((first_failure.as_str(), self.rejected()))
            }
        }
    }

    /// Pairs rejected by the server (the first FAILURE plus any trailing IGNORED pairs).
    pub fn rejected(&self) -> usize {
        self.pairs
            .checked_sub(self.bookmarks.len())
            .expect("applied pairs never exceed drained batch size")
    }

    /// The applied pairs' ending summaries' `bookmark` entries (ADR-0310), in
    /// order — one per applied pair. Read this for the values; [`Self::applied`]
    /// is the count.
    pub fn bookmarks(&self) -> &[Option<String>] {
        &self.bookmarks
    }

    /// Pairs whose RUN and PULL both answered SUCCESS — one per applied
    /// bookmark, the one accessor for the applied count.
    pub fn applied(&self) -> usize {
        self.bookmarks.len()
    }
}

impl Session {
    pub fn connect(addr: &str) -> Result<Self, String> {
        Self::connect_with_auth(addr, None)
    }

    /// The version the handshake negotiated (ADR-0484).
    pub fn version(&self) -> BoltVersion {
        self.version
    }

    /// [`Session::connect`] with basic credentials; `None` is the anonymous
    /// connect every spawned-server caller makes. The credentials ride the 4.4
    /// HELLO map or, at 5.x, the LOGON token (ADR-0126, ADR-0484
    /// decision 4).
    pub fn connect_with_auth(addr: &str, auth: Option<(&str, &str)>) -> Result<Self, String> {
        Self::connect_with_read_timeout(addr, auth, DEFAULT_READ_TIMEOUT)
    }

    /// The one construction path: the handshake every session walks, with
    /// the caller's socket read timeout. Production callers take
    /// [`Self::connect_with_auth`]'s default; the tests pass their own
    /// short windows.
    fn connect_with_read_timeout(
        addr: &str,
        auth: Option<(&str, &str)>,
        read_timeout: Duration,
    ) -> Result<Self, String> {
        let mut stream = TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
        stream
            .set_read_timeout(Some(read_timeout))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(60)))
            .map_err(|e| e.to_string())?;
        stream.write_all(&MAGIC).map_err(|e| e.to_string())?;
        stream
            .write_all(PROPOSALS.as_flattened())
            .map_err(|e| e.to_string())?;
        let mut reply = [0u8; 4];
        stream
            .read_exact(&mut reply)
            .map_err(|e| format!("handshake: {e}"))?;
        let mut session = Self {
            stream,
            version: BoltVersion::from_reply(reply)?,
            read_timeout,
            pipeline: Pipeline::Idle,
        };
        session.open(auth)?;
        Ok(session)
    }

    /// One message through the crate's canonical reader, which skips the
    /// server's keep-alive NOOP chunks (ADR-0312, ADR-0316): a long shape
    /// statement gets them while it runs. A read that hits the session's read
    /// timeout is the authored timeout text, not the platform's socket error:
    /// the statement produced no byte for longer than the run allows.
    fn read_message(&mut self) -> Result<Vec<u8>, String> {
        relate_bolt::protocol::read_message(&mut self.stream).map_err(|error| match error.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => format!(
                "the server sent no reply within the {:?} read timeout",
                self.read_timeout
            ),
            _ => format!("read message: {error}"),
        })
    }

    /// One response the failed state answered for work queued behind a FAILURE.
    fn read_ignored(&mut self) -> Result<(), String> {
        let msg = self.read_message()?;
        match classify_reply(&msg) {
            WireReply::Ignored => Ok(()),
            WireReply::Success | WireReply::Record | WireReply::Failure | WireReply::Unexpected => {
                Err(format!("expected IGNORED, got {}", describe(&msg)))
            }
        }
    }

    fn exchange(
        &mut self,
        message: u8,
        fields: Vec<Pack>,
        phase: &'static str,
    ) -> Result<(), String> {
        self.send(message, fields)?;
        let reply = self.read_message()?;
        if !is_success(&reply) {
            return Err(server_failure(phase, &reply));
        }
        Ok(())
    }

    /// Open the session the way the negotiated version authenticates: the
    /// HELLO, then the 5.x LOGON (ADR-0484 decisions 3 and 4).
    fn open(&mut self, auth: Option<(&str, &str)>) -> Result<(), String> {
        self.exchange(
            tag::HELLO,
            vec![Pack::Map(hello_entries(self.version, auth))],
            "HELLO",
        )?;
        if !self.version.speaks_5x() {
            return Ok(());
        }
        // Bolt 5.1 moved the credential check out of the HELLO: the session
        // stays in the AUTHENTICATION state until LOGON opens it.
        self.exchange(tag::LOGON, vec![Pack::Map(logon_entries(auth))], "LOGON")
    }

    pub fn run(&mut self, cypher: &str) -> Result<(), String> {
        self.run_one(cypher, Vec::new()).map(|_| ())
    }

    /// Run one statement with an integer parameter map and discard its rows.
    pub fn run_with_params(&mut self, cypher: &str, params: &[(&str, i64)]) -> Result<(), String> {
        self.run_one(cypher, int_params(params)).map(|_| ())
    }

    /// Run one statement with an integer parameter map and return how many
    /// RECORD messages it produced — the benchmark's per-iteration call, where
    /// the row count is reported and the records themselves are drained.
    pub fn run_records_with_params(
        &mut self,
        cypher: &str,
        params: &[(&str, i64)],
    ) -> Result<usize, String> {
        self.run_one(cypher, int_params(params))
    }

    /// Run one statement and return how many RECORD messages it produced.
    pub fn run_records(&mut self, cypher: &str) -> Result<usize, String> {
        self.run_one(cypher, Vec::new())
    }

    /// Run one statement whose result is one row with one integer — the
    /// bench's `RETURN count(…)` probes — and return that integer.
    pub fn run_count(&mut self, cypher: &str) -> Result<i64, String> {
        let mut count = None;
        let records = self.run_each(cypher, Vec::new(), |record| {
            count = count.or_else(|| record_int(record));
        })?;
        match (records, count) {
            (1, Some(count)) => Ok(count),
            (1, None) => Err(format!(
                "{cypher}: the single row is not one integer column"
            )),
            _ => Err(format!(
                "{cypher}: expected one row with one integer, got {records} rows"
            )),
        }
    }

    /// One statement, one round trip per message: RUN answered, then PULL.
    fn run_one(&mut self, cypher: &str, params: Vec<(Pack, Pack)>) -> Result<usize, String> {
        self.run_each(cypher, params, |_| {})
    }

    /// Guard the session's idle pipeline state and recover (or poison on
    /// desync / failed RESET) around one RUN/PULL exchange.
    fn run_each(
        &mut self,
        cypher: &str,
        params: Vec<(Pack, Pack)>,
        mut on_record: impl FnMut(&[u8]),
    ) -> Result<usize, String> {
        self.pipeline.ensure_idle("run a single statement")?;
        let pair = self
            .send(tag::RUN, run_fields(cypher, params))
            .and_then(|()| self.read_pair(PairMode::Single, &mut on_record));
        let (exit, reason) = match pair {
            Ok(PairOutcome::Applied { records, .. }) => return Ok(records),
            Ok(PairOutcome::ServerFailure { phase, msg }) => {
                (self.reset_after_failure(), server_failure(phase, &msg))
            }
            Err(err) => (DrainExit::Unrecovered, err),
        };
        self.pipeline.finish_single(exit);
        Err(format!("{reason} — {cypher}"))
    }

    /// The one RUN/PULL response loop shared by single-statement and pipelined
    /// exchanges: reads the RUN reply, sends PULL when `Single` (or consumes
    /// the pipelined IGNORED PULL on RUN failure when `Pipelined`), then drains
    /// RECORDs through `on_record` until the ending summary or FAILURE.
    fn read_pair(
        &mut self,
        mode: PairMode,
        mut on_record: impl FnMut(&[u8]),
    ) -> Result<PairOutcome, String> {
        let run = self.read_message()?;
        match classify_reply(&run) {
            WireReply::Success => {}
            WireReply::Failure | WireReply::Ignored => {
                match mode {
                    PairMode::Single => {}
                    PairMode::Pipelined => self.read_ignored()?,
                }
                return Ok(PairOutcome::ServerFailure {
                    phase: "RUN",
                    msg: run,
                });
            }
            WireReply::Record | WireReply::Unexpected => {
                return Err(unexpected_reply("RUN", &run));
            }
        }
        match mode {
            PairMode::Single => self.send(tag::PULL, pull_fields())?,
            PairMode::Pipelined => {}
        }
        let mut records = 0usize;
        loop {
            let msg = self.read_message()?;
            match classify_reply(&msg) {
                WireReply::Record => {
                    records += 1;
                    on_record(&msg);
                }
                WireReply::Success => {
                    return Ok(PairOutcome::Applied {
                        records,
                        bookmark: summary_bookmark(&msg),
                    });
                }
                WireReply::Failure | WireReply::Ignored => {
                    return Ok(PairOutcome::ServerFailure { phase: "PULL", msg });
                }
                WireReply::Unexpected => return Err(unexpected_reply("PULL", &msg)),
            }
        }
    }

    fn drain_ignored_pair(&mut self) -> Result<(), String> {
        for _ in 0..RUN_PULL_ARITY {
            self.read_ignored()?;
        }
        Ok(())
    }

    /// Queue one RUN+PULL pair without writing it; the batch's one
    /// [`Session::flush`] writes every queued pair. Fails if a flushed batch
    /// still awaits [`Session::drain_batch`] or the pipeline is broken.
    pub fn enqueue_run_pull(&mut self, cypher: &str, params: &[(&str, i64)]) -> Result<(), String> {
        self.enqueue_run_pull_pack(cypher, int_params(params))
    }

    /// [`Session::enqueue_run_pull`] with a packstream parameter map, for the
    /// release loader's `UNWIND` batches.
    pub fn enqueue_run_pull_pack(
        &mut self,
        cypher: &str,
        params: Vec<(Pack, Pack)>,
    ) -> Result<(), String> {
        self.pipeline
            .enqueue_with(|| run_pull_frame(cypher, params))
    }

    /// Write every message queued since the last flush as one write. Fails if
    /// an earlier flush has not been drained or the pipeline is broken.
    pub fn flush(&mut self) -> Result<(), String> {
        let stream = &mut self.stream;
        self.pipeline
            .flush_with(|outbox| stream.write_all(outbox).map_err(|e| e.to_string()))
    }

    /// Drain the responses of the pipelined RUN+PULL pairs queued by
    /// [`Session::enqueue_run_pull`] and written by [`Session::flush`]:
    /// exactly the pairs queued since the last drain, counted by the
    /// session itself. Fails if queued pairs have not been flushed or the
    /// pipeline is broken.
    ///
    /// A FAILURE leaves the server in its failed state: every pair still
    /// queued behind it answers IGNORED, and one RESET at the end of the
    /// drain recovers the session for the next batch (or poisons it if RESET
    /// does not succeed).
    pub fn drain_batch(&mut self) -> Result<BatchDrain, String> {
        let in_flight = self.pipeline.begin_drain()?;
        let result = self.drain_in_flight(in_flight);
        let exit = match &result {
            Ok(drain) if drain.failure().is_none() => DrainExit::Recovered,
            Ok(_) => self.reset_after_failure(),
            Err(_) => DrainExit::Unrecovered,
        };
        self.pipeline.finish_drain(exit);
        result
    }

    fn drain_in_flight(&mut self, in_flight: usize) -> Result<BatchDrain, String> {
        let mut bookmarks = Vec::new();
        while bookmarks.len() < in_flight {
            match self.read_pair(PairMode::Pipelined, |_| {})? {
                PairOutcome::Applied { bookmark, .. } => bookmarks.push(bookmark),
                PairOutcome::ServerFailure { phase, msg } => {
                    let trailing = in_flight - bookmarks.len() - 1;
                    self.drain_trailing_ignored(trailing)?;
                    return Ok(BatchDrain {
                        pairs: in_flight,
                        outcome: BatchOutcome::first_failure(phase, &msg),
                        bookmarks,
                    });
                }
            }
        }
        Ok(BatchDrain {
            pairs: in_flight,
            outcome: BatchOutcome::AllApplied,
            bookmarks,
        })
    }

    fn drain_trailing_ignored(&mut self, pairs: usize) -> Result<(), String> {
        for _ in 0..pairs {
            self.drain_ignored_pair()?;
        }
        Ok(())
    }

    /// Send RESET to clear the server's failed state, reporting whether RESET
    /// was sent and answered with SUCCESS.
    fn reset_after_failure(&mut self) -> DrainExit {
        if self.send(tag::RESET, vec![]).is_ok()
            && self.read_message().is_ok_and(|reply| is_success(&reply))
        {
            DrainExit::Recovered
        } else {
            DrainExit::Unrecovered
        }
    }

    pub fn goodbye(mut self) -> Result<(), String> {
        self.pipeline.ensure_idle("send GOODBYE")?;
        self.send(tag::GOODBYE, vec![])
    }

    /// Write one message now — the single-statement path, which owns its own
    /// response and never rides the queued pipelined outbox, so it writes the
    /// frame straight to the stream instead of through [`Session::flush`].
    fn send(&mut self, message: u8, fields: Vec<Pack>) -> Result<(), String> {
        let frame = try_struct_msg(message, fields)?;
        self.stream.write_all(&frame).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
