use std::sync::LazyLock;

use kla::{Disabled, Explore, Machine};
use relate_error::ErrorKind;

use super::*;
use crate::test_support::assert_witness;

const EDGE_SLACK: usize = 3;

static BINDERS: LazyLock<[SmallName; 2]> =
    LazyLock::new(|| [SmallName::from_name("a"), SmallName::from_name("b")]);

#[derive(Default)]
struct RecordingVisitor {
    events: Vec<String>,
    bind_fail_at: Option<usize>,
    binds_attempted: usize,
    live: usize,
}

impl ScopedExprVisitor for RecordingVisitor {
    fn enter_expr(&mut self, expr: &Expr) -> Result<(), EngineError> {
        if let ExprKind::Variable(name) = &expr.kind {
            self.events.push(format!("var:{name}:{}", self.live));
        }
        Ok(())
    }

    fn read_name(&mut self, name: &SmallName) -> Result<(), EngineError> {
        self.events.push(format!("read:{name}:{}", self.live));
        Ok(())
    }

    fn bind_name(&mut self, name: &SmallName) -> Result<(), EngineError> {
        let idx = self.binds_attempted;
        self.binds_attempted += 1;
        if self.bind_fail_at == Some(idx) {
            return Err(EngineError::semantic(
                ErrorKind::SyntaxError,
                "injected bind error".to_string(),
            ));
        }
        self.live += 1;
        self.events.push(format!("bind:{name}"));
        Ok(())
    }

