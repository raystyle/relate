use kla::{Disabled, Explore, Fair, Machine, Property};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Active {
    entries: u8,
    frozen: bool,
    reviewed: bool,
    probes: u8,
    hits: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
    Warming { seen: u8 },
    Active(Active),
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MeterOutcome {
    Admit,
    Refuse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MemoEvent {
    WarmInput,
    ProbeHit,
    ProbeMiss(MeterOutcome),
    ProbeMissErr,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MemoModel {
    warm_up: u8,
    window: u8,
    min_hit_percent: u8,
    max_entries: u8,
    phase: Phase,
    live_bytes: u8,
}

impl MemoModel {
    fn new(warm_up: u8, window: u8, min_hit_percent: u8, max_entries: u8) -> Self {
        let phase = if max_entries == 0 {
            Phase::Disabled
        } else {
            Phase::Warming { seen: 0 }
        };
        Self {
            warm_up,
            window,
            min_hit_percent,
            max_entries,
            phase,
            live_bytes: 0,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            Phase::Disabled | Phase::Active(Active { reviewed: true, .. })
        )
    }

    fn exploration_bound(&self) -> bool {
        matches!(self.phase, Phase::Active(a) if a.probes >= self.window)
    }

    fn is_quiescent(&self) -> bool {
        self.is_terminal() || self.exploration_bound()
    }

    fn apply_probe_miss(&mut self, mut active: Active, outcome: MeterOutcome) {
        active.probes += 1;
        if !active.frozen && active.entries < self.max_entries {
            active.entries += 1;
            self.live_bytes += 1;
            if outcome == MeterOutcome::Refuse {
                active.frozen = true;
            }
        }
        if !active.reviewed && active.probes >= self.window {
            active.reviewed = true;
            if u16::from(active.hits) * 100
                < u16::from(active.probes) * u16::from(self.min_hit_percent)
            {
                self.live_bytes = 0;
                self.phase = Phase::Disabled;
                return;
            }
        }
        self.phase = Phase::Active(active);
    }
}

impl Machine for MemoModel {
    type Event = MemoEvent;
    type Output = ();

    fn step(&mut self, event: Self::Event, _out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        match (self.phase, event) {
            (Phase::Warming { seen }, MemoEvent::WarmInput) if seen < self.warm_up => {
                self.phase = Phase::Warming { seen: seen + 1 };
            }
            (Phase::Warming { seen }, MemoEvent::ProbeMiss(outcome)) if seen == self.warm_up => {
                self.apply_probe_miss(Active::default(), outcome);
            }
            (Phase::Warming { seen }, MemoEvent::ProbeMissErr) if seen == self.warm_up => {
                self.phase = Phase::Active(Active {
                    probes: 1,
                    ..Active::default()
                });
            }
            (Phase::Active(mut active), MemoEvent::ProbeHit) => {
                active.probes += 1;
                active.hits += 1;
                self.phase = Phase::Active(active);
            }
            (Phase::Active(mut active), MemoEvent::ProbeMissErr) => {
                active.probes += 1;
                self.phase = Phase::Active(active);
            }
            (Phase::Active(active), MemoEvent::ProbeMiss(outcome)) => {
                self.apply_probe_miss(active, outcome);
            }
            _ => return Err(Disabled),
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match self.phase {
            Phase::Warming { seen } => {
                if self.live_bytes != 0 || seen > self.warm_up {
                    return Err("WarmingHasBytesOrOverflow");
                }
            }
            Phase::Active(active) => {
                if self.live_bytes != active.entries
                    || active.entries > self.max_entries
                    || active.hits > active.probes
                {
                    return Err("ActiveBytesOrStatsMismatch");
                }
            }
            Phase::Disabled => {
                if self.live_bytes != 0 {
                    return Err("DisabledRetainedBytes");
                }
            }
        }
        Ok(())
    }
}

impl Explore for MemoModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        if self.is_quiescent() {
            return;
        }
        match self.phase {
            Phase::Disabled => {}
            Phase::Warming { seen } if seen < self.warm_up => out.push(MemoEvent::WarmInput),
            Phase::Warming { .. } => {
                out.push(MemoEvent::ProbeMiss(MeterOutcome::Admit));
                out.push(MemoEvent::ProbeMiss(MeterOutcome::Refuse));
                out.push(MemoEvent::ProbeMissErr);
            }
            Phase::Active(active) => {
                out.push(MemoEvent::ProbeMiss(MeterOutcome::Admit));
                out.push(MemoEvent::ProbeMiss(MeterOutcome::Refuse));
                out.push(MemoEvent::ProbeMissErr);
                if active.entries > 0 {
                    out.push(MemoEvent::ProbeHit);
                }
            }
        }
    }

    fn transition(
        &self,
        _event: &Self::Event,
        next: &Self,
        _out: &[Self::Output],
    ) -> Result<(), &'static str> {
        if matches!(self.phase, Phase::Disabled) && !matches!(next.phase, Phase::Disabled) {
            return Err("DisabledReopened");
        }
        Ok(())
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.is_quiescent() {
            Ok(())
        } else {
            Err("UnexpectedDeadlock")
        }
    }
}

impl Fair for MemoModel {
    type Class = MemoEvent;

    fn fairness(&self, event: &Self::Event) -> Option<Self::Class> {
        Some(*event)
    }

    fn strong(_class: &Self::Class) -> bool {
        false
    }
}

#[test]
fn kla_memo_phase_safety_reachability_and_liveness() {
    let props = [
        Property::eventually("EventuallyQuiescent", MemoModel::is_quiescent),
        Property::settles("TerminalSettles", MemoModel::is_quiescent),
        Property::steps_settle("DisabledIsAbsorbing", |a: &MemoModel, b: &MemoModel| {
            !matches!(a.phase, Phase::Disabled) || matches!(b.phase, Phase::Disabled)
        }),
    ];

    let zero_cap = MemoModel::new(2, 3, 50, 0);
    let stats = kla::checker(zero_cap.clone()).exact().check().unwrap();
    assert_eq!(stats.distinct, 1);
    kla::checker(zero_cap).exact().live(&props).unwrap();

    let init = MemoModel::new(1, 4, 50, 2);
    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 10);
    kla::checker(init.clone()).exact().live(&props).unwrap();

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| matches!(m.phase, Phase::Disabled) && m.live_bytes == 0)
        .unwrap()
        .is_some());
    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| matches!(
            m.phase,
            Phase::Active(Active {
                reviewed: true,
                frozen: true,
                ..
            })
        ))
        .unwrap()
        .is_some());
    assert!(kla::checker(init)
        .exact()
        .find(|m, _| matches!(m.phase, Phase::Active(Active { reviewed: true, .. })))
        .unwrap()
        .is_some());
}
