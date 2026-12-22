//! A streamed RUN's worker (ADR-0682): the statement runs on its own thread
//! through `Connection::query_streaming`, which owns the connection for the
//! statement's lifetime, and hands each bounded batch of rows to the session
//! thread over a channel. The worker's consumer then waits — for the PULL
//! that wants the next batch, a DISCARD that skips the rest, or the stop
//! that abandons the statement — so the result never exists whole in memory,
//! whatever its row count. The session thread keeps the wire.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relate::{BatchFlow, CancelToken, Connection, Executed, StreamEvent, Value};

use crate::keepalive::NOOP;

/// What the worker tells the session thread.
pub(crate) enum Event {
    /// The result columns, once, ahead of the first batch.
    Columns(Vec<String>),
    /// One bounded batch of rows. The worker waits for a [`Demand`] before
    /// producing the next.
    Batch(Vec<Vec<Value>>),
    /// The statement ended; always the last event, carrying the connection
    /// back.
    Done(Box<Finished>),
}

/// What the session's wait learns: the next batch, or the statement's end.
/// Columns-free: the handle keeps the announced columns itself
/// ([`StreamHandle::take_columns`]).
pub(crate) enum Wait {
    /// One bounded batch of rows (never empty).
    Batch(Vec<Vec<Value>>),
    /// The statement ended; the worker is reaped.
    Done(Box<Finished>),
}

/// How a streamed statement ended.
pub(crate) struct Finished {
    /// The engine connection, returned to the session.
    pub(crate) conn: Box<Connection>,
    /// How the statement ended.
    pub(crate) ending: Ending,
}

/// The typed ending of a streamed statement.
pub(crate) enum Ending {
    /// The statement ran to its end (ADR-0319): `Err` failed before
    /// executing, `Executed::Failed` while executing, `Executed::Rows` is
    /// the summary with its rows empty.
    Completed(Box<relate::Result<Executed>>),
    /// The worker stopped the statement because no demand arrived within
    /// the idle timeout.
    Stalled,
}

/// A stream worker thread panicked: its panic payload is dropped (a join in
/// `Drop` must not panic again) and reported as this typed error.
#[derive(Debug)]
pub(crate) struct WorkerPanicked;

impl std::fmt::Display for WorkerPanicked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stream worker panicked")
    }
}

impl std::error::Error for WorkerPanicked {}

/// What the session thread tells a worker waiting after a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Demand {
    /// Produce the next batch.
    Resume,
    /// Run the rest of the statement without delivering rows (DISCARD).
    Skip,
}

/// Lifecycle of a stream worker thread and its demand channel: either both are
/// live ([`WorkerState::Running`]) or the demand channel is closed and the
/// thread has been joined ([`WorkerState::Joined`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WorkerState<D = Sender<Demand>, W = JoinHandle<()>> {
    Running { demand: D, worker: W },
    Joined,
}

impl<D, W> WorkerState<D, W> {
    pub(crate) fn demand(&self) -> Option<&D> {
        match self {
            Self::Running { demand, .. } => Some(demand),
            Self::Joined => None,
        }
    }

