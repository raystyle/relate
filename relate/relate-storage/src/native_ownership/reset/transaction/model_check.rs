use kla::{Disabled, Explore, Fair, Machine, Property};

use super::ResetTransactionKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PlanModel {
    None,
    Root,
    WalStandalone,
    WalContainingRoot,
    WalThenRoot,
}

impl PlanModel {
    #[allow(dead_code)]
    fn from_transaction_kind(kind: &ResetTransactionKind) -> Self {
        match kind {
            ResetTransactionKind::None { .. } => Self::None,
            ResetTransactionKind::Root { .. } => Self::Root,
            ResetTransactionKind::Wal {
                contained_root: None,
                ..
            } => Self::WalStandalone,
            ResetTransactionKind::Wal {
                contained_root: Some(_),
                ..
            } => Self::WalContainingRoot,
            ResetTransactionKind::WalThenRoot { .. } => Self::WalThenRoot,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MoveState {
    NotMoved,
    Reserved,
    MovedNotDurable,
    Durable,
    Restored,
    Stranded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MarkerState {
    Absent,
    Durable,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TxPhase {
    Init,
    StagingWal,
    StagingRoot,
    ReadyCleanup,
    RollingBackRoot,
    RollingBackWal,
    RemovingMarker,
    Completed,
    RolledBack,
    Stranded { uncertain_barrier: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ResetTxModel {
    plan: PlanModel,
    phase: TxPhase,
    marker: MarkerState,
    wal: MoveState,
    root: MoveState,
    cleanup_failed: bool,
}

macro_rules! event_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        enum $name {
            $($variant,)+
        }

        impl $name {
            const ALL: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

event_enum!(ResetEvent {
    CreateMarkerOk,
    CreateMarkerFail,
    BeginStage,
    ReserveWal,
    WalReserveBarrierFail,
    RenameWal,
    WalRenameFail,
    WalSyncOk,
    WalSyncFail,
    WalStagedHookFail,
    ReserveRoot,
    RootReserveBarrierFail,
    RenameRoot,
    RootRenameFail,
    RootSyncOk,
    RootSyncFail,
    RootStagedHookFail,
    RollbackRootOk,
    RollbackRootFail,
    RollbackWalOk,
    RollbackWalFail,
    RemoveMarkerOk,
    RemoveMarkerFail,
    CleanupOk,
});

impl ResetTxModel {
    fn new(plan: PlanModel) -> Self {
        Self {
            plan,
            phase: TxPhase::Init,
            marker: MarkerState::Absent,
            wal: MoveState::NotMoved,
            root: MoveState::NotMoved,
            cleanup_failed: false,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            TxPhase::Completed | TxPhase::RolledBack | TxPhase::Stranded { .. }
        )
    }

    fn has_wal_move(&self) -> bool {
        matches!(
            self.plan,
            PlanModel::WalStandalone | PlanModel::WalContainingRoot | PlanModel::WalThenRoot
        )
    }

    fn has_root_move(&self) -> bool {
        matches!(self.plan, PlanModel::Root | PlanModel::WalThenRoot)
    }
}

impl Machine for ResetTxModel {
    type Event = ResetEvent;
    type Output = ();

    fn step(
        &mut self,
        event: Self::Event,
        _out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        match (self.plan, self.phase, event) {
            (PlanModel::WalThenRoot, TxPhase::Init, ResetEvent::CreateMarkerOk) => {
                self.marker = MarkerState::Durable;
                self.phase = TxPhase::StagingWal;
                Ok(())
            }
            (PlanModel::WalThenRoot, TxPhase::Init, ResetEvent::CreateMarkerFail) => {
                self.marker = MarkerState::Durable;
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: true,
                };
                Ok(())
            }
            (PlanModel::None, TxPhase::Init, ResetEvent::BeginStage) => {
                self.phase = TxPhase::ReadyCleanup;
                Ok(())
            }
            (PlanModel::Root, TxPhase::Init, ResetEvent::BeginStage) => {
                self.phase = TxPhase::StagingRoot;
                Ok(())
            }
            (
                PlanModel::WalStandalone | PlanModel::WalContainingRoot,
                TxPhase::Init,
                ResetEvent::BeginStage,
            ) => {
                self.phase = TxPhase::StagingWal;
                Ok(())
            }

            (_, TxPhase::StagingWal, ResetEvent::ReserveWal) if self.wal == MoveState::NotMoved => {
                self.wal = MoveState::Reserved;
                Ok(())
            }
            (_, TxPhase::StagingWal, ResetEvent::WalReserveBarrierFail)
                if self.wal == MoveState::Reserved =>
            {
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: true,
                };
                Ok(())
            }
            (_, TxPhase::StagingWal, ResetEvent::RenameWal) if self.wal == MoveState::Reserved => {
                self.wal = MoveState::MovedNotDurable;
                Ok(())
            }
            (_, TxPhase::StagingWal, ResetEvent::WalRenameFail)
                if self.wal == MoveState::Reserved =>
            {
                self.wal = MoveState::NotMoved;
                self.phase = if self.plan == PlanModel::WalThenRoot {
                    TxPhase::RemovingMarker
                } else {
                    TxPhase::RolledBack
                };
                Ok(())
            }
            (_, TxPhase::StagingWal, ResetEvent::WalSyncOk)
                if self.wal == MoveState::MovedNotDurable =>
            {
                self.wal = MoveState::Durable;
                self.phase = match self.plan {
                    PlanModel::WalThenRoot => TxPhase::StagingRoot,
                    _ => TxPhase::ReadyCleanup,
                };
                Ok(())
            }
            (_, TxPhase::StagingWal, ResetEvent::WalSyncFail)
                if self.wal == MoveState::MovedNotDurable =>
            {
                self.wal = MoveState::Stranded;
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: true,
                };
                Ok(())
            }
            (
                PlanModel::WalThenRoot | PlanModel::WalContainingRoot | PlanModel::WalStandalone,
                TxPhase::StagingWal,
                ResetEvent::WalStagedHookFail,
            ) if self.wal == MoveState::MovedNotDurable => {
                self.wal = MoveState::Durable;
                self.phase = match self.plan {
                    PlanModel::WalThenRoot => TxPhase::RollingBackRoot,
                    PlanModel::WalContainingRoot | PlanModel::WalStandalone => {
                        TxPhase::RollingBackWal
                    }
                    PlanModel::None | PlanModel::Root => return Err(Disabled),
                };
                Ok(())
            }

            (_, TxPhase::StagingRoot, ResetEvent::ReserveRoot)
                if self.root == MoveState::NotMoved =>
            {
                self.root = MoveState::Reserved;
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RootReserveBarrierFail)
                if self.root == MoveState::Reserved =>
            {
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: true,
                };
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RenameRoot)
                if self.root == MoveState::Reserved =>
            {
                self.root = MoveState::MovedNotDurable;
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RootRenameFail)
                if self.root == MoveState::Reserved =>
            {
                self.root = MoveState::NotMoved;
                self.phase = TxPhase::RollingBackRoot;
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RootSyncOk)
                if self.root == MoveState::MovedNotDurable =>
            {
                self.root = MoveState::Durable;
                self.phase = TxPhase::ReadyCleanup;
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RootSyncFail)
                if self.root == MoveState::MovedNotDurable =>
            {
                self.root = MoveState::Stranded;
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: true,
                };
                Ok(())
            }
            (_, TxPhase::StagingRoot, ResetEvent::RootStagedHookFail)
                if self.root == MoveState::MovedNotDurable =>
            {
                self.root = MoveState::Durable;
                self.phase = TxPhase::RollingBackRoot;
                Ok(())
            }

            (_, TxPhase::RollingBackRoot, ResetEvent::RollbackRootOk) => {
                if self.root == MoveState::Durable {
                    self.root = MoveState::Restored;
                }
                self.phase = if self.has_wal_move() {
                    TxPhase::RollingBackWal
                } else {
                    TxPhase::RolledBack
                };
                Ok(())
            }
            (_, TxPhase::RollingBackRoot, ResetEvent::RollbackRootFail)
                if self.root == MoveState::Durable =>
            {
                self.root = MoveState::Stranded;
                if self.wal == MoveState::Durable {
                    self.wal = MoveState::Stranded;
                }
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: false,
                };
                Ok(())
            }
            (
                PlanModel::WalStandalone | PlanModel::WalContainingRoot | PlanModel::WalThenRoot,
                TxPhase::RollingBackWal,
                ResetEvent::RollbackWalOk,
            ) => {
                let allowed = match self.plan {
                    PlanModel::WalStandalone => false,
                    PlanModel::WalContainingRoot => true,
                    PlanModel::WalThenRoot => {
                        matches!(self.root, MoveState::NotMoved | MoveState::Restored)
                    }
                    PlanModel::None | PlanModel::Root => return Err(Disabled),
                };
                if !allowed {
                    if self.wal == MoveState::Durable {
                        self.wal = MoveState::Stranded;
                    }
                    self.phase = TxPhase::Stranded {
                        uncertain_barrier: false,
                    };
                    return Ok(());
                }
                if self.wal == MoveState::Durable {
                    self.wal = MoveState::Restored;
                }
                self.phase = if self.plan == PlanModel::WalThenRoot {
                    TxPhase::RemovingMarker
                } else {
                    TxPhase::RolledBack
                };
                Ok(())
            }
            (_, TxPhase::RollingBackWal, ResetEvent::RollbackWalFail)
                if self.wal == MoveState::Durable =>
            {
                self.wal = MoveState::Stranded;
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: false,
                };
                Ok(())
            }
            (PlanModel::WalThenRoot, TxPhase::RemovingMarker, ResetEvent::RemoveMarkerOk) => {
                self.marker = MarkerState::Removed;
                self.phase = TxPhase::RolledBack;
                Ok(())
            }
            (PlanModel::WalThenRoot, TxPhase::RemovingMarker, ResetEvent::RemoveMarkerFail) => {
                self.cleanup_failed = true;
                self.phase = TxPhase::Stranded {
                    uncertain_barrier: false,
                };
                Ok(())
            }

            (_, TxPhase::ReadyCleanup, ResetEvent::CleanupOk) => {
                self.phase = TxPhase::Completed;
                Ok(())
            }
            _ => Err(Disabled),
        }
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        if self.plan != PlanModel::WalThenRoot && self.marker != MarkerState::Absent {
            return Err("MarkerOutsideTwoMovePlan");
        }
        if self.plan == PlanModel::WalThenRoot
            && self.wal != MoveState::NotMoved
            && self.marker == MarkerState::Absent
        {
            return Err("WalMovedBeforeMarkerDurable");
        }
        if self.plan == PlanModel::WalThenRoot
            && self.root != MoveState::NotMoved
            && !matches!(
                self.wal,
                MoveState::Durable | MoveState::Restored | MoveState::Stranded
            )
        {
            return Err("RootMovedBeforeWalDurable");
        }
        if !self.has_wal_move() && self.wal != MoveState::NotMoved {
            return Err("UnexpectedWalMove");
        }
        if !self.has_root_move() && self.root != MoveState::NotMoved {
            return Err("UnexpectedRootMove");
        }
        if self.plan == PlanModel::WalStandalone && self.wal == MoveState::Restored {
            return Err("RestoredWalToAbsentRoot");
        }
        if self.wal == MoveState::Restored && self.root == MoveState::Stranded {
            return Err("RestoredWalWithoutRestoredRoot");
        }
        if self.marker == MarkerState::Removed
            && (self.wal == MoveState::Stranded
                || self.root == MoveState::Stranded
                || self.cleanup_failed)
        {
            return Err("RemovedMarkerDespiteStrandedData");
        }
        if matches!(
            self.phase,
            TxPhase::Stranded {
                uncertain_barrier: true
            }
        ) && (self.wal == MoveState::Restored
            || self.root == MoveState::Restored
            || self.marker == MarkerState::Removed)
        {
            return Err("RolledBackAfterUncertainBarrier");
        }
        Ok(())
    }
}

impl Explore for ResetTxModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend_from_slice(ResetEvent::ALL);
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        if self.is_terminal() {
            Ok(())
        } else {
            Err("NonTerminalDeadlock")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ResetFairClass {
    Step,
}

impl Fair for ResetTxModel {
    type Class = ResetFairClass;

    fn fairness(&self, _event: &Self::Event) -> Option<Self::Class> {
        Some(ResetFairClass::Step)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn reset_transaction_model_safety_witnesses_and_liveness() {
    for plan in [
        PlanModel::None,
        PlanModel::Root,
        PlanModel::WalStandalone,
        PlanModel::WalContainingRoot,
        PlanModel::WalThenRoot,
    ] {
        let init = ResetTxModel::new(plan);
        let stats = kla::checker(init).exact().check().unwrap();
        assert!(stats.distinct >= 2, "{plan:?}");

        let completed = kla::checker(init)
            .exact()
            .find(|s, _| s.phase == TxPhase::Completed)
            .unwrap();
        assert!(completed.is_some(), "{plan:?} must reach Completed");

        let props = [Property::eventually(
            "EventuallyReachesTerminalOutcome",
            ResetTxModel::is_terminal,
        )];
        kla::checker(init).exact().live(&props).unwrap();
    }

    let two_move = ResetTxModel::new(PlanModel::WalThenRoot);
    assert!(kla::checker(two_move)
        .exact()
        .find(|s, _| s.phase == TxPhase::RolledBack
            && s.wal == MoveState::Restored
            && s.root == MoveState::Restored
            && s.marker == MarkerState::Removed)
        .unwrap()
        .is_some());
    assert!(kla::checker(two_move)
        .exact()
        .find(|s, _| s.phase
            == TxPhase::Stranded {
                uncertain_barrier: true
            }
            && s.marker == MarkerState::Durable)
        .unwrap()
        .is_some());
    assert!(kla::checker(two_move)
        .exact()
        .find(|s, _| s.phase
            == TxPhase::Stranded {
                uncertain_barrier: false
            }
            && s.root == MoveState::Stranded
            && s.wal == MoveState::Stranded
            && s.marker == MarkerState::Durable)
        .unwrap()
        .is_some());

    let wal_only = ResetTxModel::new(PlanModel::WalStandalone);
    assert!(kla::checker(wal_only)
        .exact()
        .find(|s, _| s.phase
            == TxPhase::Stranded {
                uncertain_barrier: false
            }
            && s.wal == MoveState::Stranded)
        .unwrap()
        .is_some());
}
