use kla::{Disabled, Explore, Fair, Machine, Property};
use relate_names::{LabelId, RelTypeId};
use relate_planner::TwoHopShape;

use super::two_hop_stats::{TwoHopTable, MAX_TWO_HOP_NODE_LABELS, MAX_TWO_HOP_NODE_TYPES};

fn rt(n: u32) -> RelTypeId {
    RelTypeId::from_raw(n)
}

#[test]
fn unbuilt_ignores_record_node_and_answers_none() {
    let mut table = TwoHopTable::default();
    assert!(!table.is_built());
    assert!(!table.is_truncated());
    assert!(table
        .record_node(&[], &[(rt(1), 2)], &[(rt(2), 3)])
        .is_break());
    assert!(!table.is_built());
    assert_eq!(table.len(), 0);
    assert_eq!(table.get(TwoHopShape::InOut, None, rt(1), rt(2)), None);
}

#[test]
fn kla_two_hop_table_safety_reachability_and_liveness() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum TruncateCause {
        Labels,
        Types,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum State {
        Unbuilt,
        Built { count: u8 },
        Truncated(TruncateCause),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Event {
        StartBuild,
        RecordSmall,
        ExceedLabels,
        ExceedTypes,
    }

    const ALL_EVENTS: [Event; 4] = [
        Event::StartBuild,
        Event::RecordSmall,
        Event::ExceedLabels,
        Event::ExceedTypes,
    ];

    const MAX_SMALL: u8 = 2;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct TwoHopModel {
        state: State,
    }

    impl TwoHopModel {
        fn materialize(&self) -> TwoHopTable {
            match self.state {
                State::Unbuilt => TwoHopTable::Unbuilt,
                State::Truncated(_) => TwoHopTable::Truncated,
                State::Built { count } => {
                    let mut table = TwoHopTable::new_built();
                    for i in 0..count {
                        let t = rt(u32::from(i) + 1);
                        assert!(table.record_node(&[], &[(t, 1)], &[(t, 1)]).is_continue());
                    }
                    table
                }
            }
        }
    }

    impl Machine for TwoHopModel {
        type Event = Event;
        type Output = ();

        fn step(&mut self, event: Event, _out: &mut Vec<()>) -> std::result::Result<(), Disabled> {
            let mut table = self.materialize();
            match event {
                Event::StartBuild => {
                    if self.state != State::Unbuilt {
                        return Err(Disabled);
                    }
                    table = TwoHopTable::new_built();
                    self.state = State::Built { count: 0 };
                }
                Event::RecordSmall => {
                    let State::Built { count } = self.state else {
                        return Err(Disabled);
                    };
                    if count >= MAX_SMALL {
                        return Err(Disabled);
                    }
                    let t = rt(u32::from(count) + 1);
                    assert!(table.record_node(&[], &[(t, 1)], &[(t, 1)]).is_continue());
                    assert!(matches!(table, TwoHopTable::Built(_)));
                    self.state = State::Built { count: count + 1 };
                }
                Event::ExceedLabels => {
                    let State::Built { .. } = self.state else {
                        return Err(Disabled);
                    };
                    let labels: Vec<LabelId> = (1..=(MAX_TWO_HOP_NODE_LABELS as u32 + 1))
                        .map(LabelId::from_raw)
                        .collect();
                    assert!(table
                        .record_node(&labels, &[(rt(1), 1)], &[(rt(2), 1)])
                        .is_break());
                    assert!(table.is_truncated());
                    self.state = State::Truncated(TruncateCause::Labels);
                }
                Event::ExceedTypes => {
                    let State::Built { .. } = self.state else {
                        return Err(Disabled);
                    };
                    let types: Vec<(RelTypeId, u64)> = (1..=(MAX_TWO_HOP_NODE_TYPES as u32 + 1))
                        .map(|t| (rt(t), 1))
                        .collect();
                    assert!(table.record_node(&[], &[], &types).is_break());
                    assert!(table.is_truncated());
                    self.state = State::Truncated(TruncateCause::Types);
                }
            }
            match self.state {
                State::Unbuilt => assert!(!table.is_built()),
                State::Built { .. } => {
                    assert!(table.is_built() && !table.is_truncated());
                }
                State::Truncated(_) => {
                    assert!(table.is_built() && table.is_truncated() && table.len() == 0);
                }
            }
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            let table = self.materialize();
            match self.state {
                State::Unbuilt => {
                    if table.is_built()
                        || table.is_truncated()
                        || table.get(TwoHopShape::InOut, None, rt(1), rt(1)).is_some()
                    {
                        return Err("UnbuiltAnsweredSome");
                    }
                }
                State::Built { count } => {
                    if !table.is_built() || table.is_truncated() {
                        return Err("BuiltFlagsMismatch");
                    }
                    if table.get(TwoHopShape::InOut, None, rt(999), rt(999)) != Some(0) {
                        return Err("BuiltAbsentNotZero");
                    }
                    if count > 0 && table.get(TwoHopShape::InOut, None, rt(1), rt(1)) != Some(1) {
                        return Err("BuiltPresentCountMismatch");
                    }
                }
                State::Truncated(_) => {
                    if !table.is_built()
                        || !table.is_truncated()
                        || table.len() != 0
                        || table.get(TwoHopShape::InOut, None, rt(1), rt(1)).is_some()
                    {
                        return Err("TruncatedRetainedEntries");
                    }
                }
            }
            Ok(())
        }
    }

    impl Explore for TwoHopModel {
        fn events(&self, out: &mut Vec<Event>) {
            out.extend(ALL_EVENTS);
        }

        fn transition(
            &self,
            _event: &Event,
            next: &Self,
            _out: &[()],
        ) -> std::result::Result<(), &'static str> {
            if matches!(self.state, State::Truncated(_))
                && !matches!(next.state, State::Truncated(_))
            {
                return Err("TruncatedNotAbsorbing");
            }
            if self.state != State::Unbuilt && next.state == State::Unbuilt {
                return Err("RevertedToUnbuilt");
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if matches!(self.state, State::Truncated(_)) {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for TwoHopModel {
        type Class = Event;

        fn fairness(&self, event: &Event) -> Option<Event> {
            Some(*event)
        }

        fn strong(_class: &Event) -> bool {
            false
        }
    }

    let init = TwoHopModel {
        state: State::Unbuilt,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct >= 6);

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.state == State::Built { count: MAX_SMALL })
        .unwrap()
        .is_some());
    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.state == State::Truncated(TruncateCause::Labels))
        .unwrap()
        .is_some());
    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.state == State::Truncated(TruncateCause::Types))
        .unwrap()
        .is_some());

    let properties = [
        Property::eventually("EventuallyLeavesUnbuilt", |m: &TwoHopModel| {
            m.state != State::Unbuilt
        }),
        Property::settles("TruncatedSettles", |m: &TwoHopModel| {
            matches!(m.state, State::Truncated(_))
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
