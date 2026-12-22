use kla::{Disabled, Explore, Fair, Machine, Property};

use super::*;
use crate::parser::hop_args::HopParamState;

#[test]
fn kla_hop_param_lifecycle_safety_reachability_and_liveness() {
    const MAX_RESOLVES: u8 = 3;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum HopPhase {
        Idle,
        Parameterized,
        Finished,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ParamSlot {
        A,
        B,
        Unbound,
        Negative,
        Overflow,
    }

    impl ParamSlot {
        const ALL: [Self; 5] = [
            Self::A,
            Self::B,
            Self::Unbound,
            Self::Negative,
            Self::Overflow,
        ];

        fn fixture(self) -> (&'static str, HopArg) {
            match self {
                Self::A => ("a", HopArg::Int(1)),
                Self::B => ("b", HopArg::Int(4)),
                Self::Unbound => ("missing", HopArg::Unbound),
                Self::Negative => ("neg", HopArg::Int(-2)),
                Self::Overflow => ("big", HopArg::Int(i64::MAX)),
            }
        }

        fn name(self) -> &'static str {
            self.fixture().0
        }

        fn lookup(name: &str) -> HopArg {
            Self::ALL
                .into_iter()
                .map(Self::fixture)
                .find_map(|(k, arg)| (k == name).then_some(arg))
                .expect("every fixture slot name is registered in ParamSlot::ALL")
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct HopModel {
        phase: HopPhase,
        recorded: Vec<(&'static str, u32)>,
        resolves: u8,
        rejected_without_args: bool,
        rejected_invalid_arg: bool,
        canonical_count: u8,
    }

    impl HopModel {
        fn state(&self) -> HopParamState<'static> {
            if self.phase == HopPhase::Parameterized {
                HopParamState::bound(&ParamSlot::lookup)
            } else {
                HopParamState::Unbound
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum HopEvent {
        Activate,
        Resolve(ParamSlot),
        Finish,
    }

    impl Machine for HopModel {
        type Event = HopEvent;
        type Output = ();

        fn step(&mut self, event: HopEvent, _out: &mut Vec<()>) -> Result<(), Disabled> {
            if self.phase == HopPhase::Finished {
                return Err(Disabled);
            }
            match event {
                HopEvent::Activate => {
                    if self.phase != HopPhase::Idle {
                        return Err(Disabled);
                    }
                    self.phase = HopPhase::Parameterized;
                    Ok(())
                }
                HopEvent::Resolve(slot) => {
                    if self.resolves >= MAX_RESOLVES {
                        return Err(Disabled);
                    }
                    self.resolves += 1;
                    match self.state().lookup(slot.name()) {
                        None => self.rejected_without_args = true,
                        Some(HopArg::Int(v)) => match u32::try_from(v) {
                            Ok(bound) => self.recorded.push((slot.name(), bound)),
                            Err(_) => self.rejected_invalid_arg = true,
                        },
                        Some(_) => self.rejected_invalid_arg = true,
                    }
                    Ok(())
                }
                HopEvent::Finish => {
                    let mut state = self.state();
                    for &(name, val) in &self.recorded {
                        state.record(name.to_owned(), val);
                    }
                    let canonical = state.into_canonical_bounds();
                    self.canonical_count =
                        u8::try_from(canonical.len()).expect("canonical bounds fit in u8");
                    self.recorded.clear();
                    self.phase = HopPhase::Finished;
                    Ok(())
                }
            }
        }

        fn invariant(&self) -> Result<(), &'static str> {
            if self.phase == HopPhase::Idle && !self.recorded.is_empty() {
                return Err("RecordedBoundsWhileIdle");
            }
            if self.phase == HopPhase::Finished && !self.recorded.is_empty() {
                return Err("RecordedBoundsNotDrained");
            }
            if usize::from(self.canonical_count) > usize::from(self.resolves) {
                return Err("CanonicalExceedsResolves");
            }
            Ok(())
        }
    }

    impl Explore for HopModel {
        fn events(&self, out: &mut Vec<HopEvent>) {
            out.extend([
                HopEvent::Activate,
                HopEvent::Resolve(ParamSlot::B),
                HopEvent::Resolve(ParamSlot::A),
                HopEvent::Resolve(ParamSlot::Unbound),
                HopEvent::Resolve(ParamSlot::Negative),
                HopEvent::Resolve(ParamSlot::Overflow),
                HopEvent::Finish,
            ]);
        }

        fn transition(
            &self,
            event: &HopEvent,
            next: &Self,
            _out: &[()],
        ) -> Result<(), &'static str> {
            if let HopEvent::Resolve(
                ParamSlot::Unbound | ParamSlot::Negative | ParamSlot::Overflow,
            ) = event
            {
                if next.recorded.len() != self.recorded.len() {
                    return Err("InvalidResolveMutatedRecorded");
                }
            }
            if matches!(event, HopEvent::Resolve(_))
                && self.phase == HopPhase::Idle
                && !next.recorded.is_empty()
            {
                return Err("IdleResolveMutatedRecorded");
            }
            Ok(())
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if self.phase == HopPhase::Finished {
                Ok(())
            } else {
                Err("HopModelStuck")
            }
        }
    }

    impl Fair for HopModel {
        type Class = HopEvent;

        fn fairness(&self, event: &HopEvent) -> Option<HopEvent> {
            matches!(event, HopEvent::Finish).then_some(*event)
        }

        fn strong(_class: &HopEvent) -> bool {
            false
        }
    }

    let init = HopModel {
        phase: HopPhase::Idle,
        recorded: Vec::new(),
        resolves: 0,
        rejected_without_args: false,
        rejected_invalid_arg: false,
        canonical_count: 0,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 50);

    let dedup_witness = kla::checker(init.clone())
        .exact()
        .find(|m, _| {
            m.phase == HopPhase::Finished
                && m.resolves == 2
                && m.canonical_count == 1
                && !m.rejected_invalid_arg
                && !m.rejected_without_args
        })
        .unwrap()
        .expect("duplicate param dedup must be reachable");
    assert_eq!(dedup_witness.events.len(), 4);

    let no_args_witness = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.phase == HopPhase::Finished && m.rejected_without_args)
        .unwrap()
        .expect("resolve without hop args rejection must be reachable");
    assert!(!no_args_witness.events.is_empty());

    let properties = [
        Property::eventually("HopFinishes", |m: &HopModel| m.phase == HopPhase::Finished),
        Property::settles("HopOutcomeSettles", |m: &HopModel| {
            m.phase == HopPhase::Finished
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();

    let mut state = HopParamState::bound(&ParamSlot::lookup);
    state.record("b".to_owned(), 4);
    state.record("a".to_owned(), 1);
    state.record("b".to_owned(), 4);
    assert_eq!(
        state.into_canonical_bounds(),
        vec![
            ResolvedHopParam {
                name: "a".to_owned(),
                value: 1,
            },
            ResolvedHopParam {
                name: "b".to_owned(),
                value: 4,
            },
        ]
    );
}
