use super::*;

#[test]
fn scanner_handles_valid_and_malformed_transitions() {
    let mut scanner = ComponentScanner::new("12Y-3.5M");
    let first = scanner.next_component().unwrap().unwrap();
    assert_eq!(
        (first.whole, first.frac, first.unit, first.frac_digits),
        (12, 0.0, 'Y', None)
    );
    let second = scanner.next_component().unwrap().unwrap();
    assert_eq!(second.whole, -3);
    assert!((second.frac - (-0.5)).abs() < 1e-12);
    assert_eq!((second.unit, second.frac_digits), ('M', Some(1)));
    assert!(scanner.next_component().unwrap().is_none());

    for bad in ["--1Y", "-", "12", "1Y-", "1Y2", "Y", "-Y", ".Y"] {
        let mut s = ComponentScanner::new(bad);
        let mut saw_err = false;
        loop {
            match s.next_component() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err, "expected scanner error for {bad:?}");
    }
}

#[test]
fn kla_component_scanner_safety_reachability_and_liveness() {
    use kla::{Disabled, Explore, Fair, Machine, Property};

    const MAX_INPUT: u8 = 4;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ScanOutcome {
        Running,
        Accepted,
        Rejected,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct ScannerModel {
        state: ScanState,
        outcome: ScanOutcome,
        consumed: u8,
        emitted: u8,
        saw_negative_year: bool,
    }

    impl ScannerModel {
        fn reject(&mut self) {
            self.outcome = ScanOutcome::Rejected;
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ScanEvent {
        Char(char),
        Eof,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ScanOutput {
        Emitted { negative: bool, unit: char },
    }

    impl Machine for ScannerModel {
        type Event = ScanEvent;
        type Output = ScanOutput;

        fn step(
            &mut self,
            event: ScanEvent,
            out: &mut Vec<ScanOutput>,
        ) -> std::result::Result<(), Disabled> {
            if self.outcome != ScanOutcome::Running {
                return Err(Disabled);
            }
            match event {
                ScanEvent::Char(c) => {
                    if self.consumed >= MAX_INPUT {
                        return Err(Disabled);
                    }
                    self.consumed += 1;
                    match self.state.feed(c) {
                        Ok(ScanStep::Continue) => {}
                        Ok(ScanStep::Emit { negative, unit, .. }) => {
                            self.emitted += 1;
                            if negative && unit == 'Y' {
                                self.saw_negative_year = true;
                            }
                            out.push(ScanOutput::Emitted { negative, unit });
                        }
                        Err(_) => self.reject(),
                    }
                    Ok(())
                }
                ScanEvent::Eof => {
                    match self.state.finish() {
                        Ok(()) => self.outcome = ScanOutcome::Accepted,
                        Err(_) => self.reject(),
                    }
                    Ok(())
                }
            }
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            if let ScanState::Digits { buf, .. } = &self.state {
                if buf.is_empty() || !buf.chars().all(is_numeral_char) {
                    return Err("InvalidDigitsBuffer");
                }
            }
            if self.outcome == ScanOutcome::Accepted && self.state != ScanState::Idle {
                return Err("AcceptedOutsideIdle");
            }
            Ok(())
        }
    }

    impl Explore for ScannerModel {
        fn events(&self, out: &mut Vec<ScanEvent>) {
            out.extend([
                ScanEvent::Char('-'),
                ScanEvent::Char('1'),
                ScanEvent::Char('.'),
                ScanEvent::Char('Y'),
                ScanEvent::Eof,
            ]);
        }

        fn transition(
            &self,
            event: &ScanEvent,
            next: &Self,
            out: &[ScanOutput],
        ) -> std::result::Result<(), &'static str> {
            if !out.is_empty() {
                if !matches!(self.state, ScanState::Digits { .. }) {
                    return Err("EmittedWithoutDigits");
                }
                if next.state != ScanState::Idle {
                    return Err("EmitDidNotResetToIdle");
                }
            }
            match (&self.state, event) {
                (
                    ScanState::SignMinus,
                    ScanEvent::Char('-') | ScanEvent::Char('Y') | ScanEvent::Eof,
                )
                | (ScanState::Idle, ScanEvent::Char('Y'))
                | (ScanState::Digits { .. }, ScanEvent::Eof)
                    if next.outcome != ScanOutcome::Rejected =>
                {
                    return Err("InvalidTransitionAccepted");
                }
                _ => {}
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if self.outcome != ScanOutcome::Running {
                Ok(())
            } else {
                Err("ScannerStuckRunning")
            }
        }
    }

    impl Fair for ScannerModel {
        type Class = ScanEvent;

        fn fairness(&self, event: &ScanEvent) -> Option<ScanEvent> {
            matches!(event, ScanEvent::Eof).then_some(*event)
        }

        fn strong(_class: &ScanEvent) -> bool {
            false
        }
    }

    let init = ScannerModel {
        state: ScanState::Idle,
        outcome: ScanOutcome::Running,
        consumed: 0,
        emitted: 0,
        saw_negative_year: false,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 20);

    let neg_witness = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.saw_negative_year && m.outcome == ScanOutcome::Accepted)
        .unwrap()
        .expect("negative component acceptance must be reachable");
    assert_eq!(
        neg_witness.events,
        [
            ScanEvent::Char('-'),
            ScanEvent::Char('1'),
            ScanEvent::Char('Y'),
            ScanEvent::Eof,
        ]
    );

    let double_minus = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.outcome == ScanOutcome::Rejected && m.consumed == 2 && m.emitted == 0)
        .unwrap()
        .expect("double minus rejection must be reachable");
    assert_eq!(double_minus.events.len(), 2);

    let properties = [
        Property::eventually("ScannerTerminates", |m: &ScannerModel| {
            m.outcome != ScanOutcome::Running
        }),
        Property::settles("OutcomeSettles", |m: &ScannerModel| {
            m.outcome != ScanOutcome::Running
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}
