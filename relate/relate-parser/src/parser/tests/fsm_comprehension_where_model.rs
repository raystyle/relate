use kla::{Disabled, Explore, Fair, Machine, Property};

use super::*;
use crate::parser::comprehension_where::ComprehensionWhereContext;

#[test]
fn kla_comprehension_where_lifecycle_safety_reachability_and_liveness() {
    const MAX_DEPTH: usize = 3;
    const MAX_ENTERS: u8 = 4;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum ScopeKind {
        List,
        Map,
        Suspended,
    }

    impl ScopeKind {
        fn context(self) -> Option<ComprehensionWhereContext> {
            match self {
                Self::List => Some(ComprehensionWhereContext {
                    closer: TokenType::RightBracket,
                    opener: 0,
                }),
                Self::Map => Some(ComprehensionWhereContext {
                    closer: TokenType::RightBrace,
                    opener: 3,
                }),
                Self::Suspended => None,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct CompWhereModel {
        active: Option<ComprehensionWhereContext>,
        saved_stack: Vec<Option<ComprehensionWhereContext>>,
        enters: u8,
        saw_suspended_under_active: bool,
        saw_nested_restore: bool,
        done: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum CompEvent {
        Enter(ScopeKind),
        ExitOk,
        ExitErr,
        Finish,
    }

    impl Machine for CompWhereModel {
        type Event = CompEvent;
        type Output = ();

        fn step(&mut self, event: CompEvent, _out: &mut Vec<()>) -> Result<(), Disabled> {
            if self.done {
                return Err(Disabled);
            }
            match event {
                CompEvent::Enter(kind) => {
                    if self.saved_stack.len() >= MAX_DEPTH || self.enters >= MAX_ENTERS {
                        return Err(Disabled);
                    }
                    let was_active = self.active.is_some();
                    self.enters += 1;
                    self.saved_stack.push(self.active);
                    self.active = kind.context();
                    if was_active && self.active.is_none() {
                        self.saw_suspended_under_active = true;
                    }
                    Ok(())
                }
                CompEvent::ExitOk | CompEvent::ExitErr => {
                    let Some(prev) = self.saved_stack.pop() else {
                        return Err(Disabled);
                    };
                    if self.active.is_some() && prev.is_some() {
                        self.saw_nested_restore = true;
                    }
                    self.active = prev;
                    Ok(())
                }
                CompEvent::Finish => {
                    if !self.saved_stack.is_empty() {
                        return Err(Disabled);
                    }
                    self.done = true;
                    Ok(())
                }
            }
        }

        fn invariant(&self) -> Result<(), &'static str> {
            if self.saved_stack.is_empty() && self.active.is_some() {
                return Err("LeakedContextAtTopLevel");
            }
            if self.done && (self.active.is_some() || !self.saved_stack.is_empty()) {
                return Err("FinishedWithActiveScope");
            }
            Ok(())
        }
    }

    impl Explore for CompWhereModel {
        fn events(&self, out: &mut Vec<CompEvent>) {
            out.extend([
                CompEvent::Enter(ScopeKind::List),
                CompEvent::Enter(ScopeKind::Map),
                CompEvent::Enter(ScopeKind::Suspended),
                CompEvent::ExitOk,
                CompEvent::ExitErr,
                CompEvent::Finish,
            ]);
        }

        fn transition(
            &self,
            event: &CompEvent,
            next: &Self,
            _out: &[()],
        ) -> Result<(), &'static str> {
            if matches!(event, CompEvent::ExitOk | CompEvent::ExitErr) {
                let expected = self.saved_stack.last().copied().flatten();
                if next.active != expected {
                    return Err("ExitDidNotRestoreSavedContext");
                }
            }
            Ok(())
        }

        fn quiet(&self) -> Result<(), &'static str> {
            if self.done {
                Ok(())
            } else {
                Err("ScopeDidNotTerminate")
            }
        }
    }

    impl Fair for CompWhereModel {
        type Class = CompEvent;

        fn fairness(&self, event: &CompEvent) -> Option<CompEvent> {
            matches!(event, CompEvent::ExitOk | CompEvent::Finish).then_some(*event)
        }

        fn strong(_class: &CompEvent) -> bool {
            false
        }
    }

    let init = CompWhereModel {
        active: None,
        saved_stack: Vec::new(),
        enters: 0,
        saw_suspended_under_active: false,
        saw_nested_restore: false,
        done: false,
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 30);

    let suspended = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.done && m.saw_suspended_under_active)
        .unwrap()
        .expect("suspended comprehension context must be reachable and restored");
    assert!(!suspended.events.is_empty());

    let nested = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.done && m.saw_nested_restore)
        .unwrap()
        .expect("nested comprehension restore must be reachable");
    assert!(!nested.events.is_empty());

    let properties = [
        Property::eventually("ReturnsToTopLevel", |m: &CompWhereModel| {
            m.done && m.active.is_none()
        }),
        Property::settles("TerminatedSettles", |m: &CompWhereModel| m.done),
    ];
    kla::checker(init).exact().live(&properties).unwrap();

    let mut parser = Parser::new(
        "[x IN [1] WHERE x:A | x]",
        "query text",
        crate::lexer::ParseOptions::default(),
    )
    .unwrap();
    assert!(parser.comprehension_where.is_none());
    let list_ctx = ComprehensionWhereContext {
        closer: TokenType::RightBracket,
        opener: 0,
    };
    let err_res: Result<(), ()> = parser.with_comprehension_where(Some(list_ctx), |p| {
        assert_eq!(
            p.comprehension_where.as_ref().map(|a| a.context()),
            Some(list_ctx)
        );
        p.with_comprehension_where(None, |inner| {
            assert!(inner.comprehension_where.is_none());
            Err(())
        })?;
        Ok(())
    });
    assert!(err_res.is_err());
    assert!(parser.comprehension_where.is_none());
}
