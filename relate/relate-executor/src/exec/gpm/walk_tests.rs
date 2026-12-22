use kla::{Disabled, Explore, Fair, Machine, Property};

fn check_stack_shape<F>(
    frames: &[F],
    max_depth: u8,
    depth_of: impl Fn(&F) -> u8,
    is_waiting: impl Fn(&F) -> bool,
    top_ok: impl Fn(&F) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if frames.is_empty() {
        return Ok(());
    }
    let owners = frames.iter().filter(|f| !is_waiting(f)).count();
    if owners != 1 {
        return Err("StateOwnershipNotUnique");
    }
    let top_idx = frames.len() - 1;
    for (idx, frame) in frames.iter().enumerate() {
        let depth = depth_of(frame);
        if depth as usize != idx || depth > max_depth {
            return Err("DepthMismatch");
        }
        if idx < top_idx {
            if !is_waiting(frame) {
                return Err("NonTopFrameNotWaitingChild");
            }
        } else {
            if is_waiting(frame) {
                return Err("TopFrameWaitingChild");
            }
            top_ok(frame)?;
        }
    }
    Ok(())
}

mod rel_kla_model {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) enum Phase {
        Entry {
            state_depth: u8,
        },
        Armed {
            state_depth: u8,
        },
        Loop {
            state_depth: u8,
            neighbors: u8,
            cursor: u8,
        },
        WaitingChild {
            neighbors: u8,
            cursor: u8,
        },
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) struct Frame {
        pub(super) hops: u8,
        pub(super) has_parent: bool,
        pub(super) phase: Phase,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) struct RelStackModel {
        pub(super) max_hops: u8,
        pub(super) frames: Vec<Frame>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(super) enum RelEvent {
        EntryToArmed,
        ArmedFinishAtMax,
        ArmedCollect(u8),
        LoopRejectCandidate,
        LoopDescend,
        LoopExhausted,
    }

    impl RelStackModel {
        pub(super) fn new(max_hops: u8) -> Self {
            Self {
                max_hops,
                frames: vec![Frame {
                    hops: 0,
                    has_parent: false,
                    phase: Phase::Entry { state_depth: 0 },
                }],
            }
        }

        fn finish_top(&mut self, has_parent: bool, state_depth: u8) {
            if !has_parent {
                debug_assert_eq!(state_depth, 0);
                return;
            }
            let parent = self
                .frames
                .pop()
                .expect("hop-opened level sits on WaitingChild parent");
            match parent.phase {
                Phase::WaitingChild { neighbors, cursor } => {
                    self.frames.push(Frame {
                        hops: parent.hops,
                        has_parent: parent.has_parent,
                        phase: Phase::Loop {
                            state_depth: state_depth - 1,
                            neighbors,
                            cursor: cursor + 1,
                        },
                    });
                }
                _ => panic!("parent must be WaitingChild"),
            }
        }
    }

    impl Machine for RelStackModel {
        type Event = RelEvent;
        type Output = ();

        fn step(
            &mut self,
            event: Self::Event,
            _out: &mut Vec<Self::Output>,
        ) -> Result<(), Disabled> {
            let Some(top) = self.frames.pop() else {
                return Err(Disabled);
            };
            match (event, top.phase) {
                (RelEvent::EntryToArmed, Phase::Entry { state_depth }) => {
                    self.frames.push(Frame {
                        hops: top.hops,
                        has_parent: top.has_parent,
                        phase: Phase::Armed { state_depth },
                    });
                }
                (RelEvent::ArmedFinishAtMax, Phase::Armed { state_depth }) => {
                    self.finish_top(top.has_parent, state_depth);
                }
                (RelEvent::ArmedCollect(n), Phase::Armed { state_depth }) => {
                    self.frames.push(Frame {
                        hops: top.hops,
                        has_parent: top.has_parent,
                        phase: Phase::Loop {
                            state_depth,
                            neighbors: n,
                            cursor: 0,
                        },
                    });
                }
                (
                    RelEvent::LoopRejectCandidate,
                    Phase::Loop {
                        state_depth,
                        neighbors,
                        cursor,
                    },
                ) => {
                    self.frames.push(Frame {
                        hops: top.hops,
                        has_parent: top.has_parent,
                        phase: Phase::Loop {
                            state_depth,
                            neighbors,
                            cursor: cursor + 1,
                        },
                    });
                }
                (
                    RelEvent::LoopDescend,
                    Phase::Loop {
                        state_depth,
                        neighbors,
                        cursor,
                    },
                ) => {
                    self.frames.push(Frame {
                        hops: top.hops,
                        has_parent: top.has_parent,
                        phase: Phase::WaitingChild { neighbors, cursor },
                    });
                    self.frames.push(Frame {
                        hops: top.hops + 1,
                        has_parent: true,
                        phase: Phase::Entry {
                            state_depth: state_depth + 1,
                        },
                    });
                }
                (RelEvent::LoopExhausted, Phase::Loop { state_depth, .. }) => {
                    self.finish_top(top.has_parent, state_depth);
                }
                (_, phase) => {
                    self.frames.push(Frame {
                        hops: top.hops,
                        has_parent: top.has_parent,
                        phase,
                    });
                    return Err(Disabled);
                }
            }
            Ok(())
        }

        fn invariant(&self) -> Result<(), &'static str> {
            check_stack_shape(
                &self.frames,
                self.max_hops,
                |f| f.hops,
                |f| matches!(f.phase, Phase::WaitingChild { .. }),
                |top| match top.phase {
                    Phase::Entry { state_depth }
                    | Phase::Armed { state_depth }
                    | Phase::Loop { state_depth, .. }
                        if state_depth == top.hops =>
                    {
                        Ok(())
                    }
                    _ => Err("StateHopDepthDrift"),
                },
            )
        }
    }

    impl Explore for RelStackModel {
        fn events(&self, out: &mut Vec<Self::Event>) {
            let Some(top) = self.frames.last() else {
                return;
            };
            match top.phase {
                Phase::Entry { .. } => out.push(RelEvent::EntryToArmed),
                Phase::Armed { .. } => {
                    if top.hops >= self.max_hops {
                        out.push(RelEvent::ArmedFinishAtMax);
                    } else {
                        out.push(RelEvent::ArmedCollect(0));
                        out.push(RelEvent::ArmedCollect(2));
                    }
                }
                Phase::Loop {
                    neighbors, cursor, ..
                } => {
                    if cursor >= neighbors {
                        out.push(RelEvent::LoopExhausted);
                    } else {
                        out.push(RelEvent::LoopRejectCandidate);
                        out.push(RelEvent::LoopDescend);
                    }
                }
                Phase::WaitingChild { .. } => {}
            }
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if self.frames.is_empty() {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for RelStackModel {
        type Class = RelEvent;

        fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
            Some(*event)
        }

        fn strong(_class: &Self::Class) -> bool {
            false
        }
    }
}

mod qpp_kla_model {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) enum Phase {
        Entry { trail_len: u8 },
        Armed { trail_len: u8 },
        Body { trail_len: u8, remaining_iters: u8 },
        WaitingChild { remaining_iters: u8 },
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) struct Frame {
        pub(super) count: u8,
        pub(super) marks: u8,
        pub(super) parent: Option<usize>,
        pub(super) phase: Phase,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(super) struct QppStackModel {
        pub(super) max_reps: u8,
        pub(super) frames: Vec<Frame>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(super) enum QppEvent {
        EntryToArmed,
        ArmedFinishAtMax,
        ArmedBoundaryReject,
        ArmedStartBody(u8),
        BodySkipIter,
        BodyDescend,
        BodyFinish,
    }

    impl QppStackModel {
        pub(super) fn new(max_reps: u8) -> Self {
            Self {
                max_reps,
                frames: vec![Frame {
                    count: 0,
                    marks: 0,
                    parent: None,
                    phase: Phase::Entry { trail_len: 0 },
                }],
            }
        }

        fn finish_top(&mut self, parent: Option<usize>, trail_len: u8) {
            let Some(owner) = parent else {
                debug_assert_eq!(trail_len, 0);
                return;
            };
            let parent_frame = self
                .frames
                .get_mut(owner)
                .expect("descent child finishes on live owner");
            match parent_frame.phase {
                Phase::WaitingChild { remaining_iters } => {
                    parent_frame.phase = Phase::Body {
                        trail_len: trail_len.min(parent_frame.marks),
                        remaining_iters,
                    };
                }
                _ => panic!("parent must be WaitingChild"),
            }
        }
    }

    impl Machine for QppStackModel {
        type Event = QppEvent;
        type Output = ();

        fn step(
            &mut self,
            event: Self::Event,
            _out: &mut Vec<Self::Output>,
        ) -> Result<(), Disabled> {
            let Some(top) = self.frames.pop() else {
                return Err(Disabled);
            };
            let owner = self.frames.len();
            match (event, top.phase) {
                (QppEvent::EntryToArmed, Phase::Entry { trail_len }) => {
                    self.frames.push(Frame {
                        phase: Phase::Armed { trail_len },
                        ..top
                    });
                }
                (
                    QppEvent::ArmedFinishAtMax | QppEvent::ArmedBoundaryReject,
                    Phase::Armed { trail_len },
                ) => {
                    self.finish_top(top.parent, trail_len);
                }
                (QppEvent::ArmedStartBody(iters), Phase::Armed { trail_len }) => {
                    self.frames.push(Frame {
                        phase: Phase::Body {
                            trail_len,
                            remaining_iters: iters,
                        },
                        ..top
                    });
                }
                (
                    QppEvent::BodySkipIter,
                    Phase::Body {
                        trail_len,
                        remaining_iters,
                    },
                ) => {
                    self.frames.push(Frame {
                        phase: Phase::Body {
                            trail_len,
                            remaining_iters: remaining_iters - 1,
                        },
                        ..top
                    });
                }
                (
                    QppEvent::BodyDescend,
                    Phase::Body {
                        trail_len,
                        remaining_iters,
                    },
                ) => {
                    let extended = trail_len + 1;
                    self.frames.push(Frame {
                        phase: Phase::WaitingChild {
                            remaining_iters: remaining_iters - 1,
                        },
                        ..top
                    });
                    self.frames.push(Frame {
                        count: top.count + 1,
                        marks: extended,
                        parent: Some(owner),
                        phase: Phase::Entry {
                            trail_len: extended,
                        },
                    });
                }
                (QppEvent::BodyFinish, Phase::Body { trail_len, .. }) => {
                    self.finish_top(top.parent, trail_len);
                }
                (_, phase) => {
                    self.frames.push(Frame { phase, ..top });
                    return Err(Disabled);
                }
            }
            Ok(())
        }

        fn invariant(&self) -> Result<(), &'static str> {
            check_stack_shape(
                &self.frames,
                self.max_reps,
                |f| f.count,
                |f| matches!(f.phase, Phase::WaitingChild { .. }),
                |top| match top.phase {
                    Phase::Entry { trail_len }
                    | Phase::Armed { trail_len }
                    | Phase::Body { trail_len, .. }
                        if trail_len == top.marks =>
                    {
                        Ok(())
                    }
                    _ => Err("TrailTruncationMismatch"),
                },
            )
        }
    }

    impl Explore for QppStackModel {
        fn events(&self, out: &mut Vec<Self::Event>) {
            let Some(top) = self.frames.last() else {
                return;
            };
            match top.phase {
                Phase::Entry { .. } => out.push(QppEvent::EntryToArmed),
                Phase::Armed { .. } => {
                    if top.count >= self.max_reps {
                        out.push(QppEvent::ArmedFinishAtMax);
                    } else {
                        out.push(QppEvent::ArmedBoundaryReject);
                        out.push(QppEvent::ArmedStartBody(0));
                        out.push(QppEvent::ArmedStartBody(2));
                    }
                }
                Phase::Body {
                    remaining_iters, ..
                } => {
                    if remaining_iters == 0 {
                        out.push(QppEvent::BodyFinish);
                    } else {
                        out.push(QppEvent::BodySkipIter);
                        out.push(QppEvent::BodyDescend);
                    }
                }
                Phase::WaitingChild { .. } => {}
            }
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if self.frames.is_empty() {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for QppStackModel {
        type Class = QppEvent;

        fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
            Some(*event)
        }

        fn strong(_class: &Self::Class) -> bool {
            false
        }
    }
}

#[test]
fn kla_rel_phase_safety_reachability_and_liveness() {
    use rel_kla_model::{Phase, RelStackModel};

    let props = [
        Property::eventually("EventuallyCompletes", |m: &RelStackModel| {
            m.frames.is_empty()
        }),
        Property::settles("CompletedSettles", |m: &RelStackModel| m.frames.is_empty()),
    ];

    let init = RelStackModel::new(2);
    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);
    kla::checker(init.clone()).exact().live(&props).unwrap();

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| {
            m.frames
                .iter()
                .any(|f| matches!(f.phase, Phase::WaitingChild { .. }))
                && m.frames.len() == 3
        })
        .unwrap()
        .is_some());
    assert!(kla::checker(init)
        .exact()
        .find(|m, _| m.frames.is_empty())
        .unwrap()
        .is_some());
}

#[test]
fn kla_qpp_phase_safety_reachability_and_liveness() {
    use qpp_kla_model::{Phase, QppStackModel};

    let props = [
        Property::eventually("EventuallyCompletes", |m: &QppStackModel| {
            m.frames.is_empty()
        }),
        Property::settles("CompletedSettles", |m: &QppStackModel| m.frames.is_empty()),
    ];

    let init = QppStackModel::new(2);
    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);
    kla::checker(init.clone()).exact().live(&props).unwrap();

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| {
            m.frames
                .iter()
                .any(|f| matches!(f.phase, Phase::WaitingChild { .. }))
                && m.frames.len() == 3
        })
        .unwrap()
        .is_some());
    assert!(kla::checker(init)
        .exact()
        .find(|m, _| m.frames.is_empty())
        .unwrap()
        .is_some());
}
