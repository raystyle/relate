use std::num::NonZeroUsize;

use kla::{Disabled, Explore, Fair, Machine, Property};

use super::*;
use crate::parser::interp::{EmbedState, EmbedStep};

#[test]
fn kla_embed_state_safety_reachability_and_liveness() {
    const MAX_INPUT: u8 = 5;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum EmbedPhase {
        Scanning,
        PendingEscape,
        Closed,
        Unterminated,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    struct EmbedModel {
        state: EmbedState,
        phase: EmbedPhase,
        consumed: u8,
        saw_nested: bool,
        saw_backtick_backslash: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum EmbedEvent {
        Char(char),
        Eof,
    }

    impl Machine for EmbedModel {
        type Event = EmbedEvent;
        type Output = ();

        fn step(&mut self, event: EmbedEvent, _out: &mut Vec<()>) -> Result<(), Disabled> {
            if matches!(self.phase, EmbedPhase::Closed | EmbedPhase::Unterminated) {
                return Err(Disabled);
            }
            match event {
                EmbedEvent::Eof => {
                    self.phase = EmbedPhase::Unterminated;
                    Ok(())
                }
                EmbedEvent::Char(ch) => {
                    if self.consumed >= MAX_INPUT {
                        return Err(Disabled);
                    }
                    self.consumed += 1;
                    if self.phase == EmbedPhase::PendingEscape {
                        self.phase = EmbedPhase::Scanning;
                        return Ok(());
                    }
                    if matches!(self.state, EmbedState::Backtick(_)) && ch == '\\' {
                        self.saw_backtick_backslash = true;
                    }
                    match self.state.step(ch) {
                        EmbedStep::Continue => {}
                        EmbedStep::SkipEscape => self.phase = EmbedPhase::PendingEscape,
                        EmbedStep::Closed => self.phase = EmbedPhase::Closed,
                    }
                    let (EmbedState::Code(d) | EmbedState::Quoted(d, _) | EmbedState::Backtick(d)) =
                        self.state;
                    if d.get() >= 2 {
                        self.saw_nested = true;
                    }
                    Ok(())
                }
            }
        }

        fn invariant(&self) -> Result<(), &'static str> {
            if self.phase == EmbedPhase::Closed && self.state != EmbedState::Code(NonZeroUsize::MIN)
            {
                return Err("ClosedOutsideDepthOneCode");
            }
            if self.phase == EmbedPhase::PendingEscape
                && matches!(self.state, EmbedState::Backtick(_))
            {
                return Err("BacktickEnteredPendingEscape");
            }
            Ok(())
        }
    }

    impl Explore for EmbedModel {
        fn events(&self, out: &mut Vec<EmbedEvent>) {
            out.extend([
                EmbedEvent::Char('{'),
                EmbedEvent::Char('}'),
                EmbedEvent::Char('('),
                EmbedEvent::Char(')'),
                EmbedEvent::Char('\''),
                EmbedEvent::Char('`'),
                EmbedEvent::Char('\\'),
                EmbedEvent::Eof,
            ]);
        }

        fn transition(
            &self,
            event: &EmbedEvent,
            next: &Self,
            _out: &[()],
        ) -> Result<(), &'static str> {
            if let (EmbedPhase::Scanning, EmbedEvent::Char(ch)) = (self.phase, *event) {
                match self.state {
                    EmbedState::Code(d)
                        if d == NonZeroUsize::MIN
                            && ch == ')'
                            && (next.phase == EmbedPhase::Closed || next.state != self.state) =>
                    {
                        return Err("UnbalancedParenUnderflowedOrClosed");
                    }
                    EmbedState::Code(d)
                        if d == NonZeroUsize::MIN
                            && ch == '}'
                            && next.phase != EmbedPhase::Closed =>
                    {
                        return Err("DepthOneCloseBraceDidNotClose");
                    }
                    EmbedState::Quoted(..) | EmbedState::Backtick(_)
                        if ch == '}'
                            && (next.phase == EmbedPhase::Closed || next.state != self.state) =>
                    {
                        return Err("BraceClosedInsideQuotedOrBacktick");
                    }
                    EmbedState::Backtick(_) if ch == '\\' && next.phase != EmbedPhase::Scanning => {
                        return Err("BackslashInsideBacktickTriggeredEscape");
                    }
                    _ => {}
                }
            }
            Ok(())
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if matches!(self.phase, EmbedPhase::Closed | EmbedPhase::Unterminated) {
                Ok(())
            } else {
                Err("EmbedStuckScanning")
            }
        }
    }

    impl Fair for EmbedModel {
        type Class = EmbedEvent;

        fn fairness(&self, event: &EmbedEvent) -> Option<EmbedEvent> {
            matches!(event, EmbedEvent::Eof).then_some(*event)
        }

        fn strong(_class: &EmbedEvent) -> bool {
            false
        }
    }

    let init = EmbedModel {
        state: EmbedState::Code(NonZeroUsize::MIN),
        phase: EmbedPhase::Scanning,
        consumed: 0,
        saw_nested: false,
        saw_backtick_backslash: false,
    };

    let stats = kla::checker(init).exact().check().unwrap();
    assert!(stats.distinct > 50, "distinct={}", stats.distinct);

    let nested_close = kla::checker(init)
        .exact()
        .find(|m, _| m.phase == EmbedPhase::Closed && m.saw_nested)
        .unwrap()
        .expect("nested bracket close must be reachable");
    assert_eq!(nested_close.events.len(), 3);

    let backtick_escape = kla::checker(init)
        .exact()
        .find(|m, _| m.phase == EmbedPhase::Closed && m.saw_backtick_backslash)
        .unwrap()
        .expect("closed embed after inert backslash in backtick must be reachable");
    assert_eq!(
        backtick_escape.events,
        [
            EmbedEvent::Char('`'),
            EmbedEvent::Char('\\'),
            EmbedEvent::Char('`'),
            EmbedEvent::Char('}'),
        ]
    );

    let properties = [
        Property::eventually("EmbedTerminates", |m: &EmbedModel| {
            matches!(m.phase, EmbedPhase::Closed | EmbedPhase::Unterminated)
        }),
        Property::settles("EmbedOutcomeSettles", |m: &EmbedModel| {
            matches!(m.phase, EmbedPhase::Closed | EmbedPhase::Unterminated)
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}

#[test]
fn embed_edge_transitions() {
    let mut emb = EmbedState::Code(NonZeroUsize::MIN);
    assert_eq!(emb.step('['), EmbedStep::Continue);
    assert_eq!(emb.step('"'), EmbedStep::Continue);
    assert_eq!(emb.step(']'), EmbedStep::Continue);
    assert_eq!(emb.step('"'), EmbedStep::Continue);
    assert_eq!(emb.step(']'), EmbedStep::Continue);
    assert_eq!(emb, EmbedState::Code(NonZeroUsize::MIN));
    assert_eq!(emb.step(']'), EmbedStep::Continue);
    assert_eq!(emb, EmbedState::Code(NonZeroUsize::MIN));
    assert_eq!(emb.step('}'), EmbedStep::Closed);

    assert!(parse("RETURN s'{1 + (2}'").is_err());
    assert!(parse("RETURN s'{)'").is_err());
}