    fn unbind_name(&mut self) -> Result<(), EngineError> {
        assert!(self.live > 0, "unbind underflow");
        self.live -= 1;
        self.events.push("unbind".to_string());
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScopeInit {
    Unscoped,
    Scoped {
        outer: usize,
        binders: &'static [SmallName],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OpenOutcome {
    NotOpened,
    OpenedAll,
    FailedPartial,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ModelLifecycle {
    Active {
        phase: ScopePhase<'static>,
        open: OpenOutcome,
    },
    Closed {
        open: OpenOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ScopePhaseModel {
    spec: ScopeInit,
    lifecycle: ModelLifecycle,
    outer_seen: usize,
    inner_seen: usize,
    live_binds: usize,
    bind_fail_at: Option<usize>,
}

impl ScopePhaseModel {
    fn new(spec: ScopeInit, bind_fail_at: Option<usize>) -> Self {
        let scope = match spec {
            ScopeInit::Unscoped => None,
            ScopeInit::Scoped { outer, binders } => Some(BinderScope {
                outer,
                binders: binders.iter().collect(),
            }),
        };
        Self {
            spec,
            lifecycle: ModelLifecycle::Active {
                phase: ScopePhase::from_scope(scope),
                open: OpenOutcome::NotOpened,
            },
            outer_seen: 0,
            inner_seen: 0,
            live_binds: 0,
            bind_fail_at,
        }
    }

    fn edges_exhausted(&self) -> bool {
        let outer = match self.spec {
            ScopeInit::Unscoped => 0,
            ScopeInit::Scoped { outer, .. } => outer,
        };
        self.outer_seen + self.inner_seen >= outer + EDGE_SLACK
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScopeEvent {
    ExprEdge,
    NonExprEdge,
    Close,
}

impl ScopeEvent {
    const ALL: [Self; 3] = [Self::ExprEdge, Self::NonExprEdge, Self::Close];

    const fn variant_index(self) -> usize {
        match self {
            Self::ExprEdge => 0,
            Self::NonExprEdge => 1,
            Self::Close => 2,
        }
    }

    fn all() -> &'static [Self] {
        const _: () = {
            let mut seen = [false; ScopeEvent::ALL.len()];
            let mut i = 0;
            while i < ScopeEvent::ALL.len() {
                let idx = ScopeEvent::ALL[i].variant_index();
                assert!(!seen[idx]);
                seen[idx] = true;
                i += 1;
            }
        };
        &Self::ALL
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeOut {
    Noop,
    Opened(usize),
    OpenFailed(usize),
    Closed(usize),
}

impl Machine for ScopePhaseModel {
    type Event = ScopeEvent;
    type Output = ScopeOut;

    fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled> {
        if matches!(event, ScopeEvent::ExprEdge | ScopeEvent::NonExprEdge) && self.edges_exhausted()
        {
            return Err(Disabled);
        }
        let ModelLifecycle::Active { phase, open } = &mut self.lifecycle else {
            return Err(Disabled);
        };
        match event {
            ScopeEvent::ExprEdge => {
                let mut visitor = RecordingVisitor {
                    bind_fail_at: self.bind_fail_at,
                    live: self.live_binds,
                    ..Default::default()
                };
                let before_live = visitor.live;
                let stepped = phase.on_expr_edge(&mut visitor);
                let added = visitor.live - before_live;
                self.live_binds = visitor.live;
                match stepped {
                    Ok(EdgeStep::Outer) => {
                        self.outer_seen += 1;
                        out.push(ScopeOut::Noop);
                    }
                    Ok(EdgeStep::Opened) => {
                        self.inner_seen += 1;
                        *open = OpenOutcome::OpenedAll;
                        out.push(ScopeOut::Opened(added));
                    }
                    Ok(EdgeStep::Inner) => {
                        self.inner_seen += 1;
                        out.push(ScopeOut::Noop);
                    }
                    Err(_) => {
                        *open = OpenOutcome::FailedPartial;
                        out.push(ScopeOut::OpenFailed(added));
                    }
                }
            }
            ScopeEvent::NonExprEdge => {
                out.push(ScopeOut::Noop);
            }
            ScopeEvent::Close => {
                let open_outcome = *open;
                let owned_phase = std::mem::replace(phase, ScopePhase::None);
                let mut visitor = RecordingVisitor {
                    live: self.live_binds,
                    ..Default::default()
                };
                let before = visitor.live;
                owned_phase
                    .close(&mut visitor)
                    .expect("close is infallible");
                let unbound = before - visitor.live;
                self.live_binds = visitor.live;
                self.lifecycle = ModelLifecycle::Closed { open: open_outcome };
                out.push(ScopeOut::Closed(unbound));
            }
        }
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        match &self.lifecycle {
            ModelLifecycle::Closed { .. } => {
                if self.live_binds != 0 {
                    return Err("ClosedLeavesZeroLiveBinds");
                }
            }
            ModelLifecycle::Active { phase, open } => match (self.spec, phase) {
                (ScopeInit::Unscoped, ScopePhase::None) => {
                    if self.live_binds != 0 || *open != OpenOutcome::NotOpened {
                        return Err("NoneNeverHoldsBinds");
                    }
                }
                (ScopeInit::Unscoped, ScopePhase::Pending { .. } | ScopePhase::Opened { .. }) => {
                    return Err("UnscopedNeverPendingOrOpened");
                }
                (ScopeInit::Scoped { .. }, ScopePhase::None) => {
                    return Err("ScopedConstructNeverInNoneBeforeClose");
                }
                (
                    ScopeInit::Scoped {
                        outer: expected_outer,
                        binders: expected_binders,
                    },
                    ScopePhase::Pending {
                        remaining_outer,
                        binders,
                    },
                ) => {
                    if self.live_binds != 0
                        || self.inner_seen != 0
                        || *open != OpenOutcome::NotOpened
                    {
                        return Err("PendingHasNoLiveBindsOrInnerEdges");
                    }
                    if remaining_outer + self.outer_seen != expected_outer {
                        return Err("PendingCountdownMatchesOuterSeen");
                    }
                    if binders.len() != expected_binders.len() {
                        return Err("PendingPreservesBinders");
                    }
                }
                (
                    ScopeInit::Scoped {
                        outer: expected_outer,
                        binders: expected_binders,
                    },
                    ScopePhase::Opened { count },
                ) => {
                    if self.outer_seen != expected_outer {
                        return Err("OpenedOnlyAfterExactOuterCount");
                    }
                    if self.live_binds != *count {
                        return Err("OpenedCountMatchesLiveBinds");
                    }
                    match open {
                        OpenOutcome::OpenedAll if *count != expected_binders.len() => {
                            return Err("SuccessfulOpenBindsAll");
                        }
                        OpenOutcome::FailedPartial if *count >= expected_binders.len() => {
                            return Err("FailedOpenBindsStrictPrefix");
                        }
                        OpenOutcome::NotOpened => return Err("OpenedMustRecordOutcome"),
                        _ => {}
                    }
                }
            },
        }
        Ok(())
    }
}

impl Explore for ScopePhaseModel {
    fn events(&self, out: &mut Vec<Self::Event>) {
        out.extend_from_slice(ScopeEvent::all());
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if matches!(self.lifecycle, ModelLifecycle::Closed { .. }) {
            Ok(())
        } else {
            Err("ScopePhaseDeadlockedBeforeClose")
        }
    }

    fn transition(
        &self,
        event: &Self::Event,
        next: &Self,
        out: &[Self::Output],
    ) -> Result<(), &'static str> {
        let ModelLifecycle::Active { phase, .. } = &self.lifecycle else {
            return Ok(());
        };
        match (event, phase) {
            (ScopeEvent::NonExprEdge, _) if next.lifecycle != self.lifecycle => {
                return Err("NonExprEdgeLeavesPhaseUnchanged");
            }
            (ScopeEvent::ExprEdge, ScopePhase::None) if out != [ScopeOut::Noop] => {
                return Err("NoneNeverOpens");
            }
            (ScopeEvent::ExprEdge, ScopePhase::Opened { count }) => {
                let same_phase = matches!(
                    &next.lifecycle,
                    ModelLifecycle::Active {
                        phase: ScopePhase::Opened { count: next_count },
                        ..
                    } if next_count == count
                );
                if out != [ScopeOut::Noop] || !same_phase {
                    return Err("OpenedIsIdempotent");
                }
            }
            (ScopeEvent::Close, ScopePhase::None | ScopePhase::Pending { .. })
                if out != [ScopeOut::Closed(0)] =>
            {
                return Err("CloseWithoutOpenUnbindsZero");
            }
            (ScopeEvent::Close, ScopePhase::Opened { count })
                if out != [ScopeOut::Closed(*count)] =>
            {
                return Err("CloseAfterOpenUnbindsExactCount");
            }
            _ => {}
        }
        Ok(())
    }
}

#[test]
fn kla_scope_phase_safety_and_reachability() {
    let unscoped = ScopePhaseModel::new(ScopeInit::Unscoped, None);
    kla::checker(unscoped.clone())
        .exact()
        .max_states(10_000)
        .check()
        .unwrap();
    assert_witness(&unscoped, "None closed after edges", |s| {
        matches!(s.lifecycle, ModelLifecycle::Closed { .. }) && s.outer_seen >= 1
    });

    for outer in 0..=2 {
        for binder_count in 0..=BINDERS.len() {
            let binders = &BINDERS[..binder_count];
            let init = ScopePhaseModel::new(ScopeInit::Scoped { outer, binders }, None);
            kla::checker(init.clone())
                .exact()
                .max_states(10_000)
                .check()
                .unwrap();

            assert_witness(&init, "Pending closed before opening", |s| {
                matches!(
                    s.lifecycle,
                    ModelLifecycle::Closed {
                        open: OpenOutcome::NotOpened
                    }
                ) && s.inner_seen == 0
            });
            assert_witness(&init, "Opened and saw multiple inner edges", |s| {
                matches!(
                    s.lifecycle,
                    ModelLifecycle::Active {
                        phase: ScopePhase::Opened { count },
                        open: OpenOutcome::OpenedAll,
                    } if count == binders.len()
                ) && s.inner_seen >= 2
            });
            assert_witness(&init, "Opened then closed cleanly", |s| {
                matches!(
                    s.lifecycle,
                    ModelLifecycle::Closed {
                        open: OpenOutcome::OpenedAll
                    }
                ) && s.inner_seen >= 1
                    && s.live_binds == 0
            });
        }
    }

    let partial_fail = ScopePhaseModel::new(
        ScopeInit::Scoped {
            outer: 1,
            binders: &BINDERS[..],
        },
        Some(1),
    );
    kla::checker(partial_fail.clone())
        .exact()
        .max_states(10_000)
        .check()
        .unwrap();
    assert_witness(
        &partial_fail,
        "Partial bind failure unwinds exact prefix",
        |s| {
            matches!(
                s.lifecycle,
                ModelLifecycle::Closed {
                    open: OpenOutcome::FailedPartial
                }
            ) && s.live_binds == 0
        },
    );
}

fn parse_return_expr(expr_src: &str) -> Expr {
    let stmt = relate_parser::parse(&format!("RETURN {expr_src}")).unwrap();
    match &stmt.clauses[0] {
        relate_parser::Clause::Return(rc) => rc.items[0].expr.clone(),
        _ => panic!("expected RETURN"),
    }
}

#[test]
fn walk_expr_scoped_lifecycle_over_parsed_expressions() {
    let mut v = RecordingVisitor::default();
    walk_expr_scoped(&parse_return_expr("[x IN list]"), &mut v).unwrap();
    assert_eq!(v.events, vec!["var:list:0"]);
    assert_eq!(v.live, 0);

    let mut v = RecordingVisitor::default();
    walk_expr_scoped(
        &parse_return_expr("[x IN list WHERE x > y | x + z]"),
        &mut v,
    )
    .unwrap();
    assert_eq!(
        v.events,
        vec![
            "var:list:0",
            "bind:x",
            "var:x:1",
            "var:y:1",
            "var:x:1",
            "var:z:1",
            "unbind",
        ]
    );
    assert_eq!(v.live, 0);

    let mut v = RecordingVisitor::default();
    walk_expr_scoped(
        &parse_return_expr("reduce(acc = init, x IN items | acc + x)"),
        &mut v,
    )
    .unwrap();
    assert_eq!(
        v.events,
        vec![
            "var:init:0",
            "var:items:0",
            "bind:acc",
            "bind:x",
            "var:acc:2",
            "var:x:2",
            "unbind",
            "unbind",
        ]
    );
    assert_eq!(v.live, 0);

    let mut v = RecordingVisitor::default();
    walk_expr_scoped(
        &parse_return_expr("[(a)-[r]->(b) WHERE a.id > 0 | b]"),
        &mut v,
    )
    .unwrap();
    assert_eq!(
        v.events,
        vec![
            "read:a:0", "read:r:0", "read:b:0", "bind:a", "bind:r", "bind:b", "var:a:3", "var:b:3",
            "unbind", "unbind", "unbind",
        ]
    );
    assert_eq!(v.live, 0);

    let mut partial = RecordingVisitor {
        bind_fail_at: Some(1),
        ..Default::default()
    };
    let err = walk_expr_scoped(
        &parse_return_expr("reduce(acc = init, x IN items | acc + x)"),
        &mut partial,
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SyntaxError);
    assert_eq!(partial.live, 0);
    assert_eq!(
        partial.events,
        vec!["var:init:0", "var:items:0", "bind:acc", "unbind"]
    );
}
