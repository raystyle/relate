//! Exhaustive TLA+ model checking (`kla`) for `commit::GroupCommit` and
//! `commit::WaiterSlot`.

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::assert_witness;
use crate::commit::{EnqueueRole, GroupCommit, WaiterCompletion, WaiterSlot};

const CALLERS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CallerPhase {
    NotQueued,
    Queued,
    InBatchPending,
    InBatchAccepted,
    DoneOk,
    DoneErr,
}

impl CallerPhase {
    fn is_waiting(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::InBatchPending | Self::InBatchAccepted
        )
    }

    fn is_done(self) -> bool {
        matches!(self, Self::DoneOk | Self::DoneErr)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
struct GroupCommitModel {
    group: GroupCommit<usize>,
    leader_active: bool,
    in_flight: Option<Vec<WaiterSlot<usize>>>,
    callers: [CallerPhase; CALLERS],
    completions: [u8; CALLERS],
    next_ts: u64,
    waves_flushed: u8,
    had_mixed_batch: bool,
    had_unwind: bool,
    had_residual_fail: bool,
}

impl GroupCommitModel {
    fn new() -> Self {
        Self {
            group: GroupCommit::Idle,
            leader_active: false,
            in_flight: None,
            callers: [CallerPhase::NotQueued; CALLERS],
            completions: [0; CALLERS],
            next_ts: 1,
            waves_flushed: 0,
            had_mixed_batch: false,
            had_unwind: false,
            had_residual_fail: false,
        }
    }

    fn finish_caller(&mut self, id: usize, ok: bool) {
        self.callers[id] = if ok {
            CallerPhase::DoneOk
        } else {
            CallerPhase::DoneErr
        };
        self.completions[id] += 1;
    }

    fn flush_ok(&mut self) -> Result<(), Disabled> {
        let Some(mut slots) = self.in_flight.take() else {
            return Err(Disabled);
        };
        if slots.iter().any(|s| matches!(s, WaiterSlot::Pending(_))) {
            self.in_flight = Some(slots);
            return Err(Disabled);
        }
        let mut ok_count = 0usize;
        let mut already_done = 0usize;
        for slot in &mut slots {
            match slot.take_for_complete_ok() {
                WaiterCompletion::Accepted {
                    waiter: id,
                    commit_ts: _,
                } => {
                    self.finish_caller(id, true);
                    ok_count += 1;
                }
                WaiterCompletion::Unadmitted(id) => self.finish_caller(id, false),
                WaiterCompletion::AlreadyCompleted => already_done += 1,
            }
        }
        if ok_count > 0 && already_done > 0 {
            self.had_mixed_batch = true;
        }
        self.waves_flushed += 1;
        Ok(())
    }

    fn fail_in_flight_and_residual(&mut self) {
        if let Some(mut slots) = self.in_flight.take() {
            for slot in &mut slots {
                if let Some(id) = slot.take_for_fail() {
                    self.finish_caller(id, false);
                }
            }
        }
        let residual = self.group.end_leadership();
        if !residual.is_empty() {
            self.had_residual_fail = true;
        }
        for id in residual {
            self.finish_caller(id, false);
        }
        self.leader_active = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GroupEvent {
    Enqueue(usize),
    LeaderTakeBatch,
    AdmitAccept(usize),
    AdmitReject(usize),
    FlushOk,
    FlushFail,
    LeaderDropUnwind,
}

impl Machine for GroupCommitModel {
    type Event = GroupEvent;
    type Output = ();

    fn step(&mut self, event: Self::Event, _out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            GroupEvent::Enqueue(id) => {
                if self.callers[id] != CallerPhase::NotQueued {
                    return Err(Disabled);
                }
                let role = self.group.enqueue(id);
                self.callers[id] = CallerPhase::Queued;
                if role == EnqueueRole::Leader {
                    self.leader_active = true;
                }
            }
            GroupEvent::LeaderTakeBatch => {
                if !self.leader_active || self.in_flight.is_some() {
                    return Err(Disabled);
                }
                match self.group.take_batch_or_finish() {
                    Some(batch) => {
                        let slots = batch
                            .into_iter()
                            .map(|id| {
                                self.callers[id] = CallerPhase::InBatchPending;
                                WaiterSlot::Pending(id)
                            })
                            .collect();
                        self.in_flight = Some(slots);
                    }
                    None => {
                        self.leader_active = false;
                    }
                }
            }
            GroupEvent::AdmitAccept(idx) => {
                let Some(slots) = self.in_flight.as_mut() else {
                    return Err(Disabled);
                };
                let Some(slot) = slots.get_mut(idx) else {
                    return Err(Disabled);
                };
                let ts = self.next_ts;
                if !slot.try_accept(ts) {
                    return Err(Disabled);
                }
                self.next_ts += 1;
                if let WaiterSlot::Accepted { waiter: id, .. } = *slot {
                    self.callers[id] = CallerPhase::InBatchAccepted;
                }
            }
            GroupEvent::AdmitReject(idx) => {
                let Some(slots) = self.in_flight.as_mut() else {
                    return Err(Disabled);
                };
                let Some(slot) = slots.get_mut(idx) else {
                    return Err(Disabled);
                };
                let Some(id) = slot.try_reject() else {
                    return Err(Disabled);
                };
                self.finish_caller(id, false);
            }
            GroupEvent::FlushOk => self.flush_ok()?,
            GroupEvent::FlushFail => {
                if self.in_flight.is_none() {
                    return Err(Disabled);
                }
                self.fail_in_flight_and_residual();
            }
            GroupEvent::LeaderDropUnwind => {
                if !self.leader_active {
                    return Err(Disabled);
                }
                self.had_unwind = true;
                self.fail_in_flight_and_residual();
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.group.is_quiescent() {
            if self.leader_active || self.in_flight.is_some() {
                return Err("IdleRequiresNoLeaderOrInFlight");
            }
            if self.callers.iter().any(|c| c.is_waiting()) {
                return Err("NoStrandedWaitersWhenIdle");
            }
        } else if !self.leader_active {
            return Err("ActiveGroupAlwaysHasLeader");
        }
        if let GroupCommit::Active { queue } = &self.group {
            for &id in queue {
                if self.callers[id] != CallerPhase::Queued {
                    return Err("QueuedSlotMatchesCallerPhase");
                }
            }
        }
        if self.completions.iter().any(|&c| c > 1) {
            return Err("WaiterCompletedAtMostOnce");
        }
        if let Some(slots) = &self.in_flight {
            for slot in slots {
                match slot {
                    WaiterSlot::Pending(id) => {
                        if self.callers[*id] != CallerPhase::InBatchPending {
                            return Err("PendingSlotMatchesCallerPhase");
                        }
                    }
                    WaiterSlot::Accepted { waiter, .. } => {
                        if self.callers[*waiter] != CallerPhase::InBatchAccepted {
                            return Err("AcceptedSlotMatchesCallerPhase");
                        }
                        let mut probe = slot.clone();
                        if probe.try_accept(99) || probe.try_reject().is_some() {
                            return Err("AcceptedIsMonotonic");
                        }
                    }
                    WaiterSlot::Completed => {
                        let mut probe = slot.clone();
                        if probe.try_accept(99)
                            || probe.try_reject().is_some()
                            || probe.take_for_fail().is_some()
                            || probe.take_for_complete_ok() != WaiterCompletion::AlreadyCompleted
                        {
                            return Err("CompletedIsTerminal");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Explore for GroupCommitModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        for id in 0..CALLERS {
            out.push(GroupEvent::Enqueue(id));
        }
        out.push(GroupEvent::LeaderTakeBatch);
        for idx in 0..CALLERS {
            out.push(GroupEvent::AdmitAccept(idx));
            out.push(GroupEvent::AdmitReject(idx));
        }
        out.extend([
            GroupEvent::FlushOk,
            GroupEvent::FlushFail,
            GroupEvent::LeaderDropUnwind,
        ]);
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> Result<(), &'static str> {
        for i in 0..CALLERS {
            if self.callers[i].is_done() && next.callers[i] != self.callers[i] {
                return Err("CallerCompletionIsTerminal");
            }
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.group.is_quiescent() && self.callers.iter().all(|c| c.is_done()) {
            Ok(())
        } else {
            Err("GroupCommitDeadlockedWithUnfinishedWaiters")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GroupFair {
    LeaderTake,
    Admit(usize),
    FlushOk,
}

impl Fair for GroupCommitModel {
    type Class = GroupFair;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            GroupEvent::LeaderTakeBatch => Some(GroupFair::LeaderTake),
            GroupEvent::AdmitAccept(idx) => Some(GroupFair::Admit(*idx)),
            GroupEvent::FlushOk => Some(GroupFair::FlushOk),
            GroupEvent::Enqueue(_)
            | GroupEvent::AdmitReject(_)
            | GroupEvent::FlushFail
            | GroupEvent::LeaderDropUnwind => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_group_commit_and_waiter_slot_safety_witnesses_and_liveness() {
    let init = GroupCommitModel::new();
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(100_000)
        .check()
        .unwrap();
    assert!(stats.distinct > 20);

    assert_witness(&init, "mixed accept+reject batch", |s| {
        s.had_mixed_batch && s.group.is_quiescent()
    });
    assert_witness(&init, "two waves drained by one leader", |s| {
        s.waves_flushed == 2 && s.group.is_quiescent()
    });
    assert_witness(&init, "flush failure fails residual queued waiters", |s| {
        s.had_residual_fail && s.group.is_quiescent()
    });
    assert_witness(&init, "leader drop unwind returns to Idle cleanly", |s| {
        s.had_unwind && s.group.is_quiescent() && s.callers.iter().all(|c| c.is_done())
    });

    kla::checker(init)
        .exact()
        .max_states(100_000)
        .live(&[
            Property::leads_to(
                "QueuedWaiter0Completes",
                |s: &GroupCommitModel| s.callers[0].is_waiting(),
                |s: &GroupCommitModel| s.callers[0].is_done(),
            ),
            Property::leads_to(
                "QueuedWaiter1Completes",
                |s: &GroupCommitModel| s.callers[1].is_waiting(),
                |s: &GroupCommitModel| s.callers[1].is_done(),
            ),
            Property::leads_to(
                "ActiveGroupReturnsToIdle",
                |s: &GroupCommitModel| !s.group.is_quiescent(),
                |s: &GroupCommitModel| s.group.is_quiescent(),
            ),
        ])
        .unwrap();
}
