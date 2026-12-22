//! Exhaustive TLA+ model checking (`kla`) for `query_worker::SlotState`.

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::assert_witness;
use crate::query_worker::{SlotState, WorkerAction};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PanicKind {
    Worker,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SlotModel {
    slot: SlotState<u8, PanicKind>,
    active_job: Option<u8>,
    tick_panicked: bool,
    jobs_published: u8,
    jobs_completed: u8,
    observed_panic_for_job: Option<(u8, PanicKind)>,
}

impl SlotModel {
    fn new() -> Self {
        Self {
            slot: SlotState::Idle,
            active_job: None,
            tick_panicked: false,
            jobs_published: 0,
            jobs_completed: 0,
            observed_panic_for_job: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SlotEvent {
    Publish,
    WorkerTake,
    WorkerComplete(Option<PanicKind>),
    TickPanic,
    CallerFinish,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotOut {
    Published(u8),
    Started(u8),
    Finished(Option<PanicKind>),
    TickPanicked,
    CallerDone(Option<PanicKind>),
    ShutDown,
}

impl Machine for SlotModel {
    type Event = SlotEvent;
    type Output = SlotOut;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            SlotEvent::Publish => {
                if self.jobs_published >= 2 {
                    return Err(Disabled);
                }
                let next_id = self.jobs_published + 1;
                if self.slot.publish(next_id).is_err() {
                    return Err(Disabled);
                }
                self.jobs_published = next_id;
                self.tick_panicked = false;
                self.observed_panic_for_job = None;
                out.push(SlotOut::Published(next_id));
            }
            SlotEvent::WorkerTake => match self.slot.worker_take() {
                WorkerAction::Run(job) => {
                    self.active_job = Some(job);
                    out.push(SlotOut::Started(job));
                }
                WorkerAction::Wait | WorkerAction::Stop => return Err(Disabled),
            },
            SlotEvent::WorkerComplete(panic) => {
                if self.slot.complete(panic).is_err() {
                    return Err(Disabled);
                }
                out.push(SlotOut::Finished(panic));
            }
            SlotEvent::TickPanic => {
                if !matches!(self.slot, SlotState::Pending(_) | SlotState::Running)
                    || self.tick_panicked
                {
                    return Err(Disabled);
                }
                self.tick_panicked = true;
                out.push(SlotOut::TickPanicked);
            }
            SlotEvent::CallerFinish => {
                let Ok(worker_panic) = self.slot.take_finished() else {
                    return Err(Disabled);
                };
                let job = self.active_job.take().expect("finished job was active");
                self.jobs_completed += 1;
                let reported = if self.tick_panicked {
                    self.tick_panicked = false;
                    None
                } else {
                    worker_panic
                };
                self.observed_panic_for_job = reported.map(|p| (job, p));
                out.push(SlotOut::CallerDone(reported));
            }
            SlotEvent::Shutdown => {
                if matches!(self.slot, SlotState::Shutdown) || self.slot.shutdown().is_err() {
                    return Err(Disabled);
                }
                out.push(SlotOut::ShutDown);
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match &self.slot {
            SlotState::Idle => {
                if self.active_job.is_some() || self.tick_panicked {
                    return Err("IdleHasNoActiveJobOrTickPanic");
                }
            }
            SlotState::Pending(job) => {
                if *job != self.jobs_published || self.active_job.is_some() {
                    return Err("PendingMatchesPublishedJob");
                }
                if self.observed_panic_for_job.is_some() {
                    return Err("NoPanicLeakIntoNextJob");
                }
            }
            SlotState::Running => {
                if self.active_job != Some(self.jobs_published) {
                    return Err("RunningMatchesActiveJob");
                }
            }
            SlotState::Finished(_) => {
                if self.active_job != Some(self.jobs_published) {
                    return Err("FinishedHasActiveJob");
                }
                let mut probe = self.slot.clone();
                if probe.publish(99).is_ok() {
                    return Err("NoPublishWhileFinished");
                }
            }
            SlotState::Shutdown => {
                if self.active_job.is_some() || self.tick_panicked {
                    return Err("ShutdownHasNoActiveJob");
                }
                let mut probe = self.slot.clone();
                if probe.publish(99).is_ok() {
                    return Err("NoPublishWhileShutdown");
                }
                if probe.worker_take() != WorkerAction::Stop {
                    return Err("ShutdownStopsWorker");
                }
            }
        }
        Ok(())
    }
}

impl Explore for SlotModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            SlotEvent::Publish,
            SlotEvent::WorkerTake,
            SlotEvent::WorkerComplete(None),
            SlotEvent::WorkerComplete(Some(PanicKind::Worker)),
            SlotEvent::TickPanic,
            SlotEvent::CallerFinish,
            SlotEvent::Shutdown,
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if matches!(self.slot, SlotState::Shutdown) && !matches!(next.slot, SlotState::Shutdown) {
            return Err("ShutdownIsTerminal");
        }
        if matches!(event, SlotEvent::CallerFinish) && !matches!(next.slot, SlotState::Idle) {
            return Err("CallerFinishReturnsToIdle");
        }
        if matches!(event, SlotEvent::Publish) && !matches!(self.slot, SlotState::Idle) {
            return Err("PublishOnlyFromIdle");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if matches!(self.slot, SlotState::Shutdown) {
            Ok(())
        } else {
            Err("SlotDeadlockedBeforeShutdown")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SlotFair {
    WorkerTake,
    WorkerComplete,
    CallerFinish,
}

impl Fair for SlotModel {
    type Class = SlotFair;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            SlotEvent::WorkerTake => Some(SlotFair::WorkerTake),
            SlotEvent::WorkerComplete(_) => Some(SlotFair::WorkerComplete),
            SlotEvent::CallerFinish => Some(SlotFair::CallerFinish),
            SlotEvent::Publish | SlotEvent::TickPanic | SlotEvent::Shutdown => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_slot_state_safety_witnesses_and_liveness() {
    let init = SlotModel::new();
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(50_000)
        .check()
        .unwrap();
    assert!(stats.distinct > 10);

    assert_witness(&init, "Pending", |s| {
        matches!(s.slot, SlotState::Pending(_))
    });
    assert_witness(&init, "Finished(Some(Worker))", |s| {
        matches!(s.slot, SlotState::Finished(Some(PanicKind::Worker)))
    });
    assert_witness(&init, "TickPanic recovered and second job clean", |s| {
        s.jobs_completed == 2
            && matches!(s.slot, SlotState::Idle)
            && s.observed_panic_for_job.is_none()
    });
    assert_witness(&init, "Shutdown", |s| matches!(s.slot, SlotState::Shutdown));

    kla::checker(init)
        .exact()
        .max_states(50_000)
        .live(&[
            Property::leads_to(
                "PendingToFinished",
                |s: &SlotModel| matches!(s.slot, SlotState::Pending(_)),
                |s: &SlotModel| matches!(s.slot, SlotState::Finished(_)),
            ),
            Property::leads_to(
                "FinishedToIdle",
                |s: &SlotModel| matches!(s.slot, SlotState::Finished(_)),
                |s: &SlotModel| matches!(s.slot, SlotState::Idle),
            ),
            Property::leads_to(
                "PendingToIdle",
                |s: &SlotModel| matches!(s.slot, SlotState::Pending(_)),
                |s: &SlotModel| matches!(s.slot, SlotState::Idle),
            ),
        ])
        .unwrap();
}
