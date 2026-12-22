//! Nested expression-subquery bodies and the outer-name walk (REL8-3925):
//! each body is walked once, however deep the nesting.

use super::*;
use crate::{body_descent_fixtures::body, BinaryOp, SubqueryOrigin};

#[derive(Clone, Copy)]
enum Kind {
    Exists,
    Count,
    Collect,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Exists, Kind::Count, Kind::Collect];
}

fn wrap(kind: Kind, query: Query) -> Expr {
    let origin = SubqueryOrigin::Subquery;
    match kind {
        Kind::Exists => Expr::ExistsSubquery { query, origin },
        Kind::Count => Expr::CountSubquery { query, origin },
        Kind::Collect => Expr::CollectSubquery { query, origin },
    }
}

fn use_expr(graph: Expr) -> Clause {
    Clause::Use { graph }
}

/// `depth` subquery levels around an innermost body reading `leaf`.
fn nested(depth: usize, kind: Kind, leaf: &str) -> Query {
    let mut q = body(vec![use_expr(Expr::Variable(leaf.into()))]);
    for _ in 0..depth {
        q = body(vec![use_expr(wrap(kind, q))]);
    }
    q
}

fn names(q: &Query) -> BTreeSet<SmallName> {
    let mut out = BTreeSet::new();
    exists_outer_vars(q, &mut out);
    out
}

/// The production sink, counting the clauses it is shown: every level of
/// [`nested`] holds exactly one clause, so the count is the number of
/// body walks (no wall clock, no hook in the production walk).
#[derive(Default)]
struct CountingSink {
    inner: OuterNameSink,
    clauses: usize,
}

impl<'a> ClauseVisitor<'a> for CountingSink {
    fn on_clause(&mut self, clause: &'a Clause, nested: bool) -> ControlFlow<()> {
        self.clauses += 1;
        self.inner.on_clause(clause, nested)
    }

    fn on_expr(&mut self, expr: &'a Expr, role: ExprRole) -> ControlFlow<()> {
        self.inner.on_expr(expr, role)
    }
}

#[test]
fn each_nested_body_is_walked_once_at_any_depth() {
    for kind in Kind::ALL {
        let q = nested(100, kind, "x");
        let mut sink = CountingSink::default();
        let _ = walk_query_at(&q, false, &mut sink);
        // The outer clause plus one per level: linear, where the doubling
        // walk made 2^100 visits.
        assert_eq!(sink.clauses, 101);
        assert_eq!(sink.inner.mentioned.len(), 1);
        assert!(sink.inner.mentioned.contains(&SmallName::from("x")));
    }
}

/// The pre-fix collection, kept as the oracle: `on_expr` reads each
/// expression through the whole-expression policy, which walks a subquery
/// body itself while the clause descent walks it again. Exponential in
/// depth, so the corpus below stays shallow.
#[derive(Default)]
struct OldSink(OuterNameSink);

impl<'a> ClauseVisitor<'a> for OldSink {
    fn on_clause(&mut self, clause: &'a Clause, nested: bool) -> ControlFlow<()> {
        self.0.on_clause(clause, nested)
    }

    fn on_expr(&mut self, expr: &'a Expr, role: ExprRole) -> ControlFlow<()> {
        if matches!(role, ExprRole::Read) {
            expr_var_names(expr, &mut self.0.mentioned);
        }
        ControlFlow::Continue(())
    }
}

/// The next value below `m` of a fixed linear-congruential stream.
fn next(seed: &mut u64, m: u64) -> usize {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    ((*seed >> 33) % m) as usize
}

/// A deterministic expression mix of subquery kinds, correlated and
/// uncorrelated variables, and sibling operands.
fn generated(seed: &mut u64, depth: usize) -> Expr {
    let var = |n: usize| Expr::Variable(["a", "b", "c", "d"][n].into());
    if depth == 0 {
        return var(next(seed, 4));
    }
    let kind = Kind::ALL[next(seed, 3)];
    let inner = generated(seed, depth - 1);
    let mut clauses = vec![use_expr(inner)];
    if next(seed, 2) == 0 {
        clauses.push(use_expr(var(next(seed, 4))));
    }
    let sub = wrap(kind, body(clauses));
    if next(seed, 2) == 0 {
        Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(sub),
            right: Box::new(generated(seed, depth - 1)),
        }
    } else {
        sub
    }
}

#[test]
fn the_single_walk_collects_the_names_the_doubling_walk_did() {
    let mut seed = 0x5eed_u64;
    for case in 0..200 {
        let depth = 1 + case % 6;
        let q = body(vec![use_expr(generated(&mut seed, depth))]);
        let mut old = OldSink::default();
        let _ = walk_query_at(&q, false, &mut old);
        assert_eq!(names(&q), old.0.mentioned, "case {case}");
    }
}
