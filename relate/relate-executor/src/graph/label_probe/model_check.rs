use kla::{Disabled, Explore, Fair, Machine, Property};
use relate_core::NodeId;

use super::{LabelMemo, FIRST_COPY};

#[test]
fn kla_label_memo_safety_reachability_and_liveness() {
    const TOTAL_IDS: usize = 4;
    const VISIBLE_MASK: u8 = 0b1010;
    const TRUE_VISIBLE: i64 = 2;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    enum MemoPhase {
        Probing {
            checked: u8,
            pending: Vec<u8>,
            visible: i64,
            next_copy: usize,
        },
        FinalDrain {
            checked: u8,
            pending: Vec<u8>,
            visible: i64,
        },
        Complete {
            visible: i64,
        },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Event {
        ProbeK0,
        ProbeK1,
        ProbeK2,
        ProbeK3,
    }

    impl Event {
        const ALL: [Self; 4] = [Self::ProbeK0, Self::ProbeK1, Self::ProbeK2, Self::ProbeK3];
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct MemoModel {
        phase: MemoPhase,
        copy_calls: u8,
        probed_complete: bool,
        saw_final_drain: bool,
    }

    impl MemoModel {
        fn to_memo(&self) -> LabelMemo {
            match &self.phase {
                MemoPhase::Probing {
                    checked,
                    pending,
                    visible,
                    next_copy,
                } => LabelMemo::Probing {
                    checked: (0..TOTAL_IDS)
                        .filter(|i| (checked & (1 << i)) != 0)
                        .map(|i| i as NodeId)
                        .collect(),
                    pending: pending.iter().map(|&i| i as NodeId).collect(),
                    visible: *visible,
                    next_copy: *next_copy,
                },
                MemoPhase::FinalDrain {
                    checked,
                    pending,
                    visible,
                } => LabelMemo::FinalDrain {
                    checked: (0..TOTAL_IDS)
                        .filter(|i| (checked & (1 << i)) != 0)
                        .map(|i| i as NodeId)
                        .collect(),
                    pending: pending.iter().map(|&i| i as NodeId).collect(),
                    visible: *visible,
                },
                MemoPhase::Complete { visible } => LabelMemo::Complete { visible: *visible },
            }
        }

        fn from_memo(memo: &LabelMemo) -> MemoPhase {
            match memo {
                LabelMemo::Probing {
                    checked,
                    pending,
                    visible,
                    next_copy,
                } => {
                    let mask = checked.iter().fold(0u8, |acc, &id| acc | (1u8 << id));
                    MemoPhase::Probing {
                        checked: mask,
                        pending: pending.iter().map(|&id| id as u8).collect(),
                        visible: *visible,
                        next_copy: *next_copy,
                    }
                }
                LabelMemo::FinalDrain {
                    checked,
                    pending,
                    visible,
                } => {
                    let mask = checked.iter().fold(0u8, |acc, &id| acc | (1u8 << id));
                    MemoPhase::FinalDrain {
                        checked: mask,
                        pending: pending.iter().map(|&id| id as u8).collect(),
                        visible: *visible,
                    }
                }
                LabelMemo::Complete { visible } => MemoPhase::Complete { visible: *visible },
            }
        }
    }

    impl Machine for MemoModel {
        type Event = Event;
        type Output = Option<i64>;

        fn step(
            &mut self,
            event: Event,
            out: &mut Vec<Option<i64>>,
        ) -> std::result::Result<(), Disabled> {
            let k = match event {
                Event::ProbeK0 => 0,
                Event::ProbeK1 => 1,
                Event::ProbeK2 => 2,
                Event::ProbeK3 => 3,
            };
            if matches!(self.phase, MemoPhase::Complete { .. }) && self.probed_complete {
                return Err(Disabled);
            }
            let mut memo = self.to_memo();
            let was_complete = matches!(self.phase, MemoPhase::Complete { .. });
            let mut copies = 0u8;
            let mut checked_now = 0u8;
            let answer = memo.probe_below(
                k,
                |cap| {
                    copies += 1;
                    let take = if cap <= FIRST_COPY { 2 } else { TOTAL_IDS };
                    let whole = take >= TOTAL_IDS;
                    ((0..take as NodeId).collect(), whole)
                },
                |id| {
                    let bit = 1u8 << (id as u8);
                    assert_eq!(checked_now & bit, 0, "id checked twice in one call");
                    checked_now |= bit;
                    (VISIBLE_MASK & bit) != 0
                },
            );
            let next_phase = Self::from_memo(&memo);
            if was_complete {
                assert_eq!(copies, 0);
                assert_eq!(checked_now, 0);
                self.probed_complete = true;
            } else if next_phase == self.phase && copies == 0 && checked_now == 0 {
                return Err(Disabled);
            }
            self.copy_calls = self.copy_calls.saturating_add(copies);
            if matches!(next_phase, MemoPhase::FinalDrain { .. }) {
                self.saw_final_drain = true;
            }
            self.phase = next_phase;
            out.push(answer);
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            match &self.phase {
                MemoPhase::Probing {
                    checked,
                    visible,
                    next_copy,
                    ..
                } => {
                    if *visible < 0 || *visible > i64::from(checked.count_ones()) {
                        return Err("ProbingVisibleExceedsChecked");
                    }
                    if *visible > TRUE_VISIBLE {
                        return Err("ProbingVisibleExceedsTruth");
                    }
                    if *next_copy < FIRST_COPY {
                        return Err("NextCopyBelowFirstCopy");
                    }
                }
                MemoPhase::FinalDrain {
                    checked, visible, ..
                } => {
                    if *visible < 0 || *visible > i64::from(checked.count_ones()) {
                        return Err("FinalDrainVisibleExceedsChecked");
                    }
                    if *visible > TRUE_VISIBLE {
                        return Err("FinalDrainVisibleExceedsTruth");
                    }
                }
                MemoPhase::Complete { visible } => {
                    if *visible != TRUE_VISIBLE {
                        return Err("CompleteVisibleNotExact");
                    }
                }
            }
            Ok(())
        }
    }

    impl Explore for MemoModel {
        fn events(&self, out: &mut Vec<Event>) {
            out.extend(Event::ALL);
        }

        fn transition(
            &self,
            event: &Event,
            next: &Self,
            out: &[Option<i64>],
        ) -> std::result::Result<(), &'static str> {
            let k = match event {
                Event::ProbeK0 => 0,
                Event::ProbeK1 => 1,
                Event::ProbeK2 => 2,
                Event::ProbeK3 => 3,
            };
            let &[ans] = out else {
                return Err("StepOutputShape");
            };
            if matches!(self.phase, MemoPhase::Complete { .. }) && next.phase != self.phase {
                return Err("CompleteMutated");
            }
            if let Some(exact) = ans {
                if exact != TRUE_VISIBLE || exact >= k {
                    return Err("SomeAnswerNotExactOrNotBelowK");
                }
                if !matches!(next.phase, MemoPhase::Complete { .. }) {
                    return Err("SomeAnswerBeforeComplete");
                }
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if matches!(self.phase, MemoPhase::Complete { .. }) && self.probed_complete {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for MemoModel {
        type Class = Event;

        fn fairness(&self, event: &Event) -> Option<Event> {
            Some(*event)
        }

        fn strong(_class: &Event) -> bool {
            false
        }
    }

    let init = MemoModel {
        phase: MemoPhase::Probing {
            checked: 0,
            pending: Vec::new(),
            visible: 0,
            next_copy: FIRST_COPY,
        },
        copy_calls: 0,
        probed_complete: false,
        saw_final_drain: false,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct >= 6);

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| {
            m.saw_final_drain
                && matches!(
                    m.phase,
                    MemoPhase::Complete {
                        visible: TRUE_VISIBLE
                    }
                )
        })
        .unwrap()
        .is_some());

    let properties = [
        Property::eventually("EventuallyCompletes", |m: &MemoModel| {
            matches!(
                m.phase,
                MemoPhase::Complete {
                    visible: TRUE_VISIBLE
                }
            )
        }),
        Property::settles("CompleteSettles", |m: &MemoModel| {
            matches!(m.phase, MemoPhase::Complete { .. })
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
