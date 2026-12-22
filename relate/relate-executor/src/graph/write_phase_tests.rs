use std::collections::BTreeMap;
use std::sync::Arc;

use kla::{Disabled, Explore, Fair, Machine, Property};
use relate_core::{Error, Node, PropertyMap};

use super::write_window::{RedoMode, RestoreGate, WritePhase};
use super::Graph;
use crate::redo::{IndexDetailSpec, IndexKindSpec, RedoOp};

fn sample_redo() -> RedoOp {
    RedoOp::DeleteRel { id: 1 }
}

#[test]
fn replay_error_aborts_write_phase_and_rolls_back_partial_ops() {
    let g = Graph::default();
    g.finish_restore();
    let bad_detail = RedoOp::CatalogIndexDetail {
        name: "bad".into(),
        detail: IndexDetailSpec {
            kind: IndexKindSpec::Range,
            relationship: false,
            labels: vec!["N".into()],
            properties: vec!["k".into()],
            with_properties: Vec::new(),
        },
        options: "{not-json".into(),
    };
    let ops = vec![
        RedoOp::CreateNode {
            id: 0,
            labels: Arc::new(vec!["N".into()]),
            properties: PropertyMap::share(BTreeMap::new()),
        },
        bad_detail,
    ];
    assert!(g.apply_redo_preflighted(ops, 1, None).is_err());
    assert!(!g.in_write_window());
    assert_eq!(g.commit_ts(), 0);
    assert!(g.all_node_ids().is_empty());

    g.begin_write().unwrap();
    let id = g.create_node(vec!["Ok".into()], BTreeMap::new()).unwrap();
    assert_eq!(g.pending_redo_snapshot().len(), 1);
    g.commit_write();
    assert!(!g.in_write_window());
    assert_eq!(g.commit_ts(), 1);
    assert_eq!(g.all_node_ids(), vec![id]);
}

#[test]
fn write_phase_enforces_restore_exclusion_and_abort_preserves_restore_gate() {
    let g = Graph::default();
    let node = |id, labels: Vec<String>| {
        Node::new(id, Arc::new(labels), PropertyMap::share(BTreeMap::new()))
    };
    g.load_checkpoint_node(node(0, vec!["A".into()])).unwrap();
    g.begin_write_at(2).unwrap();
    assert!(g.in_write_window());
    assert!(g.recording());
    assert!(matches!(
        g.begin_write_at(3),
        Err(Error::Execution(ref msg)) if msg.contains("already open")
    ));
    assert!(matches!(
        g.load_checkpoint_node(node(1, vec![])),
        Err(Error::Storage(ref msg)) if msg.contains("write is open")
    ));
    g.abort_write();
    assert!(!g.in_write_window());
    g.load_checkpoint_node(node(1, vec!["B".into()])).unwrap();

    g.begin_write().unwrap();
    g.create_node(vec!["C".into()], BTreeMap::new()).unwrap();
    g.commit_write();
    assert!(matches!(
        g.load_checkpoint_node(node(2, vec![])),
        Err(Error::Storage(ref msg)) if msg.contains("committed writes")
    ));
}

