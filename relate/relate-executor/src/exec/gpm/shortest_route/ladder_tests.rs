use super::{ClosedPolicy, LadderGate, PositiveGate};
use kla::{Disabled, Explore, Fair, Machine, Property};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LadderModel {
    pair: (i64, i64),
    policy: ClosedPolicy,
    cursor: u32,
    max: u32,
    gate: PositiveGate,
    endpoint_checks: u8,
    closed_checks: u8,
    yielded: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LadderEvent {
    Step {
        halted: bool,
        endpoints_ok: bool,
        closed_floor: Option<u32>,
    },
}

impl LadderModel {
    fn new(self_pair: bool, skip_to_closed: bool, min: u32, max: u32) -> Self {
        let pair = if self_pair { (1, 1) } else { (1, 2) };
        let gate = if skip_to_closed {
            LadderGate::skipping_to_closed(pair, min, max)
        } else {
            LadderGate::new(pair, min, max)
        };
        Self {
            pair,
            policy: gate.policy,
            cursor: gate.cursor,
            max: gate.max,
            gate: gate.gate,
            endpoint_checks: 0,
            closed_checks: 0,
            yielded: Vec::new(),
        }
    }

    fn to_gate(&self) -> LadderGate {
        LadderGate {
            pair: self.pair,
            cursor: self.cursor,
            max: self.max,
            policy: self.policy,
            gate: self.gate,
        }
    }

    fn is_exhausted(&self) -> bool {
        matches!(self.gate, PositiveGate::Exhausted)
    }
}

impl Machine for LadderModel {
    type Event = LadderEvent;
    type Output = Option<u32>;

    fn step(
        &mut self,
        event: Self::Event,
        out: &mut Vec<Self::Output>,
    ) -> std::result::Result<(), Disabled> {
        if self.is_exhausted() {
            return Err(Disabled);
        }
        let LadderEvent::Step {
            halted,
            endpoints_ok,
            closed_floor,
        } = event;
        let mut real = self.to_gate();
        let emitted = real
            .step_with(
                halted,
                || {
                    self.endpoint_checks += 1;
                    Ok(endpoints_ok)
                },
                || {
                    self.closed_checks += 1;
                    Ok(closed_floor)
                },
            )
            .expect("infallible model probes");
        self.cursor = real.cursor;
        self.gate = real.gate;
        if let Some(len) = emitted {
            self.yielded.push(len);
        }
        out.push(emitted);
        Ok(())
    }

    fn invariant(&self) -> std::result::Result<(), &'static str> {
        if self.endpoint_checks > 1 || self.closed_checks > 1 {
            return Err("CheckRanMoreThanOnce");
        }
        if !self.yielded.windows(2).all(|w| w[0] < w[1]) {
            return Err("LengthsNotStrictlyAscending");
        }
        if self.yielded.iter().any(|&l| l > self.max) {
            return Err("YieldedPastMax");
        }
        if let PositiveGate::Admitted { closed: Some(f) } = self.gate {
            if self.yielded.iter().any(|&l| l > 0 && l < f) {
                return Err("YieldedPositiveBelowClosedFloor");
            }
        }
        Ok(())
    }
}

impl Explore for LadderModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if self.is_exhausted() {
            return;
        }
        if self.cursor > self.max {
            out.push(LadderEvent::Step {
                halted: false,
                endpoints_ok: true,
                closed_floor: None,
            });
            return;
        }
        out.push(LadderEvent::Step {
            halted: true,
            endpoints_ok: false,
            closed_floor: None,
        });
        if self.cursor == 0 || matches!(self.gate, PositiveGate::Admitted { .. }) {
            out.push(LadderEvent::Step {
                halted: false,
                endpoints_ok: true,
                closed_floor: None,
            });
            return;
        }
        out.push(LadderEvent::Step {
            halted: false,
            endpoints_ok: false,
            closed_floor: None,
        });
        if self.pair.0 != self.pair.1 || self.policy == ClosedPolicy::Direct {
            out.push(LadderEvent::Step {
                halted: false,
                endpoints_ok: true,
                closed_floor: None,
            });
        } else {
            for floor in [None, Some(2), Some(self.max + 1)] {
                out.push(LadderEvent::Step {
                    halted: false,
                    endpoints_ok: true,
                    closed_floor: floor,
                });
            }
        }
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> std::result::Result<(), &'static str> {
        if self.is_exhausted() && !next.is_exhausted() {
            return Err("LeftExhausted");
        }
        Ok(())
    }

    fn quiet(&self) -> std::result::Result<(), &'static str> {
        if self.is_exhausted() {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for LadderModel {
    type Class = LadderEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_positive_gate_safety_reachability_and_liveness() {
    let props = [
        Property::eventually("EventuallyExhausted", |m: &LadderModel| m.is_exhausted()),
        Property::settles("ExhaustedSettles", |m: &LadderModel| m.is_exhausted()),
    ];

    for (self_pair, skip) in [(false, false), (true, false), (true, true)] {
        let init = LadderModel::new(self_pair, skip, 0, 3);
        let stats = kla::checker(init.clone()).exact().check().unwrap();
        assert!(stats.distinct > 5);
        kla::checker(init.clone()).exact().live(&props).unwrap();
        assert!(kla::checker(init.clone())
            .exact()
            .find(|m, _| matches!(m.gate, PositiveGate::Admitted { .. }))
            .unwrap()
            .is_some());
        assert!(kla::checker(init)
            .exact()
            .find(|m, _| m.is_exhausted())
            .unwrap()
            .is_some());
    }
}
