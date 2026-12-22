//! Exhaustive TLA+ model checking (`kla`) for `Connection`'s `TxnSlot` and
//! `OpenTxn`'s `TxnKind` / `TxnHealth`.

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::assert_witness;
use crate::connection::{BatchCommitAction, Terminates, TxnHealth, TxnKind, TxnMode, TxnSlot};
use crate::gate::MixClass;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct ModelRegistration {
    terminated: bool,
}

impl Terminates for ModelRegistration {
    fn is_terminated(&self) -> bool {
        self.terminated
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ErrKind {
    Explicit,
    BatchRollback,
    BatchFlush,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
struct TxnModel {
    slot: TxnSlot<TxnHealth<u8, ErrKind, ModelRegistration>, ErrKind>,
    pin_held: bool,
    txns_started: u8,
    batches_armed: u8,
    blocked_after_fail: bool,
    batch_stmt_rolled_back: bool,
    pre_drain_batch_failed: bool,
}

impl TxnModel {
    fn new() -> Self {
        Self {
            slot: TxnSlot::Idle,
            pin_held: false,
            txns_started: 0,
            batches_armed: 0,
            blocked_after_fail: false,
            batch_stmt_rolled_back: false,
            pre_drain_batch_failed: false,
        }
    }

    fn block_after_failure(&mut self, err: ErrKind, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        if self.blocked_after_fail {
            return Err(Disabled);
        }
        self.blocked_after_fail = true;
        out.push(TxnOut::Blocked(err));
        Ok(())
    }

    fn install_health(&mut self, next: TxnHealth<u8, ErrKind, ModelRegistration>) {
        match &mut self.slot {
            TxnSlot::Explicit(h) | TxnSlot::BatchOpen(h) => *h = next,
            TxnSlot::Idle | TxnSlot::BatchArmed | TxnSlot::BatchFailed(_) => {
                unreachable!("install_health requires an open transaction slot")
            }
        }
    }

    fn commit_write_batch_step(&mut self, flush_ok: bool) -> Result<(), ErrKind> {
        match self.slot.disarm_or_take_batch_error() {
            BatchCommitAction::Noop => Ok(()),
            BatchCommitAction::ReportFailed(err) => Err(err),
            BatchCommitAction::CommitOpen => {
                let Some(txn) = self.slot.ref_for_mode(TxnMode::Batch) else {
                    unreachable!("CommitOpen requires BatchOpen");
                };
                if let Err(&err) = txn.refuse_if_failed() {
                    if self.slot.fail_batch(err).is_some() {
                        self.pin_held = false;
                        self.pre_drain_batch_failed = true;
                    }
                    return Err(err);
                }
                let _taken = self
                    .slot
                    .take_for_mode(TxnMode::Batch)
                    .expect("BatchOpen present");
                self.pin_held = false;
                if flush_ok {
                    Ok(())
                } else {
                    let residual = self.slot.fail_batch(ErrKind::BatchFlush);
                    assert!(residual.is_none(), "batch already drained before flush");
                    Err(ErrKind::BatchFlush)
                }
            }
        }
    }

    fn begin_explicit(&mut self, read_only: bool, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        if self.txns_started >= 2 || self.slot.is_explicit() {
            return Err(Disabled);
        }
        if let Err(err) = self.commit_write_batch_step(true) {
            out.push(TxnOut::BatchFailed(err));
            return Ok(());
        }
        let reserved = self
            .slot
            .reserve_install(TxnMode::Explicit)
            .expect("Idle after commit_write_batch");
        reserved.install(TxnHealth::explicit(read_only));
        self.pin_held = true;
        self.txns_started += 1;
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn begin_write_batch(&mut self, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        if self.batches_armed >= 2
            || matches!(self.slot, TxnSlot::BatchArmed | TxnSlot::BatchOpen(_))
        {
            return Err(Disabled);
        }
        self.slot.arm_write_batch();
        self.batches_armed += 1;
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn open_write_batch(&mut self, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        let Some(reserved) = self.slot.reserve_install(TxnMode::Batch) else {
            return Err(Disabled);
        };
        reserved.install(TxnHealth::batch());
        self.pin_held = true;
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn stmt_ok(&mut self, class: MixClass, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        let Some(txn) = self.slot.open() else {
            return Err(Disabled);
        };
        if let Err(&err) = txn.refuse_if_failed() {
            return self.block_after_failure(err, out);
        }
        let mut next = txn.clone();
        next.begin_batch_statement(|| 1);
        next.finish_statement_ok(class);
        if &next == txn {
            return Err(Disabled);
        }
        self.install_health(next);
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn stmt_err(&mut self, rollback_ok: bool, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        let Some(txn) = self.slot.open() else {
            return Err(Disabled);
        };
        if let Err(&err) = txn.refuse_if_failed() {
            return self.block_after_failure(err, out);
        }
        let batch_rollback = match (self.slot.mode(), rollback_ok) {
            (Some(TxnMode::Explicit), true) => Ok(()),
            (Some(TxnMode::Batch), true) if !self.batch_stmt_rolled_back => {
                self.batch_stmt_rolled_back = true;
                Ok(())
            }
            (Some(TxnMode::Batch), false) => Err(ErrKind::BatchRollback),
            _ => return Err(Disabled),
        };
        let mut next = txn.clone();
        next.begin_batch_statement(|| 1);
        next.abort_statement(|_| ErrKind::Explicit, |_| batch_rollback);
        self.install_health(next);
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn commit_explicit(&mut self, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        let Some(txn) = self.slot.ref_for_mode(TxnMode::Explicit) else {
            return Err(Disabled);
        };
        if txn.refuse_if_failed().is_err() {
            return Err(Disabled);
        }
        let _ = self
            .slot
            .take_for_mode(TxnMode::Explicit)
            .expect("Explicit present");
        self.pin_held = false;
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn rollback_explicit(&mut self, out: &mut Vec<TxnOut>) -> Result<(), Disabled> {
        if self.slot.take_explicit().is_none() {
            return Err(Disabled);
        }
        self.pin_held = false;
        out.push(TxnOut::Ok);
        Ok(())
    }

    fn commit_write_batch(
        &mut self,
        flush_ok: bool,
        out: &mut Vec<TxnOut>,
    ) -> Result<(), Disabled> {
        match (&self.slot, flush_ok) {
            (TxnSlot::BatchOpen(_), _) | (TxnSlot::BatchArmed | TxnSlot::BatchFailed(_), true) => {}
            _ => return Err(Disabled),
        }
        match self.commit_write_batch_step(flush_ok) {
            Ok(()) => out.push(TxnOut::Ok),
            Err(err) => out.push(TxnOut::BatchFailed(err)),
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TxnEvent {
    BeginExplicit { read_only: bool },
    BeginWriteBatch,
    OpenWriteBatch,
    StmtOk(MixClass),
    StmtErr { rollback_ok: bool },
    CommitExplicit,
    RollbackExplicit,
    CommitWriteBatch { flush_ok: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TxnOut {
    Ok,
    Blocked(ErrKind),
    BatchFailed(ErrKind),
}

impl Machine for TxnModel {
    type Event = TxnEvent;
    type Output = TxnOut;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            TxnEvent::BeginExplicit { read_only } => self.begin_explicit(read_only, out),
            TxnEvent::BeginWriteBatch => self.begin_write_batch(out),
            TxnEvent::OpenWriteBatch => self.open_write_batch(out),
            TxnEvent::StmtOk(class) => self.stmt_ok(class, out),
            TxnEvent::StmtErr { rollback_ok } => self.stmt_err(rollback_ok, out),
            TxnEvent::CommitExplicit => self.commit_explicit(out),
            TxnEvent::RollbackExplicit => self.rollback_explicit(out),
            TxnEvent::CommitWriteBatch { flush_ok } => self.commit_write_batch(flush_ok, out),
        }
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.pin_held != self.slot.is_open() {
            return Err("PinHeldIffTxnOpen");
        }
        match &self.slot {
            TxnSlot::Idle | TxnSlot::BatchArmed | TxnSlot::BatchFailed(_) => {
                if self.pin_held {
                    return Err("NoLingeringPinWithoutOpenTxn");
                }
            }
            TxnSlot::Explicit(health) => {
                if matches!(health, TxnHealth::Active(TxnKind::Batch { .. })) {
                    return Err("ExplicitSlotNeverHoldsBatchKind");
                }
            }
            TxnSlot::BatchOpen(health) => {
                if matches!(health, TxnHealth::Active(TxnKind::Explicit { .. })) {
                    return Err("BatchSlotNeverHoldsExplicitKind");
                }
                if health.is_read_only() || health.mix_class() != MixClass::None {
                    return Err("BatchNeverReadOnlyOrMixed");
                }
            }
        }
        Ok(())
    }
}

impl Explore for TxnModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend([
            TxnEvent::BeginExplicit { read_only: false },
            TxnEvent::BeginExplicit { read_only: true },
            TxnEvent::BeginWriteBatch,
            TxnEvent::OpenWriteBatch,
            TxnEvent::StmtOk(MixClass::Data),
            TxnEvent::StmtErr { rollback_ok: true },
            TxnEvent::StmtErr { rollback_ok: false },
            TxnEvent::CommitExplicit,
            TxnEvent::RollbackExplicit,
            TxnEvent::CommitWriteBatch { flush_ok: true },
            TxnEvent::CommitWriteBatch { flush_ok: false },
        ]);
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if let Some(TxnHealth::Failed { .. }) = self.slot.open() {
            if matches!(event, TxnEvent::StmtOk(_) | TxnEvent::StmtErr { .. })
                && (!matches!(out, [TxnOut::Blocked(_)])
                    || !matches!(next.slot.open(), Some(TxnHealth::Failed { .. })))
            {
                return Err("FailedTxnBlocksFurtherStatements");
            }
        }
        if matches!(next.slot, TxnSlot::BatchFailed(_)) && next.pin_held {
            return Err("BatchFailedNeverRetainsOpenBatch");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if matches!(self.slot, TxnSlot::Idle) {
            Ok(())
        } else {
            Err("TxnSlotDeadlockedBeforeIdle")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TxnFair {
    CommitOrRollbackExplicit,
    CommitWriteBatch,
}

impl Fair for TxnModel {
    type Class = TxnFair;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        match event {
            TxnEvent::CommitExplicit | TxnEvent::RollbackExplicit => {
                Some(TxnFair::CommitOrRollbackExplicit)
            }
            TxnEvent::CommitWriteBatch { flush_ok: true } => Some(TxnFair::CommitWriteBatch),
            _ => None,
        }
    }

    fn strong(_: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_txn_slot_and_open_txn_safety_witnesses_and_liveness() {
    let init = TxnModel::new();
    let stats = kla::checker(init.clone())
        .exact()
        .max_states(100_000)
        .check()
        .unwrap();
    assert!(stats.distinct > 20);

    assert_witness(&init, "Explicit failed blocks statement", |s| {
        matches!(s.slot, TxnSlot::Explicit(TxnHealth::Failed { .. })) && s.blocked_after_fail
    });
    assert_witness(
        &init,
        "Batch statement rollback keeps BatchOpen active",
        |s| matches!(s.slot, TxnSlot::BatchOpen(TxnHealth::Active(_))) && s.batch_stmt_rolled_back,
    );
    assert_witness(
        &init,
        "Pre-drain failed batch releases pin into BatchFailed",
        |s| {
            matches!(s.slot, TxnSlot::BatchFailed(ErrKind::BatchRollback))
                && s.pre_drain_batch_failed
                && !s.pin_held
        },
    );
    assert_witness(&init, "Flush failure enters BatchFailed", |s| {
        matches!(s.slot, TxnSlot::BatchFailed(ErrKind::BatchFlush)) && !s.pin_held
    });

    kla::checker(init)
        .exact()
        .max_states(100_000)
        .live(&[
            Property::leads_to(
                "ExplicitActiveRecoversToIdle",
                |s: &TxnModel| matches!(s.slot, TxnSlot::Explicit(TxnHealth::Active(_))),
                |s: &TxnModel| matches!(s.slot, TxnSlot::Idle),
            ),
            Property::leads_to(
                "ExplicitFailedRecoversViaRollback",
                |s: &TxnModel| matches!(s.slot, TxnSlot::Explicit(TxnHealth::Failed { .. })),
                |s: &TxnModel| matches!(s.slot, TxnSlot::Idle),
            ),
            Property::leads_to(
                "BatchOpenRecoversToIdle",
                |s: &TxnModel| matches!(s.slot, TxnSlot::BatchOpen(_)),
                |s: &TxnModel| matches!(s.slot, TxnSlot::Idle),
            ),
            Property::leads_to(
                "BatchFailedRecoversToIdle",
                |s: &TxnModel| matches!(s.slot, TxnSlot::BatchFailed(_)),
                |s: &TxnModel| matches!(s.slot, TxnSlot::Idle),
            ),
        ])
        .unwrap();
}
