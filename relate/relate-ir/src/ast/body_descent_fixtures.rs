//! The nested-body AST fixtures the shared body-descent skeleton's two
//! test suites build their subjects from (ADR-0740): the one-arm body,
//! the concluding-clause constructors, and the nesting shapes — spelled
//! once, so the IR skeleton's suite (this crate's
//! `ast/body_descent_tests`) and the executor verdict's suite
//! (`relate-executor`'s `exec/row_production_tests`) cannot drift apart.
//!
//! Test-only, compiled for this crate's own tests and for a dependent
//! that enables `test-hooks` from its `[dev-dependencies]` — the
//! relate-executor `test-hooks` precedent — never in a shipped build.

use relate_names::SmallName;

use super::{
    CallArgs, CallScope, Clause, Concurrency, DisjointBy, Expr, InTransactions, OnError,
    Projection, Query, SingleQuery, SubqueryOrigin, YieldItems,
};

/// The one `CALL { … }` constructor: both spellings of the clause —
/// plain and batched — build from here, so the clause's fields are
/// spelled once.
fn call_subquery(query: Query, in_transactions: Option<InTransactions>) -> Clause {
    Clause::CallSubquery {
        query: Box::new(query),
        optional: false,
        scope: CallScope::None,
        in_transactions,
        origin: crate::CallOrigin::Written,
    }
}

/// The one `SingleQuery` arm: the part-level constructor `body` and
/// `union_arms` build their parts from, so the arm's field set is
/// spelled once — the kit's one-constructor discipline, one level down
/// from `body`.
fn single(clauses: Vec<Clause>) -> SingleQuery {
    SingleQuery {
        value_defs: Vec::new(),
        clauses,
    }
}

/// A one-arm body of `clauses` — the fixture every body-descent test
/// builds its nesting shapes from.
pub fn body(clauses: Vec<Clause>) -> Query {
    Query {
        value_defs: Vec::new(),
        parts: vec![single(clauses)],
        union_all: Vec::new(),
        next: None,
        authored_alias_calls: Vec::new(),
    }
}

/// A concluding `RETURN` projecting `items` — the projecting concluding
/// clause; the empty case is the bare column-less `RETURN` (as
/// `when_clause` takes its varying payload, the one `Clause::Return`
/// field-set spelling serves every user).
pub fn return_clause(items: Vec<Projection>) -> Clause {
    Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order: Vec::new(),
        skip: None,
        limit: None,
    }
}

/// A concluding `CREATE` — the unit concluding clause.
pub fn create_clause() -> Clause {
    Clause::Create {
        patterns: Vec::new(),
        span: Default::default(),
    }
}

/// The one procedure-call constructor: both spellings — `YIELD` and
/// void — build from here, so the clause's fields are spelled once.
fn proc_call(name: &str, yield_items: YieldItems) -> Clause {
    Clause::Call {
        name: SmallName::from_name(name),
        args: CallArgs::Explicit(Vec::new()),
        yield_items,
        optional: false,
        where_clause: None,
        span: Default::default(),
    }
}

/// A procedure call `CALL db.labels() YIELD label` — the lone
/// unfiltered `YIELD` call a body may conclude in, leaving it unit.
pub fn proc_call_clause() -> Clause {
    proc_call(
        "db.labels",
        YieldItems::Named(vec![(SmallName::from_name("label"), None)]),
    )
}

/// A void procedure call `CALL db.awaitIndexes()` — no `YIELD` tail, the
/// call that seeds the next `NEXT` stage with one row as a write does.
pub fn void_proc_call_clause() -> Clause {
    proc_call("db.awaitIndexes", YieldItems::Default)
}

/// A `CALL { … }` over `query`, unbatched — the nesting clause the
/// verdicts descend through.
pub fn call_clause(query: Query) -> Clause {
    call_subquery(query, None)
}

/// A `CALL { … } IN TRANSACTIONS` over `query` — the batched nesting
/// clause, the executor verdict's one ruling the naming twin does not
/// share.
pub fn batched_call_clause(query: Query) -> Clause {
    call_subquery(
        query,
        Some(InTransactions {
            concurrency: Concurrency::Sequential,
            batch_size: None,
            on_error: OnError::Fail,
            report_status: None,
            disjoint: DisjointBy::Absent,
        }),
    )
}

/// A `NEXT`-chained body: a first stage whose one arm concludes in
/// `first_concluding`, chained to `last` — the shape the FINAL-stage
/// cursor tests judge (the first stage's answer never reaches the
/// verdict, in either direction). Built from [`body`], so the stage's
/// own field set is spelled there.
pub fn next_chain(first_concluding: Clause, last: Query) -> Query {
    let mut chain = body(vec![first_concluding]);
    chain.next = Some(Box::new(last));
    chain
}

/// A two-arm `UNION` stage: one arm concluding in `first`, one in
/// `second`, plain `UNION` joiner — the shape the any-arm fold tests
/// judge (on a validated body the arms agree; the kit spells the
/// representative-disagreement shape validation refuses). The second
/// arm extends [`body`]'s first through [`single`], the one arm
/// constructor.
pub fn union_arms(first: Clause, second: Clause) -> Query {
    let mut arms = body(vec![first]);
    arms.parts.push(single(vec![second]));
    arms.union_all = vec![false];
    arms
}

/// A `WHEN … THEN … / ELSE` over `branches` with an optional `ELSE`
/// body: every branch predicate is the constant `true` (the predicate
/// never reaches a verdict — only the bodies do).
pub fn when_clause(branches: Vec<Query>, else_query: Option<Query>) -> Clause {
    Clause::Conditional {
        branches: branches
            .into_iter()
            .map(|query| (Expr::Bool(true), query))
            .collect(),
        else_query: else_query.map(Box::new),
    }
}

/// An expression-`COUNT` subquery over a one-item `RETURN` projecting
/// `inner` — the scope-bearing expression shape the deep readers' tests
/// nest a read under (`COUNT { RETURN … }`), spelled once so the IR
/// walk's suite and a dependent's deep-read pins (the planner's
/// grouping walks) cannot drift apart.
pub fn count_subquery(inner: Expr) -> Expr {
    Expr::CountSubquery {
        query: body(vec![return_clause(vec![Projection {
            expr: inner,
            alias: Some(SmallName::from_name("xs")),
            source_text: None,
        }])]),
        origin: SubqueryOrigin::Subquery,
    }
}
