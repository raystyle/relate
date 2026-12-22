use kla::{Disabled, Explore, Fair, Machine, Property};
use relate_core::NodeId;

use super::{AllNodesPhase, IdWalkMode, NodeIdWalk, OverflowState};
use crate::graph::{Extremum, Graph, NodeScanRange};
use crate::overlay::ExecGraph;

fn overflow_pos_in_bounds(overflow: &OverflowState) -> bool {
    match overflow {
        OverflowState::Unloaded => true,
        OverflowState::Draining { ids, pos } => *pos < ids.len(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WalkDir {
    Asc,
    Desc,
}

impl WalkDir {
    fn from_extremum(direction: Extremum) -> Self {
        match direction {
            Extremum::Min => Self::Asc,
            Extremum::Max => Self::Desc,
        }
    }

    fn into_extremum(self) -> Extremum {
        match self {
            Self::Asc => Extremum::Min,
            Self::Desc => Extremum::Max,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WalkEvent {
    SkipDense(usize),
    NextChunk,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AllNodesModel {
    phase: AllNodesPhase,
    dir: WalkDir,
    dense_live: Vec<bool>,
    overflow_ids: Vec<NodeId>,
    emitted: Vec<NodeId>,
    started: bool,
    eof_seen: bool,
}

impl AllNodesModel {
    fn new(
        dense_live: Vec<bool>,
        overflow_ids: Vec<NodeId>,
        include_overflow: bool,
        direction: Extremum,
    ) -> Self {
        let range = NodeScanRange {
            start: 0,
            end: dense_live.len(),
            include_overflow,
        };
        Self {
            phase: AllNodesPhase::from_range(range, direction),
            dir: WalkDir::from_extremum(direction),
            dense_live,
            overflow_ids,
            emitted: Vec::new(),
            started: false,
            eof_seen: false,
        }
    }

    fn phase_rank(&self) -> u8 {
        match (self.dir, &self.phase) {
            (WalkDir::Desc, AllNodesPhase::OverflowBeforeDense { .. })
            | (WalkDir::Asc, AllNodesPhase::Dense { .. }) => 0,
            (WalkDir::Desc, AllNodesPhase::Dense { .. })
            | (WalkDir::Asc, AllNodesPhase::OverflowAfterDense(_)) => 1,
            (_, AllNodesPhase::Done) => 2,
            (WalkDir::Asc, AllNodesPhase::OverflowBeforeDense { .. })
            | (WalkDir::Desc, AllNodesPhase::OverflowAfterDense(_)) => 99,
        }
    }
}

impl Machine for AllNodesModel {
    type Event = WalkEvent;
    type Output = Option<Vec<NodeId>>;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match event {
            WalkEvent::SkipDense(n) => {
                if self.started || self.eof_seen || matches!(self.phase, AllNodesPhase::Done) {
                    return Err(Disabled);
                }
                self.started = true;
                self.phase
                    .apply_dense_skip(n, matches!(self.dir, WalkDir::Desc));
                out.push(None);
                Ok(())
            }
            WalkEvent::NextChunk => {
                if self.eof_seen {
                    return Err(Disabled);
                }
                self.started = true;
                let dir = self.dir;
                let dense_live = &self.dense_live;
                let overflow_ids = &self.overflow_ids;
                let chunk = self
                    .phase
                    .step_chunk(
                        dir.into_extremum(),
                        2,
                        || {
                            let mut ids = overflow_ids.clone();
                            if dir == WalkDir::Desc {
                                ids.reverse();
                            }
                            ids
                        },
                        |start, end| {
                            let mut chunk: Vec<NodeId> = dense_live
                                .iter()
                                .enumerate()
                                .take(end)
                                .skip(start)
                                .filter_map(|(idx, &live)| live.then_some(idx as NodeId))
                                .collect();
                            if dir == WalkDir::Desc {
                                chunk.reverse();
                            }
                            chunk.truncate(2);
                            Ok(chunk)
                        },
                    )
                    .expect("infallible model scan");
                match &chunk {
                    Some(ids) => self.emitted.extend_from_slice(ids),
                    None => self.eof_seen = true,
                }
                out.push(chunk);
                Ok(())
            }
        }
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match &self.phase {
            AllNodesPhase::OverflowBeforeDense { overflow, .. } => {
                if self.dir != WalkDir::Desc {
                    return Err("OverflowBeforeDenseInAscending");
                }
                if !overflow_pos_in_bounds(overflow) {
                    return Err("OverflowPosOutOfBounds");
                }
            }
            AllNodesPhase::Dense {
                start,
                end,
                overflow_after,
            } => {
                if *start >= *end {
                    return Err("EmptyDenseRange");
                }
                if *overflow_after && self.dir == WalkDir::Desc {
                    return Err("OverflowAfterDenseInDescending");
                }
            }
            AllNodesPhase::OverflowAfterDense(overflow) => {
                if self.dir == WalkDir::Desc {
                    return Err("OverflowAfterDenseInDescending");
                }
                if !overflow_pos_in_bounds(overflow) {
                    return Err("OverflowPosOutOfBounds");
                }
            }
            AllNodesPhase::Done => {}
        }
        for pair in self.emitted.windows(2) {
            let ordered = match self.dir {
                WalkDir::Desc => pair[0] > pair[1],
                WalkDir::Asc => pair[0] < pair[1],
            };
            if !ordered {
                return Err("EmittedOutOfOrderOrDuplicate");
            }
        }
        Ok(())
    }
}

impl Explore for AllNodesModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if !self.started {
            out.push(WalkEvent::SkipDense(1));
            out.push(WalkEvent::SkipDense(self.dense_live.len()));
        }
        if !self.eof_seen {
            out.push(WalkEvent::NextChunk);
        }
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if next.phase_rank() < self.phase_rank() {
            return Err("PhaseRegressed");
        }
        if matches!(self.phase, AllNodesPhase::Done) && !matches!(next.phase, AllNodesPhase::Done) {
            return Err("LeftDoneState");
        }
        if matches!(out, [Some(chunk)] if chunk.is_empty()) {
            return Err("EmittedEmptyChunk");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if matches!(self.phase, AllNodesPhase::Done) && self.eof_seen {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for AllNodesModel {
    type Class = WalkEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_all_nodes_phase_safety_reachability_and_liveness() {
    let props = [
        Property::eventually("EventuallyDone", |m: &AllNodesModel| {
            matches!(m.phase, AllNodesPhase::Done)
        }),
        Property::settles("DoneSettles", |m: &AllNodesModel| {
            matches!(m.phase, AllNodesPhase::Done)
        }),
        Property::steps_settle("DoneIsAbsorbing", |a: &AllNodesModel, b: &AllNodesModel| {
            !matches!(a.phase, AllNodesPhase::Done) || matches!(b.phase, AllNodesPhase::Done)
        }),
    ];

    let cases = [
        (
            vec![true, false, true, true],
            vec![10, 11, 12],
            true,
            Extremum::Max,
        ),
        (
            vec![true, false, true, true],
            vec![10, 11, 12],
            true,
            Extremum::Min,
        ),
        (vec![false, false], vec![10, 11], true, Extremum::Max),
        (vec![false, false], vec![10, 11], true, Extremum::Min),
        (vec![true, true, true], vec![], true, Extremum::Max),
        (vec![true, true, true], vec![], true, Extremum::Min),
        (vec![true, true], vec![10], false, Extremum::Max),
        (vec![true, true], vec![10], false, Extremum::Min),
        (vec![], vec![], false, Extremum::Min),
        (vec![], vec![], false, Extremum::Max),
    ];

    for (dense, overflow, include_overflow, dir) in cases {
        let init = AllNodesModel::new(dense, overflow, include_overflow, dir);
        let stats = kla::checker(init.clone()).exact().check().unwrap();
        assert!(stats.distinct >= 2);
        kla::checker(init).exact().live(&props).unwrap();
    }

    let desc_both = AllNodesModel::new(
        vec![true, true, true],
        vec![10, 11, 12],
        true,
        Extremum::Max,
    );
    assert!(
        kla::checker(desc_both.clone())
            .exact()
            .find(|m, _| matches!(m.phase, AllNodesPhase::Dense { .. })
                && m.emitted == vec![12, 11, 10])
            .unwrap()
            .is_some(),
        "DESC must transition from OverflowBeforeDense to Dense"
    );
    assert!(
        kla::checker(desc_both)
            .exact()
            .find(|m, _| matches!(m.phase, AllNodesPhase::Done)
                && m.emitted == vec![12, 11, 10, 2, 1, 0])
            .unwrap()
            .is_some(),
        "DESC must emit all overflow then dense ids in descending order"
    );

    let asc_both = AllNodesModel::new(
        vec![true, true, true],
        vec![10, 11, 12],
        true,
        Extremum::Min,
    );
    assert!(
        kla::checker(asc_both.clone())
            .exact()
            .find(
                |m, _| matches!(m.phase, AllNodesPhase::OverflowAfterDense(_))
                    && m.emitted == vec![0, 1, 2]
            )
            .unwrap()
            .is_some(),
        "ASC must transition from Dense to OverflowAfterDense"
    );
    assert!(
        kla::checker(asc_both)
            .exact()
            .find(|m, _| matches!(m.phase, AllNodesPhase::Done)
                && m.emitted == vec![0, 1, 2, 10, 11, 12])
            .unwrap()
            .is_some(),
        "ASC must emit all dense then overflow ids in ascending order"
    );
}

#[test]
fn label_walk_transitions_to_empty_on_exhaustion() {
    let graph = Graph::default();
    graph
        .create_node(vec!["Person".into()], Default::default())
        .unwrap();
    graph
        .create_node(vec!["Person".into()], Default::default())
        .unwrap();
    let view = ExecGraph::read(&graph);
    let lid = view.base().interned_label_id("Person");
    let mut walk = NodeIdWalk::for_label(lid, None, Extremum::Min);
    assert!(matches!(walk.mode, IdWalkMode::Label { .. }));
    let chunk = walk.next_chunk(&view).unwrap().expect("first chunk");
    assert_eq!(chunk.len(), 2);
    assert!(walk.next_chunk(&view).unwrap().is_none());
    assert!(matches!(walk.mode, IdWalkMode::Empty));
    assert!(walk.next_chunk(&view).unwrap().is_none());
}