    pub(crate) fn take_running(&mut self) -> Option<(D, W)> {
        match std::mem::replace(self, Self::Joined) {
            Self::Running { demand, worker } => Some((demand, worker)),
            Self::Joined => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

/// The session's end of one streamed statement. Dropping it stops the
/// statement and joins the worker.
pub(crate) struct StreamHandle {
    events: Receiver<Event>,
    token: CancelToken,
    state: WorkerState,
    /// The columns the worker announced ahead of its first batch.
    columns: Vec<String>,
}

/// How often a statement parked on its consumer checks its deadline.
const PARK_POLL: Duration = Duration::from_millis(100);

impl StreamHandle {
    /// Start `cypher` on a worker that owns `conn` until the statement ends.
    /// A consumer that waits longer than `idle` for a demand stops the
    /// statement (`None` waits indefinitely).
    ///
    /// On a thread-spawn failure `conn` is returned intact beside the I/O
    /// error so the session never loses ownership of it.
    pub(crate) fn start(
        conn: Box<Connection>,
        cypher: String,
        params: BTreeMap<String, Value>,
        idle: Option<Duration>,
    ) -> Result<Self, (Box<Connection>, std::io::Error)> {
        let slot = Arc::new(Mutex::new(Some(conn)));
        let (events_tx, events) = channel::<Event>();
        let (demand, demand_rx) = channel::<Demand>();
        let token = CancelToken::new();
        let worker_job = WorkerJob {
            slot: Arc::clone(&slot),
            events_tx,
            demand_rx,
            token: token.clone(),
            cypher,
            params,
            idle,
        };
        let worker = std::thread::Builder::new()
            .name("relate-bolt-stream".into())
            .stack_size(relate::QUERY_WORKER_STACK_BYTES)
            .spawn(move || run_worker(worker_job));
        let worker = match worker {
            Ok(worker) => worker,
            Err(e) => {
                let conn = slot
                    .lock()
                    .expect("the connection slot is never poisoned: no holder panics")
                    .take()
                    .expect("a failed spawn never ran the worker closure");
                return Err((conn, e));
            }
        };
        Ok(Self {
            events,
            token,
            state: WorkerState::Running { demand, worker },
            columns: Vec::new(),
        })
    }

    /// Send `demand` to a live worker (`Resume` for next batch, `Skip` to run
    /// to completion without delivering rows).
    pub(crate) fn demand(&self, demand: Demand) {
        if let Some(demand_tx) = self.state.demand() {
            let _ = demand_tx.send(demand);
        }
    }

    /// The columns announced so far (taken: a second call is empty).
    pub(crate) fn take_columns(&mut self) -> Vec<String> {
        std::mem::take(&mut self.columns)
    }

    /// The next batch or the end, ticking a NOOP onto `out` each
    /// `keep_alive` the worker is still busy (ADR-0312). The wait that returns
    /// `Done` drops the demand channel and joins the worker atomically.
    pub(crate) fn wait<W: Write>(
        &mut self,
        out: &mut W,
        keep_alive: Duration,
    ) -> std::io::Result<Wait> {
        require_interval(keep_alive)?;
        if matches!(self.state, WorkerState::Joined) {
            return Err(std::io::Error::other("stream worker already joined"));
        }
        let mut last_noop = Instant::now();
        loop {
            match self.events.recv_timeout(keep_alive) {
                Ok(Event::Columns(columns)) => self.columns = columns,
                Ok(Event::Batch(rows)) => return Ok(Wait::Batch(rows)),
                Ok(Event::Done(done)) => {
                    self.join().map_err(std::io::Error::other)?;
                    return Ok(Wait::Done(done));
                }
                Err(RecvTimeoutError::Timeout) => {
                    if last_noop.elapsed() >= keep_alive {
                        out.write_all(&NOOP).and_then(|()| out.flush())?;
                        last_noop = Instant::now();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.join().map_err(std::io::Error::other)?;
                    return Err(std::io::Error::other(
                        "stream worker ended without a result",
                    ));
                }
            }
        }
    }

    /// Stop the statement and take the connection back: cancel it, drop the
    /// demand end, drain to the worker's `Done`, and join the thread.
    pub(crate) fn abandon(mut self) -> Result<Box<Connection>, WorkerPanicked> {
        self.token.cancel();
        let worker = self.state.take_running().map(|(demand, worker)| {
            drop(demand);
            worker
        });
        let conn = loop {
            match self.events.recv() {
                Ok(Event::Done(finished)) => break Some(finished.conn),
                Ok(Event::Columns(_) | Event::Batch(_)) => {}
                Err(_) => break None,
            }
        };
        let joined = match worker {
            Some(worker) => worker.join().map_err(|_| WorkerPanicked),
            None => Ok(()),
        };
        match conn {
            Some(conn) => Ok(conn),
            None => {
                joined?;
                Err(WorkerPanicked)
            }
        }
    }

    /// Reclaim the lent connection from a live worker; panics only if an
    /// engine panic killed the worker thread and took the connection with it.
    pub(crate) fn reclaim(self) -> Box<Connection> {
        self.abandon().expect(
            "an engine panic on a streamed statement's worker took the session's connection",
        )
    }

    /// Reap the worker, closing the demand channel first so a parked worker
    /// wakes immediately.
    fn join(&mut self) -> Result<(), WorkerPanicked> {
        match self.state.take_running() {
            Some((demand, worker)) => {
                drop(demand);
                worker.join().map_err(|_| WorkerPanicked)
            }
            None => Ok(()),
        }
    }
}

/// How a worker parked on its consumer was released.
enum Parked {
    /// The consumer demanded the next batch.
    Resume,
    /// The consumer wants the rest of the statement run without rows.
    Skip,
    /// The statement was cancelled while parked (ADR-0692's deadline
    /// included).
    Cancelled,
    /// No demand arrived within the idle timeout.
    Stalled,
    /// The session dropped its end: the statement is abandoned.
    Abandoned,
}

/// Park on the consumer after a batch: the statement's deadline
/// (ADR-0692) keeps running, so the wait polls the token and a spent budget
/// ends the statement here instead of at the next PULL.
fn park_on_consumer(
    demand_rx: &Receiver<Demand>,
    token: &CancelToken,
    idle: Option<Duration>,
) -> Parked {
    let parked = Instant::now();
    loop {
        if token.is_cancelled() {
            return Parked::Cancelled;
        }
        let slice = match idle {
            Some(idle) => match idle.checked_sub(parked.elapsed()) {
                Some(left) => left.min(PARK_POLL),
                None => return Parked::Stalled,
            },
            None => PARK_POLL,
        };
        match demand_rx.recv_timeout(slice) {
            Ok(Demand::Resume) => return Parked::Resume,
            Ok(Demand::Skip) => return Parked::Skip,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Parked::Abandoned,
        }
    }
}

struct WorkerJob {
    slot: Arc<Mutex<Option<Box<Connection>>>>,
    events_tx: Sender<Event>,
    demand_rx: Receiver<Demand>,
    token: CancelToken,
    cypher: String,
    params: BTreeMap<String, Value>,
    idle: Option<Duration>,
}

/// The worker thread's body: take the connection from its slot, run the
/// statement streaming each batch to the session and parking on the
/// consumer after it, then hand the connection back with the typed ending.
fn run_worker(job: WorkerJob) {
    let WorkerJob {
        slot,
        events_tx,
        demand_rx,
        token,
        cypher,
        params,
        idle,
    } = job;
    let parked_token = token.clone();
    let mut conn = slot
        .lock()
        .expect("the connection slot is never poisoned: no holder panics")
        .take()
        .expect("the spawner leaves the connection in the slot");
    let stalled = Arc::new(AtomicBool::new(false));
    let consumer_stalled = Arc::clone(&stalled);
    let mut skipping = false;
    let batches = events_tx.clone();
    let result = conn.query_streaming_staged(&cypher, params, token, move |event| {
        let rows = match event {
            StreamEvent::Columns(columns) => {
                return Ok(if batches.send(Event::Columns(columns)).is_ok() {
                    BatchFlow::Continue
                } else {
                    BatchFlow::Stop
                });
            }
            StreamEvent::Batch(rows) => rows,
        };
        if skipping {
            return Ok(BatchFlow::Continue);
        }
        if batches.send(Event::Batch(rows)).is_err() {
            return Ok(BatchFlow::Stop);
        }
        match park_on_consumer(&demand_rx, &parked_token, idle) {
            Parked::Resume => Ok(BatchFlow::Continue),
            Parked::Skip => {
                skipping = true;
                Ok(BatchFlow::Continue)
            }
            Parked::Cancelled => Err(relate::Error::Cancelled),
            Parked::Stalled => {
                consumer_stalled.store(true, Ordering::Relaxed);
                Ok(BatchFlow::Stop)
            }
            Parked::Abandoned => Ok(BatchFlow::Stop),
        }
    });
    // A dropped receiver means the session is gone; the connection goes
    // with the message.
    let ending = if stalled.load(Ordering::Relaxed) {
        Ending::Stalled
    } else {
        Ending::Completed(Box::new(result))
    };
    let _ = events_tx.send(Event::Done(Box::new(Finished { conn, ending })));
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.token.cancel();
        let _ = self.join();
    }
}

/// A zero keep-alive interval is rejected before any engine call
/// (ADR-0334), as `Heartbeat::every` rejects it on the buffered path.
pub(crate) fn require_interval(keep_alive: Duration) -> std::io::Result<()> {
    if keep_alive.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "keep-alive interval must be non-zero",
        ));
    }
    Ok(())
}

/// One streamed result's explicit phase (ADR-0682): either a live worker with
/// its buffered batch and cursor, or a completed statement carrying its
/// reclaimed connection and ending summary.
pub(crate) enum StreamBody {
    Active {
        handle: StreamHandle,
        rows: Vec<Vec<Value>>,
        cursor: usize,
        namespace: relate::Namespace,
    },
    Finished {
        conn: Box<Connection>,
        result: Box<relate::QueryResult>,
        namespace: relate::Namespace,
    },
}

impl StreamBody {
    pub(crate) fn into_conn(self) -> Box<Connection> {
        match self {
            Self::Active { handle, .. } => handle.reclaim(),
            Self::Finished { conn, .. } => conn,
        }
    }

    pub(crate) fn conn_mut(&mut self) -> Option<&mut Connection> {
        match self {
            Self::Active { .. } => None,
            Self::Finished { conn, .. } => Some(conn),
        }
    }
}
