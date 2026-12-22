use kla::{Disabled, Explore, Fair, Machine, Property};

use super::LabelState;

#[test]
fn label_state_transitions_and_stale_threshold_edge_cases() {
    let mut s = LabelState::Requested;
    assert!(!s.request());
    assert!(!s.unclaim());
    assert!(!s.note_write());
    assert!(!s.finish_build(2));

    assert!(s.claim());
    assert_eq!(s, LabelState::Building { writes: 0 });
    assert!(!s.claim());
    assert!(!s.request());
    assert!(!s.note_write());
    assert!(!s.note_write());
    assert!(!s.note_write());
    assert_eq!(s, LabelState::Building { writes: 3 });

    assert!(s.finish_build(2));
    assert_eq!(
        s,
        LabelState::Built {
            writes: 0,
            stale_after: 2,
        }
    );

    assert!(!s.note_write());
    assert!(!s.note_write());
    assert!(s.note_write());
    assert_eq!(s, LabelState::Stale);
    assert!(!s.note_write());
    assert!(!s.claim());
    assert!(s.request());
    assert_eq!(s, LabelState::Requested);

    assert!(s.claim());
    assert!(s.unclaim());
    assert_eq!(s, LabelState::Requested);
}

#[test]
fn kla_label_state_safety_reachability_and_liveness() {
    const STALE_AFTER: u64 = 2;
    const MAX_REBUILDS: u8 = 2;
    const MAX_CLEARS: u8 = 1;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct KeyStatsModel {
        entry: Option<LabelState>,
        active: u8,
        requested: u8,
        published: bool,
        rebuilds: u8,
        clears: u8,
        saw_unclaim: bool,
        saw_reset_writes_on_publish: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Event {
        Request,
        Claim,
        Unclaim,
        NoteWrite,
        FinishBuild,
        Clear,
    }

    impl Event {
        const ALL: [Self; 6] = [
            Self::Request,
            Self::Claim,
            Self::Unclaim,
            Self::NoteWrite,
            Self::FinishBuild,
            Self::Clear,
        ];
    }

    impl Machine for KeyStatsModel {
        type Event = Event;
        type Output = ();

        fn step(&mut self, event: Event, _out: &mut Vec<()>) -> std::result::Result<(), Disabled> {
            match event {
                Event::Request => {
                    if self.rebuilds >= MAX_REBUILDS {
                        return Err(Disabled);
                    }
                    match &mut self.entry {
                        None => {
                            self.entry = Some(LabelState::Requested);
                            self.active += 1;
                            self.requested += 1;
                        }
                        Some(state) => {
                            if !state.request() {
                                return Err(Disabled);
                            }
                            self.requested += 1;
                        }
                    }
                }
                Event::Claim => {
                    let Some(state) = &mut self.entry else {
                        return Err(Disabled);
                    };
                    if !state.claim() {
                        return Err(Disabled);
                    }
                    self.requested -= 1;
                }
                Event::Unclaim => {
                    if self.saw_unclaim {
                        return Err(Disabled);
                    }
                    let Some(state) = &mut self.entry else {
                        return Err(Disabled);
                    };
                    if !state.unclaim() {
                        return Err(Disabled);
                    }
                    self.requested += 1;
                    self.saw_unclaim = true;
                }
                Event::NoteWrite => {
                    let Some(state) = &mut self.entry else {
                        return Err(Disabled);
                    };
                    match *state {
                        LabelState::Building { writes } if writes > STALE_AFTER => {
                            return Err(Disabled);
                        }
                        LabelState::Requested | LabelState::Stale => {
                            return Err(Disabled);
                        }
                        _ => {}
                    }
                    if state.note_write() {
                        self.published = false;
                    }
                }
                Event::FinishBuild => {
                    let Some(state) = &mut self.entry else {
                        return Err(Disabled);
                    };
                    let had_excess =
                        matches!(*state, LabelState::Building { writes } if writes > STALE_AFTER);
                    if !state.finish_build(STALE_AFTER) {
                        return Err(Disabled);
                    }
                    self.published = true;
                    self.rebuilds += 1;
                    if had_excess {
                        self.saw_reset_writes_on_publish = true;
                    }
                }
                Event::Clear => {
                    if self.entry.is_none()
                        || self.clears >= MAX_CLEARS
                        || self.rebuilds >= MAX_REBUILDS
                    {
                        return Err(Disabled);
                    }
                    if let Some(state) = self.entry.take() {
                        self.active -= 1;
                        if state.is_requested() {
                            self.requested -= 1;
                        }
                    }
                    self.published = false;
                    self.clears += 1;
                }
            }
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            let expected_active = u8::from(self.entry.is_some());
            let expected_requested = u8::from(self.entry.is_some_and(LabelState::is_requested));
            if self.active != expected_active {
                return Err("ActiveCounterDrift");
            }
            if self.requested != expected_requested {
                return Err("RequestedCounterDrift");
            }
            let is_built = matches!(self.entry, Some(LabelState::Built { .. }));
            if self.published != is_built {
                return Err("PublishedStateMismatch");
            }
            if let Some(LabelState::Built {
                writes,
                stale_after,
            }) = self.entry
            {
                if writes > stale_after {
                    return Err("BuiltWritesExceededThreshold");
                }
            }
            Ok(())
        }
    }

    impl Explore for KeyStatsModel {
        fn events(&self, out: &mut Vec<Event>) {
            out.extend(Event::ALL);
        }

        fn transition(
            &self,
            event: &Event,
            next: &Self,
            _out: &[()],
        ) -> std::result::Result<(), &'static str> {
            if *event == Event::FinishBuild {
                if let Some(LabelState::Building { writes }) = self.entry {
                    let expected = if writes > STALE_AFTER { 0 } else { writes };
                    if next.entry
                        != Some(LabelState::Built {
                            writes: expected,
                            stale_after: STALE_AFTER,
                        })
                    {
                        return Err("FinishBuildCarriedWrongWrites");
                    }
                }
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if self.rebuilds == MAX_REBUILDS && self.entry == Some(LabelState::Stale) {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for KeyStatsModel {
        type Class = Event;

        fn fairness(&self, event: &Event) -> Option<Event> {
            match event {
                Event::Claim | Event::FinishBuild | Event::Request => Some(*event),
                Event::Unclaim | Event::NoteWrite | Event::Clear => None,
            }
        }

        fn strong(_class: &Event) -> bool {
            false
        }
    }

    let init = KeyStatsModel {
        entry: None,
        active: 0,
        requested: 0,
        published: false,
        rebuilds: 0,
        clears: 0,
        saw_unclaim: false,
        saw_reset_writes_on_publish: false,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 20);

    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.entry == Some(LabelState::Stale) && m.rebuilds == 1)
        .unwrap()
        .is_some());
    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.saw_unclaim && matches!(m.entry, Some(LabelState::Built { .. })))
        .unwrap()
        .is_some());
    assert!(kla::checker(init.clone())
        .exact()
        .find(|m, _| m.saw_reset_writes_on_publish)
        .unwrap()
        .is_some());

    let properties = [
        Property::eventually("EventuallyPublishes", |m: &KeyStatsModel| m.rebuilds >= 1),
        Property::leads_to(
            "RequestedEventuallyReachesBuilt",
            |m: &KeyStatsModel| m.entry == Some(LabelState::Requested),
            |m: &KeyStatsModel| matches!(m.entry, Some(LabelState::Built { .. })),
        ),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