#[test]
fn kla_write_phase_safety_reachability_and_liveness() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ModelPhase {
        Restoring,
        Idle,
        Recording {
            write_ts: u64,
            redo_len: usize,
            return_to: RestoreGate,
        },
        Replaying {
            write_ts: u64,
            return_to: RestoreGate,
        },
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    #[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
    struct WriteModel {
        phase: ModelPhase,
        published_ts: u64,
        ever_closed_restore: bool,
        writes_completed: u8,
        replays_aborted: u8,
        loaded_checkpoint: bool,
        rejected_max_ts: bool,
        suppressed_replay_redo: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Event {
        LoadCheckpoint,
        FinishRestore,
        BeginWrite,
        BeginWriteMaxTs,
        PushRedo,
        CommitWrite,
        AbortWrite,
        BeginReplay,
        ReplayErrorAbort,
        CommitReplay,
    }

    impl Event {
        const ALL: [Self; 10] = [
            Self::LoadCheckpoint,
            Self::FinishRestore,
            Self::BeginWrite,
            Self::BeginWriteMaxTs,
            Self::PushRedo,
            Self::CommitWrite,
            Self::AbortWrite,
            Self::BeginReplay,
            Self::ReplayErrorAbort,
            Self::CommitReplay,
        ];
    }

    const MAX_CYCLES: u8 = 2;

    impl WriteModel {
        fn to_phase(&self) -> WritePhase {
            match self.phase {
                ModelPhase::Restoring => WritePhase::Restoring,
                ModelPhase::Idle => WritePhase::Idle,
                ModelPhase::Recording {
                    redo_len,
                    return_to,
                    ..
                } => WritePhase::Writing {
                    redo: RedoMode::Recording(vec![sample_redo(); redo_len]),
                    return_to,
                },
                ModelPhase::Replaying { return_to, .. } => WritePhase::Writing {
                    redo: RedoMode::Replaying,
                    return_to,
                },
            }
        }

        fn matches_phase(&self, phase: &WritePhase) -> bool {
            match (self.phase, phase) {
                (ModelPhase::Restoring, WritePhase::Restoring)
                | (ModelPhase::Idle, WritePhase::Idle) => true,
                (
                    ModelPhase::Recording {
                        redo_len,
                        return_to,
                        ..
                    },
                    WritePhase::Writing {
                        redo: RedoMode::Recording(ops),
                        return_to: actual_return,
                    },
                ) => redo_len == ops.len() && return_to == *actual_return,
                (
                    ModelPhase::Replaying { return_to, .. },
                    WritePhase::Writing {
                        redo: RedoMode::Replaying,
                        return_to: actual_return,
                    },
                ) => return_to == *actual_return,
                _ => false,
            }
        }
    }

    impl Machine for WriteModel {
        type Event = Event;
        type Output = ();

        fn step(&mut self, event: Event, _out: &mut Vec<()>) -> std::result::Result<(), Disabled> {
            let mut phase = self.to_phase();
            match event {
                Event::LoadCheckpoint => {
                    if self.phase != ModelPhase::Restoring || self.loaded_checkpoint {
                        return Err(Disabled);
                    }
                    assert!(phase.check_restoring().is_ok());
                    self.loaded_checkpoint = true;
                }
                Event::FinishRestore => {
                    if self.phase != ModelPhase::Restoring {
                        return Err(Disabled);
                    }
                    phase.close_restoring();
                    self.phase = ModelPhase::Idle;
                    self.ever_closed_restore = true;
                }
                Event::BeginWrite => {
                    if self.writes_completed >= MAX_CYCLES {
                        return Err(Disabled);
                    }
                    let next_ts = self.published_ts + 1;
                    if phase.begin_write(next_ts).is_err() {
                        return Err(Disabled);
                    }
                    let return_to = match self.phase {
                        ModelPhase::Restoring => RestoreGate::Open,
                        ModelPhase::Idle => RestoreGate::Closed,
                        ModelPhase::Recording { .. } | ModelPhase::Replaying { .. } => {
                            unreachable!("SUT rejects begin_write while already Writing")
                        }
                    };
                    self.phase = ModelPhase::Recording {
                        write_ts: next_ts,
                        redo_len: 0,
                        return_to,
                    };
                }
                Event::BeginWriteMaxTs => {
                    if self.rejected_max_ts {
                        return Err(Disabled);
                    }
                    let before_len = phase.pending_redo_snapshot().len();
                    assert!(phase.begin_write(u64::MAX).is_err());
                    assert_eq!(phase.pending_redo_snapshot().len(), before_len);
                    self.rejected_max_ts = true;
                }
                Event::PushRedo => match self.phase {
                    ModelPhase::Recording {
                        write_ts,
                        redo_len,
                        return_to,
                    } if redo_len < 1 => {
                        phase.push_redo(sample_redo());
                        self.phase = ModelPhase::Recording {
                            write_ts,
                            redo_len: redo_len + 1,
                            return_to,
                        };
                    }
                    ModelPhase::Replaying { .. } if !self.suppressed_replay_redo => {
                        phase.push_redo(sample_redo());
                        assert!(phase.pending_redo_snapshot().is_empty());
                        self.suppressed_replay_redo = true;
                    }
                    _ => return Err(Disabled),
                },
                Event::CommitWrite => {
                    let ModelPhase::Recording { write_ts, .. } = self.phase else {
                        return Err(Disabled);
                    };
                    self.published_ts = write_ts;
                    phase.finish_commit();
                    self.phase = ModelPhase::Idle;
                    self.ever_closed_restore = true;
                    self.writes_completed += 1;
                }
                Event::AbortWrite => {
                    let ModelPhase::Recording { return_to, .. } = self.phase else {
                        return Err(Disabled);
                    };
                    phase.finish_abort();
                    self.phase = match return_to {
                        RestoreGate::Open => ModelPhase::Restoring,
                        RestoreGate::Closed => ModelPhase::Idle,
                    };
                    self.writes_completed += 1;
                }
                Event::BeginReplay => {
                    if self.writes_completed >= MAX_CYCLES
                        || !matches!(self.phase, ModelPhase::Restoring | ModelPhase::Idle)
                    {
                        return Err(Disabled);
                    }
                    let next_ts = self.published_ts + 1;
                    phase.begin_replay(next_ts).expect("valid ts");
                    let return_to = match self.phase {
                        ModelPhase::Restoring => RestoreGate::Open,
                        ModelPhase::Idle => RestoreGate::Closed,
                        ModelPhase::Recording { .. } | ModelPhase::Replaying { .. } => {
                            unreachable!("guarded above")
                        }
                    };
                    self.phase = ModelPhase::Replaying {
                        write_ts: next_ts,
                        return_to,
                    };
                }
                Event::ReplayErrorAbort => {
                    let ModelPhase::Replaying { return_to, .. } = self.phase else {
                        return Err(Disabled);
                    };
                    phase.finish_abort();
                    self.phase = match return_to {
                        RestoreGate::Open => ModelPhase::Restoring,
                        RestoreGate::Closed => ModelPhase::Idle,
                    };
                    self.replays_aborted += 1;
                    self.writes_completed += 1;
                }
                Event::CommitReplay => {
                    let ModelPhase::Replaying { write_ts, .. } = self.phase else {
                        return Err(Disabled);
                    };
                    self.published_ts = write_ts;
                    phase.finish_commit();
                    self.phase = ModelPhase::Idle;
                    self.ever_closed_restore = true;
                    self.writes_completed += 1;
                }
            }
            assert!(
                self.matches_phase(&phase),
                "expected {:?} did not match SUT {:?}",
                self.phase,
                phase
            );
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            let phase = self.to_phase();
            if self.ever_closed_restore && phase.check_restoring().is_ok() {
                return Err("RestoringReopenedAfterClose");
            }
            let expecting_write = matches!(
                self.phase,
                ModelPhase::Recording { .. } | ModelPhase::Replaying { .. }
            );
            if expecting_write != phase.is_writing() {
                return Err("IsWritingMismatch");
            }
            if matches!(self.phase, ModelPhase::Replaying { .. }) && phase.is_recording() {
                return Err("ReplayingReportedRecording");
            }
            Ok(())
        }
    }

    impl Explore for WriteModel {
        fn events(&self, out: &mut Vec<Event>) {
            out.extend(Event::ALL);
        }

        fn transition(
            &self,
            event: &Event,
            next: &Self,
            _out: &[()],
        ) -> std::result::Result<(), &'static str> {
            if self.ever_closed_restore && next.phase == ModelPhase::Restoring {
                return Err("TransitionReturnedToRestoringAfterClose");
            }
            if matches!(event, Event::ReplayErrorAbort | Event::AbortWrite)
                && next.published_ts != self.published_ts
            {
                return Err("AbortPublishedTimestamp");
            }
            if matches!(event, Event::CommitWrite | Event::CommitReplay)
                && next.phase != ModelPhase::Idle
            {
                return Err("CommitDidNotReachIdle");
            }
            if matches!(event, Event::AbortWrite | Event::ReplayErrorAbort)
                && matches!(
                    next.phase,
                    ModelPhase::Recording { .. } | ModelPhase::Replaying { .. }
                )
            {
                return Err("AbortLeftWriteOpen");
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if self.phase == ModelPhase::Idle
                && self.writes_completed == MAX_CYCLES
                && self.rejected_max_ts
            {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for WriteModel {
        type Class = Event;

        fn fairness(&self, event: &Event) -> Option<Event> {
            Some(*event)
        }

        fn strong(_class: &Event) -> bool {
            false
        }
    }

    let init = WriteModel {
        phase: ModelPhase::Restoring,
        published_ts: 0,
        ever_closed_restore: false,
        writes_completed: 0,
        replays_aborted: 0,
        loaded_checkpoint: false,
        rejected_max_ts: false,
        suppressed_replay_redo: false,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);

    let can_reach = |pred: fn(&WriteModel) -> bool| {
        kla::checker(init.clone())
            .exact()
            .find(|m, _| pred(m))
            .unwrap()
            .is_some()
    };
    assert!(can_reach(|m| {
        m.phase == ModelPhase::Idle && m.writes_completed == 0
    }));
    assert!(can_reach(|m| {
        m.phase == ModelPhase::Idle && m.replays_aborted > 0
    }));
    assert!(can_reach(|m| {
        m.phase == ModelPhase::Restoring && m.writes_completed > 0
    }));
    assert!(can_reach(|m| {
        m.phase == ModelPhase::Idle && m.published_ts == 2
    }));

    let properties = [
        Property::eventually("EventuallyClosesRestore", |m: &WriteModel| {
            m.ever_closed_restore
        }),
        Property::leads_to(
            "WritingEventuallyClosesWindow",
            |m: &WriteModel| {
                matches!(
                    m.phase,
                    ModelPhase::Recording { .. } | ModelPhase::Replaying { .. }
                )
            },
            |m: &WriteModel| matches!(m.phase, ModelPhase::Restoring | ModelPhase::Idle),
        ),
        Property::steps_settle(
            "ClosedRestoreNeverReopens",
            |a: &WriteModel, b: &WriteModel| {
                !a.ever_closed_restore || b.phase != ModelPhase::Restoring
            },
        ),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
