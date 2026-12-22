//! Exhaustive TLA+ model checking (`kla`) for `StreamBody` (`plan_batch_step`)
//! and `StreamHandle` (`WorkerState`).

use kla::{Disabled, Explore, Fair, Machine, Property};

use crate::session::session_pages::{plan_batch_step, BatchStep, Consume};
use crate::stream::{Demand, WorkerState};
use crate::testutil::assert_witness;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StreamModelPhase {
    Active {
        batch_len: usize,
        cursor: usize,
        remaining_batches: u8,
        demanded: Option<Demand>,
    },
    Finished,
    ClosedError,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StreamBodyModel {
    phase: StreamModelPhase,
    batch_size: usize,
    conn_owned_by_session: bool,
    delivered_rows: usize,
    total_rows: usize,
}

impl StreamBodyModel {
    fn new(first_batch: usize, extra_batches: u8, batch_size: usize) -> Self {
        Self {
            phase: StreamModelPhase::Active {
                batch_len: first_batch,
                cursor: 0,
                remaining_batches: extra_batches,
                demanded: None,
            },
            batch_size,
            conn_owned_by_session: false,
            delivered_rows: 0,
            total_rows: first_batch + usize::from(extra_batches) * batch_size,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StreamBodyEvent {
    Consume { mode: Consume, cap: Option<usize> },
    WorkerNextBatch,
    WorkerDone,
    WorkerError,
    WorkerStalled,
    WorkerOverCap,
    DepthExceeded,
    Abandon,
}

impl Machine for StreamBodyModel {
    type Event = StreamBodyEvent;
    type Output = ();

    fn step(&mut self, event: Self::Event, _: &mut Vec<()>) -> Result<(), Disabled> {
        let batch_size = self.batch_size;
        match &mut self.phase {
            StreamModelPhase::Finished | StreamModelPhase::ClosedError => return Err(Disabled),
            StreamModelPhase::Active {
                batch_len,
                cursor,
                remaining_batches,
                demanded,
            } => match event {
                StreamBodyEvent::Consume { mode, cap } => {
                    if demanded.is_some() {
                        return Err(Disabled);
                    }
                    let (take, next_demand) = match plan_batch_step(*batch_len, *cursor, cap, mode)
                    {
                        BatchStep::ServePartial { take } => (take, None),
                        BatchStep::ServeAndDemand { take, demand, .. } => (take, Some(demand)),
                    };
                    *cursor += take;
                    if mode == Consume::Pull {
                        self.delivered_rows += take;
                    }
                    *demanded = next_demand;
                }
                StreamBodyEvent::WorkerNextBatch => {
                    if *demanded != Some(Demand::Resume) || *remaining_batches == 0 {
                        return Err(Disabled);
                    }
                    *remaining_batches -= 1;
                    *batch_len = batch_size;
                    *cursor = 0;
                    *demanded = None;
                }
                StreamBodyEvent::WorkerDone => {
                    match *demanded {
                        Some(Demand::Skip) => {}
                        Some(Demand::Resume) if *remaining_batches == 0 => {}
                        _ => return Err(Disabled),
                    }
                    self.phase = StreamModelPhase::Finished;
                    self.conn_owned_by_session = true;
                }
                StreamBodyEvent::WorkerError
                | StreamBodyEvent::WorkerStalled
                | StreamBodyEvent::WorkerOverCap => {
                    if demanded.is_none() {
                        return Err(Disabled);
                    }
                    self.phase = StreamModelPhase::ClosedError;
                    self.conn_owned_by_session = true;
                }
                StreamBodyEvent::DepthExceeded | StreamBodyEvent::Abandon => {
                    if demanded.is_some() {
                        return Err(Disabled);
                    }
                    self.phase = StreamModelPhase::ClosedError;
                    self.conn_owned_by_session = true;
                }
            },
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match self.phase {
            StreamModelPhase::Active {
                batch_len,
                cursor,
                demanded,
                ..
            } => {
                if self.conn_owned_by_session {
                    return Err("ActiveStreamLendsConnection");
                }
                if batch_len == 0 {
                    return Err("ActiveBatchNonEmpty");
                }
                if demanded.is_none() && cursor >= batch_len {
                    return Err("NoZombieActiveStream");
                }
                if demanded.is_some() && cursor != batch_len {
                    return Err("DemandOnlyWhenBatchExhausted");
                }
            }
            StreamModelPhase::Finished | StreamModelPhase::ClosedError => {
                if !self.conn_owned_by_session {
                    return Err("EndedStreamReclaimsConnection");
                }
            }
        }
        if self.delivered_rows > self.total_rows {
            return Err("DeliveredRowsWithinTotal");
        }
        Ok(())
    }
}

impl Explore for StreamBodyModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            StreamBodyEvent::Consume {
                mode: Consume::Pull,
                cap: Some(0),
            },
            StreamBodyEvent::Consume {
                mode: Consume::Pull,
                cap: Some(1),
            },
            StreamBodyEvent::Consume {
                mode: Consume::Pull,
                cap: None,
            },
            StreamBodyEvent::Consume {
                mode: Consume::Discard,
                cap: Some(1),
            },
            StreamBodyEvent::Consume {
                mode: Consume::Discard,
                cap: None,
            },
            StreamBodyEvent::WorkerNextBatch,
            StreamBodyEvent::WorkerDone,
            StreamBodyEvent::WorkerError,
            StreamBodyEvent::WorkerStalled,
            StreamBodyEvent::WorkerOverCap,
            StreamBodyEvent::DepthExceeded,
            StreamBodyEvent::Abandon,
        ]);
    }

    fn quiet(&self) -> Result<(), &'static str> {
        match self.phase {
            StreamModelPhase::Finished | StreamModelPhase::ClosedError => Ok(()),
            StreamModelPhase::Active { .. } => Err("ActiveStreamDeadlocked"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StreamFairClass {
    Drain,
    WorkerAdvance,
}

impl Fair for StreamBodyModel {
    type Class = StreamFairClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            StreamBodyEvent::Consume {
                mode: Consume::Pull,
                cap: None,
            } => Some(StreamFairClass::Drain),
            StreamBodyEvent::WorkerNextBatch | StreamBodyEvent::WorkerDone => {
                Some(StreamFairClass::WorkerAdvance)
            }
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_stream_body_safety_witnesses_and_liveness() {
    let init = StreamBodyModel::new(2, 2, 2);
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(50_000)
        .check()
        .unwrap();
    assert!(stats.distinct > 5);

    let witness = assert_witness(&init, "full-drain", |s| {
        s.phase == StreamModelPhase::Finished && s.delivered_rows == s.total_rows
    });
    assert!(witness.events.len() >= 3);

    assert_witness(&init, "unbounded-discard", |s| {
        s.phase == StreamModelPhase::Finished && s.delivered_rows == 0
    });

    kla::checker(init)
        .exact()
        .max_states(50_000)
        .live(&[Property::leads_to(
            "ActiveTerminatesAndReclaimsConn",
            |s: &StreamBodyModel| matches!(s.phase, StreamModelPhase::Active { .. }),
            |s: &StreamBodyModel| {
                matches!(
                    s.phase,
                    StreamModelPhase::Finished | StreamModelPhase::ClosedError
                ) && s.conn_owned_by_session
            },
        )])
        .unwrap();
}

// ---------------------------------------------------------------------------
// StreamHandle / WorkerState (Running -> Joined teardown)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkerStateModel {
    state: WorkerState<(), ()>,
    join_count: u8,
    demands_sent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WorkerEvent {
    SendDemand,
    Join,
}

impl Machine for WorkerStateModel {
    type Event = WorkerEvent;
    type Output = bool;

    fn step(&mut self, event: Self::Event, out: &mut Vec<bool>) -> Result<(), Disabled> {
        match event {
            WorkerEvent::SendDemand => {
                if self.demands_sent >= 2 {
                    return Err(Disabled);
                }
                let sent = self.state.demand().is_some();
                if sent {
                    self.demands_sent += 1;
                }
                out.push(sent);
            }
            WorkerEvent::Join => {
                if self.state.take_running().is_none() {
                    return Err(Disabled);
                }
                self.join_count += 1;
                out.push(true);
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.state.is_running() != self.state.demand().is_some() {
            return Err("DemandCoupledToRunningWorker");
        }
        if self.join_count > 1 {
            return Err("JoinedAtMostOnce");
        }
        if !self.state.is_running() && self.join_count != 1 {
            return Err("JoinedStateRecordedJoin");
        }
        Ok(())
    }
}

impl Explore for WorkerStateModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([WorkerEvent::SendDemand, WorkerEvent::Join]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[bool],
    ) -> Result<(), &'static str> {
        if matches!(event, WorkerEvent::SendDemand) && !self.state.is_running() && out != [false] {
            return Err("NoDemandAfterJoin");
        }
        if !self.state.is_running() && next.state.is_running() {
            return Err("JoinedIsMonotonic");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if !self.state.is_running() {
            Ok(())
        } else {
            Err("RunningWorkerDeadlocked")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct WorkerTeardownClass;

impl Fair for WorkerStateModel {
    type Class = WorkerTeardownClass;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        matches!(event, WorkerEvent::Join).then_some(WorkerTeardownClass)
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_worker_state_safety_witnesses_and_liveness() {
    let init = WorkerStateModel {
        state: WorkerState::Running {
            demand: (),
            worker: (),
        },
        join_count: 0,
        demands_sent: 0,
    };
    kla::checker(init.clone())
        .exact()
        .max_states(50_000)
        .check()
        .unwrap();
    assert_witness(&init, "Joined", |s| {
        !s.state.is_running() && s.join_count == 1
    });
    kla::checker(init)
        .exact()
        .max_states(50_000)
        .live(&[Property::leads_to(
            "RunningReachesJoined",
            |s: &WorkerStateModel| s.state.is_running(),
            |s: &WorkerStateModel| !s.state.is_running() && s.join_count == 1,
        )])
        .unwrap();
}
