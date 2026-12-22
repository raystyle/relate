use std::num::NonZeroUsize;

use kla::{Disabled, Explore, Fair, Machine, Property};

use crate::lexer::string::{EmbedMode, InterpLexState, InterpLexStep};
use crate::lexer::tokenize;
use crate::token::TokenType;

#[test]
fn kla_interp_lex_state_safety_reachability_and_liveness() {
    const MAX_INPUT: u8 = 5;
    const OUTER_QUOTE: u8 = b'\'';

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum LexPhase {
        Scanning,
        PendingEscape,
        Closed,
        Unterminated,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    struct LexModel {
        state: InterpLexState,
        phase: LexPhase,
        consumed: u8,
        saw_inner_quote: bool,
        saw_backtick: bool,
        saw_backtick_backslash: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum LexEvent {
        Byte(u8),
        Eof,
    }

    impl Machine for LexModel {
        type Event = LexEvent;
        type Output = ();

        fn step(&mut self, event: LexEvent, _out: &mut Vec<()>) -> Result<(), Disabled> {
            if matches!(self.phase, LexPhase::Closed | LexPhase::Unterminated) {
                return Err(Disabled);
            }
            match event {
                LexEvent::Eof => {
                    self.phase = LexPhase::Unterminated;
                    Ok(())
                }
                LexEvent::Byte(ch) => {
                    if self.consumed >= MAX_INPUT {
                        return Err(Disabled);
                    }
                    self.consumed += 1;
                    if self.phase == LexPhase::PendingEscape {
                        self.phase = LexPhase::Scanning;
                        return Ok(());
                    }
                    if matches!(
                        self.state,
                        InterpLexState::Embed {
                            mode: EmbedMode::Backtick,
                            ..
                        }
                    ) && ch == b'\\'
                    {
                        self.saw_backtick_backslash = true;
                    }
                    match self.state.step(ch, OUTER_QUOTE) {
                        InterpLexStep::Continue => {}
                        InterpLexStep::SkipEscape => self.phase = LexPhase::PendingEscape,
                        InterpLexStep::Close => self.phase = LexPhase::Closed,
                    }
                    match self.state {
                        InterpLexState::Embed {
                            mode: EmbedMode::Quoted(_),
                            ..
                        } => self.saw_inner_quote = true,
                        InterpLexState::Embed {
                            mode: EmbedMode::Backtick,
                            ..
                        } => self.saw_backtick = true,
                        _ => {}
                    }
                    Ok(())
                }
            }
        }

        fn invariant(&self) -> Result<(), &'static str> {
            if self.phase == LexPhase::Closed && self.state != InterpLexState::Text {
                return Err("ClosedOutsideText");
            }
            if self.phase == LexPhase::PendingEscape
                && matches!(
                    self.state,
                    InterpLexState::Embed {
                        mode: EmbedMode::Backtick,
                        ..
                    }
                )
            {
                return Err("BacktickEnteredPendingEscape");
            }
            if let InterpLexState::Embed { depth, .. } = self.state {
                if depth.get() > usize::from(self.consumed) {
                    return Err("DepthExceedsConsumed");
                }
            }
            Ok(())
        }
    }

    impl Explore for LexModel {
        fn events(&self, out: &mut Vec<LexEvent>) {
            out.extend([
                LexEvent::Byte(b'\''),
                LexEvent::Byte(b'"'),
                LexEvent::Byte(b'`'),
                LexEvent::Byte(b'{'),
                LexEvent::Byte(b'}'),
                LexEvent::Byte(b'\\'),
                LexEvent::Eof,
            ]);
        }

        fn transition(
            &self,
            event: &LexEvent,
            next: &Self,
            _out: &[()],
        ) -> Result<(), &'static str> {
            if let (LexPhase::PendingEscape, LexEvent::Byte(_)) = (self.phase, event) {
                if next.phase != LexPhase::Scanning || next.state != self.state {
                    return Err("EscapeDidNotPreserveState");
                }
                return Ok(());
            }
            if let (LexPhase::Scanning, LexEvent::Byte(ch)) = (self.phase, *event) {
                match self.state {
                    InterpLexState::Text if ch == OUTER_QUOTE => {
                        if next.phase != LexPhase::Closed {
                            return Err("OuterQuoteInTextDidNotClose");
                        }
                    }
                    InterpLexState::Embed { .. } if ch == OUTER_QUOTE => {
                        if next.phase == LexPhase::Closed {
                            return Err("OuterQuoteClosedInsideEmbed");
                        }
                    }
                    InterpLexState::Embed {
                        depth,
                        mode: EmbedMode::Quoted(_) | EmbedMode::Backtick,
                    } if matches!(ch, b'{' | b'}') => {
                        if next.state != self.state {
                            return Err("BraceChangedStateInsideQuotedOrBacktick");
                        }
                        if let InterpLexState::Embed {
                            depth: next_depth, ..
                        } = next.state
                        {
                            if next_depth != depth {
                                return Err("BraceChangedDepthInsideQuotedOrBacktick");
                            }
                        }
                    }
                    InterpLexState::Embed {
                        depth,
                        mode: EmbedMode::Code,
                    } if ch == b'}' => {
                        let expected = match NonZeroUsize::new(depth.get() - 1) {
                            Some(d) => InterpLexState::Embed {
                                depth: d,
                                mode: EmbedMode::Code,
                            },
                            None => InterpLexState::Text,
                        };
                        if next.state != expected {
                            return Err("CloseBraceDidNotDecrementDepth");
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if matches!(self.phase, LexPhase::Closed | LexPhase::Unterminated) {
                Ok(())
            } else {
                Err("LexerStuckScanning")
            }
        }
    }

    impl Fair for LexModel {
        type Class = LexEvent;

        fn fairness(&self, event: &LexEvent) -> Option<LexEvent> {
            matches!(event, LexEvent::Eof).then_some(*event)
        }

        fn strong(_class: &LexEvent) -> bool {
            false
        }
    }

    let init = LexModel {
        state: InterpLexState::Text,
        phase: LexPhase::Scanning,
        consumed: 0,
        saw_inner_quote: false,
        saw_backtick: false,
        saw_backtick_backslash: false,
    };

    let stats = kla::checker(init).exact().check().unwrap();
    assert!(stats.distinct > 50, "distinct={}", stats.distinct);

    let quoted_witness = kla::checker(init)
        .exact()
        .find(|m, _| m.phase == LexPhase::Closed && m.saw_inner_quote)
        .unwrap()
        .expect("closed interpolation after inner quoted string must be reachable");
    assert_eq!(
        quoted_witness.events,
        [
            LexEvent::Byte(b'{'),
            LexEvent::Byte(b'\''),
            LexEvent::Byte(b'\''),
            LexEvent::Byte(b'}'),
            LexEvent::Byte(b'\''),
        ]
    );

    let backtick_witness = kla::checker(init)
        .exact()
        .find(|m, _| m.phase == LexPhase::Closed && m.saw_backtick)
        .unwrap()
        .expect("closed interpolation after backtick identifier must be reachable");
    assert_eq!(backtick_witness.events.len(), 5);

    let backtick_backslash = kla::checker(init)
        .exact()
        .find(|m, _| {
            m.phase == LexPhase::Scanning
                && m.state == InterpLexState::Text
                && m.saw_backtick_backslash
        })
        .unwrap()
        .expect("backtick containing inert backslash returning to Text must be reachable");
    assert_eq!(
        backtick_backslash.events,
        [
            LexEvent::Byte(b'{'),
            LexEvent::Byte(b'`'),
            LexEvent::Byte(b'\\'),
            LexEvent::Byte(b'`'),
            LexEvent::Byte(b'}'),
        ]
    );

    let unterminated_embed = kla::checker(init)
        .exact()
        .find(|m, _| {
            m.phase == LexPhase::Unterminated
                && matches!(
                    m.state,
                    InterpLexState::Embed {
                        mode: EmbedMode::Quoted(_),
                        ..
                    }
                )
        })
        .unwrap()
        .expect("unterminated inner quote must be reachable");
    assert!(matches!(
        unterminated_embed.events.last(),
        Some(LexEvent::Eof)
    ));

    let properties = [
        Property::eventually("LexTerminates", |m: &LexModel| {
            matches!(m.phase, LexPhase::Closed | LexPhase::Unterminated)
        }),
        Property::settles("LexOutcomeSettles", |m: &LexModel| {
            matches!(m.phase, LexPhase::Closed | LexPhase::Unterminated)
        }),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}

#[test]
fn interp_lex_edge_transitions() {
    let mut lex = InterpLexState::Text;
    assert_eq!(lex.step(b'{', b'\''), InterpLexStep::Continue);
    assert_eq!(lex.step(b'"', b'\''), InterpLexStep::Continue);
    assert_eq!(lex.step(b'\'', b'\''), InterpLexStep::Continue);
    assert_eq!(lex.step(b'}', b'\''), InterpLexStep::Continue);
    assert_eq!(lex.step(b'"', b'\''), InterpLexStep::Continue);
    assert_eq!(lex.step(b'}', b'\''), InterpLexStep::Continue);
    assert_eq!(lex, InterpLexState::Text);
    assert_eq!(lex.step(b'\'', b'\''), InterpLexStep::Close);

    let toks = tokenize("s'abc\\");
    assert_eq!(toks[0].ty, TokenType::Error);
}
