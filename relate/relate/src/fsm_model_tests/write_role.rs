//! Exhaustive TLA+ model checking (`kla`) for `shared::WriteRole` /
//! `AtomicWriteRole` and `DrainGuard` unwind recovery.

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::assert_witness;
use crate::shared::WriteRole;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WriteRoleModel {
    role: WriteRole,
    fixed_read_only: bool,
    has_drain_guard: bool,
    lease_held: bool,
    last_write_outcome: Option<WriteGate>,
    unwound_demotes: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WriteGate {
    Admitted,
    RetryableDraining,
    ReadOnlyRefused,
}

impl WriteRoleModel {
    fn new(role: WriteRole, fixed_read_only: bool) -> Self {
        Self {
            role,
            fixed_read_only,
            has_drain_guard: false,
            lease_held: role.is_writer(),
            last_write_outcome: None,
            unwound_demotes: 0,
        }
    }

    fn exit_drain(
        &mut self,
        step: fn(WriteRole) -> Result<WriteRole, WriteRole>,
        expected: &'static str,
    ) -> Result<(), Disabled> {
        if !self.has_drain_guard {
            return Err(Disabled);
        }
        self.role = step(self.role).expect(expected);
        self.has_drain_guard = false;
        self.last_write_outcome = None;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RoleEvent {
    Promote,
    BeginDemote,
    CompleteDemote,
    FailDemote,
    UnwindDemote,
    WriteAttempt,
}

impl Machine for WriteRoleModel {
    type Event = RoleEvent;
    type Output = WriteGate;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            RoleEvent::Promote => {
                if self.fixed_read_only {
                    return Err(Disabled);
                }
                let Ok(next) = self.role.try_promote() else {
                    return Err(Disabled);
                };
                self.role = next;
                self.lease_held = true;
                self.last_write_outcome = None;
            }
            RoleEvent::BeginDemote => {
                let Ok(next) = self.role.try_begin_drain() else {
                    return Err(Disabled);
                };
                self.role = next;
                self.has_drain_guard = true;
                self.last_write_outcome = None;
            }
            RoleEvent::CompleteDemote => {
                self.exit_drain(WriteRole::try_complete_drain, "DrainGuard implies Draining")?;
                self.lease_held = false;
            }
            RoleEvent::FailDemote => {
                self.exit_drain(WriteRole::try_abort_drain, "DrainGuard implies Draining")?;
            }
            RoleEvent::UnwindDemote => {
                if self.unwound_demotes >= 2 {
                    return Err(Disabled);
                }
                self.exit_drain(WriteRole::try_abort_drain, "DrainGuard implies Draining")?;
                self.unwound_demotes += 1;
            }
            RoleEvent::WriteAttempt => {
                let gate = match self.role {
                    WriteRole::Writable => WriteGate::Admitted,
                    WriteRole::Draining => WriteGate::RetryableDraining,
                    WriteRole::ReadOnly => WriteGate::ReadOnlyRefused,
                };
                if self.last_write_outcome == Some(gate) {
                    return Err(Disabled);
                }
                self.last_write_outcome = Some(gate);
                out.push(gate);
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.has_drain_guard != (self.role == WriteRole::Draining) {
            return Err("DrainGuardIffDraining");
        }
        if self.lease_held != self.role.is_writer() {
            return Err("LeaseHeldIffWriterOrDraining");
        }
        if self.fixed_read_only && self.role != WriteRole::ReadOnly {
            return Err("FixedReadOnlyNeverPromotes");
        }
        if self.role == WriteRole::ReadOnly && self.has_drain_guard {
            return Err("NeverReadOnlyAndDraining");
        }
        Ok(())
    }
}

impl Explore for WriteRoleModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            RoleEvent::Promote,
            RoleEvent::BeginDemote,
            RoleEvent::CompleteDemote,
            RoleEvent::FailDemote,
            RoleEvent::UnwindDemote,
            RoleEvent::WriteAttempt,
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if matches!(event, RoleEvent::UnwindDemote | RoleEvent::FailDemote)
            && (next.role != WriteRole::Writable || !next.lease_held || next.has_drain_guard)
        {
            return Err("AbortOrUnwindRestoresWritable");
        }
        if matches!(event, RoleEvent::CompleteDemote)
            && (next.role != WriteRole::ReadOnly || next.lease_held || next.has_drain_guard)
        {
            return Err("CompleteDemoteReleasesLeaseAtomically");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.fixed_read_only && self.last_write_outcome == Some(WriteGate::ReadOnlyRefused) {
            Ok(())
        } else {
            Err("WriteRoleUnexpectedDeadlock")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FinishDrainFair;

impl Fair for WriteRoleModel {
    type Class = FinishDrainFair;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        matches!(
            event,
            RoleEvent::CompleteDemote | RoleEvent::FailDemote | RoleEvent::UnwindDemote
        )
        .then_some(FinishDrainFair)
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_write_role_safety_witnesses_and_liveness() {
    for init in [
        WriteRoleModel::new(WriteRole::ReadOnly, false),
        WriteRoleModel::new(WriteRole::Writable, false),
    ] {
        let stats = kla::checker(init.clone())
            .exact()
            .max_states(50_000)
            .check()
            .unwrap();
        assert!(stats.distinct >= 6);

        assert_witness(&init, "Draining refuses writes retryably", |s| {
            s.role == WriteRole::Draining
                && s.last_write_outcome == Some(WriteGate::RetryableDraining)
        });
        assert_witness(&init, "UnwindDemote restores Writable", |s| {
            s.role == WriteRole::Writable && s.unwound_demotes == 1 && !s.has_drain_guard
        });
        assert_witness(&init, "CompleteDemote reaches ReadOnly", |s| {
            s.role == WriteRole::ReadOnly && !s.lease_held && !s.has_drain_guard
        });

        kla::checker(init)
            .exact()
            .max_states(50_000)
            .live(&[Property::leads_to(
                "DrainingResolvesToReadOnlyOrWritable",
                |s: &WriteRoleModel| s.role == WriteRole::Draining,
                |s: &WriteRoleModel| matches!(s.role, WriteRole::ReadOnly | WriteRole::Writable),
            )])
            .unwrap();
    }

    let fixed = WriteRoleModel::new(WriteRole::ReadOnly, true);
    kla::checker(fixed)
        .exact()
        .max_states(1_000)
        .check()
        .unwrap();
}
