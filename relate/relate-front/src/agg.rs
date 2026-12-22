//! Function name aliases and aggregation helpers.
//!
//! The canonical aggregate function set (`AGGREGATES`) is owned by
//! `relate-ir` — the lowest layer that needs aggregation detection —
//! and re-exported here so every consumer shares one definition. This
//! module re-exports the one function-alias table's lookups (`alias`) on
//! top, and the boundary's authored-spelling collector lives in its own
//! module (`authored_calls`) beside them. Consumers: the front
//! validators (`validate`), the lowering rename in `lower.rs` (which
//! emits the display spelling), the planner, and the executor's
//! aggregation machinery / `SHOW FUNCTIONS` catalog.

pub use relate_ir::{
    classify_aggregate, AggregateArity, AggregateKind, AGGREGATES, SINGLE_INPUT_AGGREGATES,
};

use crate::ast::tree::{expr_contains, SubqueryDescent};
use relate_parser::{Expr, ExprKind, FunctionCallExpr, GroupBySpec, ReturnItem};

mod alias;
mod authored_calls;

pub use alias::{aggregate_aliases, canonical_agg_name, FunctionAlias};
pub(crate) use alias::{canonical_function_name, lowered_alias_name_of};
pub(crate) use authored_calls::collect_authored_alias_calls;

/// True when `name` (any casing, any accepted spelling) is an aggregate
/// function.
pub fn is_aggregate_name(name: &str) -> bool {
    aggregate_kind(name).is_some()
}

/// The kind of an aggregate name in any accepted spelling (alias and
/// case): the one canonicalization every aggregate question starts with
/// — the table's row match owns the fold — then the IR contracts' typed
/// classification, so a consumer that needs the aggregate's class, not
/// just membership, never re-spells the alias table.
pub fn aggregate_kind(name: &str) -> Option<AggregateKind> {
    classify_aggregate(canonical_agg_name(name))
}

/// The canonical collect test, alias-aware (`collect_list` included): one
/// predicate beside [`is_aggregate_name`] so the spelling never drifts —
/// the typed classification's Collect member, stated once.
pub(crate) fn is_collect_aggregate(name: &str) -> bool {
    aggregate_kind(name) == Some(AggregateKind::Collect)
}

/// Whether an expression contains an aggregation function call, through the
/// historical reach: function arguments, binary/unary/comparison operands,
/// parentheses and property values, plus the postfix base of a subscript or
/// slice. Aggregates inside list literals, CASE arms, IN operands,
/// comprehensions or dynamic keys are not "contained" (the consumers that
/// must look there keep their own traversal; see
/// [`crate::validate::aggregation`]).
pub(crate) fn contains_aggregation(expr: &Expr) -> bool {
    contains_where(expr, Reach::Historical, is_aggregation_node)
}

/// Whether an expression contains an aggregation function call anywhere in
/// its own scope — the [`Reach::Full`] traversal, so an aggregate nested in
/// an `IN` operand, a list/map literal, a `CASE` arm or a dynamic key is
/// found. Subquery- and pattern-bearing variants stay opaque (they open
/// their own aggregation scope). The non-aggregating-position rejections
/// use this: an aggregate anywhere in a comprehension projection is
/// invalid, wherever it is spelled.
pub(crate) fn contains_aggregation_anywhere(expr: &Expr) -> bool {
    contains_where(expr, Reach::Full, is_aggregation_node)
}

/// Whether an expression contains, anywhere in its own scope (the
/// [`Reach::Full`] traversal), an aggregating call whose argument count
/// its kind's arity contract refuses — the call's own arity rejection is
/// the reference's first answer, ahead of any operand typing around it.
pub(crate) fn contains_misshapen_aggregate(expr: &Expr) -> bool {
    contains_where(expr, Reach::Full, |node| match &node.kind {
        ExprKind::FunctionCall(call) => misshapen_aggregate(call).is_some(),
        _ => false,
    })
}

/// The kind of an aggregating call whose argument count its kind's arity
/// contract refuses, `None` for a well-formed aggregate or any other
/// call — the one statement of the arity-refusal predicate.
pub(crate) fn misshapen_aggregate(call: &FunctionCallExpr) -> Option<AggregateKind> {
    call.name
        .with_str(aggregate_kind)
        .filter(|kind| call.args.len() != kind.arity().required())
}

/// Whether an expression contains an aggregation function call other than
/// `collect()`/`collect_list()`, through the same reach as
/// [`contains_aggregation`].
///
/// Safe mode (LABS-680, ADR-0477) uses this for its unbounded-read rule:
/// `collect()` is an aggregate but buffers every row in memory, so it does
/// not bound a scan and must not exempt a `MATCH … RETURN collect(x)`
/// without a `LIMIT`. `count()`, `sum()`, and the rest reduce as they go
/// and do exempt.
pub(crate) fn contains_non_collect_aggregation(expr: &Expr) -> bool {
    contains_where(expr, Reach::Historical, |node| {
        is_aggregation_node(node)
            && !matches!(&node.kind, ExprKind::FunctionCall(fc) if fc.name.with_str(is_collect_aggregate))
    })
}

/// Whether an expression contains an aggregate whose *value* retains the
/// whole group (unbounded in memory) instead of reducing it to a scalar.
///
/// Safe mode (LABS-680, ADR-0477) applies its unbounded-read exemption per
/// projected item: a single `collect()` beside a reducing aggregate still
/// returns the whole store, so it must not ride the reducing aggregate's
/// exemption. `collect()`/`collect_list()` is the one such aggregate in the
/// canonical set; the percentile aggregates sort a scratch buffer but
/// return a scalar.
///
/// Uses the **full** reach ([`Reach::Full`]): a `collect()` nested in a list
/// literal, CASE arm or comprehension still buffers every row, so the rule
/// must find it there — the historical reach would miss it and let a sibling
/// reducing aggregate grant the exemption (a fail-open).
pub(crate) fn contains_unbounded_aggregate(expr: &Expr) -> bool {
    contains_where(expr, Reach::Full, |node| {
        is_aggregation_node(node)
            && matches!(&node.kind, ExprKind::FunctionCall(fc) if fc.name.with_str(is_collect_aggregate))
    })
}

/// Whether an expression contains a pattern comprehension: a whole-graph
/// read that carries no `MATCH` clause, so safe mode's bounded-read guardrail
/// must count it as a graph read (the full reach finds one nested in a larger
/// expression). A pattern *predicate* is a boolean per row and is not a read
/// of its own, so it does not count.
pub(crate) fn contains_pattern_comprehension(expr: &Expr) -> bool {
    contains_where(expr, Reach::Full, |node| {
        matches!(&node.kind, ExprKind::PatternComprehension(_))
    })
}

/// Whether a projection establishes the aggregating context by its own
/// shape: an aggregate item, or an explicit `GROUP BY` (which aggregates
/// even with no aggregate item). The planner's `agg::projection_aggregates`
/// additionally folds `DISTINCT` in; the front routes DISTINCT to its own
/// ORDER BY mode first, so this copy never sees it (ADR-0453).
pub(crate) fn projection_aggregates(items: &[ReturnItem], group_by: Option<&GroupBySpec>) -> bool {
    items.iter().any(|item| contains_aggregation(&item.expr)) || group_by.is_some()
}

/// Which child-descent a find-in-expression walk takes.
#[derive(Clone, Copy)]
enum Reach {
    /// The historical aggregation reach: function arguments, binary/unary/
    /// comparison operands, parentheses and property values, plus the
    /// postfix base of a subscript or slice. Stops at list literals, CASE
    /// arms, comprehensions and dynamic keys.
    Historical,
    /// Every expression child ([`walk_expr`]) — a nested `collect()` or
    /// pattern comprehension is found wherever it sits.
    Full,
}

/// The reach-selecting adapter over the shared find-in-expression walk
/// ([`expr_contains`]): the two reaches differ only in their edge filter.
fn contains_where(expr: &Expr, reach: Reach, admit: impl Fn(&Expr) -> bool) -> bool {
    match reach {
        Reach::Historical => {
            expr_contains(expr, historical_enter_child, admit, SubqueryDescent::Opaque)
        }
        Reach::Full => expr_contains(expr, |_, _| true, admit, SubqueryDescent::Opaque),
    }
}

/// Whether one expression node is an aggregation call (`count(*)` or an
/// aggregate function call). The aggregation predicates differ only in
/// reach, never in this node test.
fn is_aggregation_node(node: &Expr) -> bool {
    matches!(&node.kind, ExprKind::CountStar)
        || matches!(&node.kind, ExprKind::FunctionCall(fc) if fc.name.with_str(is_aggregate_name))
}

/// The two operand sides of an aggregation-transparent infix expression
/// (`Binary`, `Comparison`, `ChronologicalCompare`) — the single vocabulary
/// shared by [`agg_transparent_enter_child`] and ORDER BY mixed-side validation.
pub(crate) fn infix_sides(expr: &Expr) -> Option<(&Expr, &Expr)> {
    match &expr.kind {
        ExprKind::Binary(b) => Some((&b.left, &b.right)),
        ExprKind::Comparison(c) => Some((&c.left, &c.right)),
        ExprKind::ChronologicalCompare(c) => Some((&c.left, &c.right)),
        _ => None,
    }
}

/// The shared aggregation-transparent child-descent vocabulary: infix
/// operands ([`infix_sides`]), Unary/Paren inner expressions, Property
/// *values* (dynamic property keys excluded via
/// [`crate::ast::collect::lexical_identity_excluded`]), and StringInterp
/// embeds. Function-call arguments and subscript indices/bounds are *not*
/// part of this vocabulary; callers that also descend into calls and
/// subscript bases use [`historical_enter_child`].
pub(crate) fn agg_transparent_enter_child(parent: &Expr, child: &Expr) -> bool {
    if infix_sides(parent).is_some() {
        return true;
    }
    match &parent.kind {
        ExprKind::Unary(_) | ExprKind::Paren(_) => true,
        // A dynamic property key (`n[<expr>]`) is excluded by the crate's
        // canonical lexical-identity predicate; the value side stays visible.
        ExprKind::Property(_) => !crate::ast::collect::lexical_identity_excluded(parent, child),
        // String-interpolation embeds are full expressions and must be walked.
        ExprKind::StringInterp(_) => true,
        _ => false,
    }
}

/// The historical child-descent filter: the reach the aggregation predicates
/// have always had (see [`Reach::Historical`]), extending
/// [`agg_transparent_enter_child`] with function calls and subscript bases.
pub(crate) fn historical_enter_child(parent: &Expr, child: &Expr) -> bool {
    match &parent.kind {
        ExprKind::FunctionCall(_) => true,
        ExprKind::Subscript(s) => std::ptr::eq(child, &s.expr),
        _ => agg_transparent_enter_child(parent, child),
    }
}

#[cfg(test)]
mod tests {
    use super::alias::{lowered_alias_name, FUNCTION_ALIASES};
    use super::*;

    #[test]
    fn aliases_resolve_to_canonical_names() {
        assert_eq!(canonical_agg_name("percentile_cont"), "percentilecont");
        assert_eq!(canonical_agg_name("stddev_samp"), "stdev");
        assert_eq!(canonical_agg_name("collect_list"), "collect");
        assert_eq!(canonical_agg_name("count"), "count");
        assert_eq!(canonical_agg_name("abs"), "abs");
        assert_eq!(canonical_function_name("stddev_samp"), "stdev");
        assert_eq!(canonical_function_name("STDDEV_POP"), "stdevp");
        assert_eq!(canonical_function_name("path_length"), "length");
        assert_eq!(canonical_function_name("abs"), "abs");
    }

    /// `relate-core`'s static input table holds canonical names only: every
    /// `FUNCTION_ALIASES` spelling resolves through [`canonical_function_name`]
    /// in the front end (and lowers to its canonical display name before
    /// reaching the planner), so no alias row may be duplicated in the core
    /// table or drift out of sync with it.
    #[test]
    fn static_input_table_carries_no_alias_duplicates() {
        for a in FUNCTION_ALIASES {
            assert_eq!(canonical_function_name(a.spelling), a.canonical);
            assert_eq!(
                canonical_function_name(&a.spelling.to_ascii_uppercase()),
                a.canonical
            );
            assert!(
                relate_core::static_input_signature(a.spelling).is_none(),
                "alias {} must resolve through FUNCTION_ALIASES, not duplicate a row in relate-core::static_input_table",
                a.spelling
            );
        }
    }

    #[test]
    fn display_spellings_keep_cypher_casing() {
        assert_eq!(
            lowered_alias_name("percentile_cont"),
            Some("percentileCont")
        );
        assert_eq!(lowered_alias_name("stddev_pop"), Some("stDevP"));
        assert_eq!(lowered_alias_name("count"), None);
    }

    #[test]
    fn aggregate_name_detection_covers_every_spelling() {
        for name in [
            "count",
            "SUM",
            "stDev",
            "stdev",
            "stdevp",
            "stDevP",
            "percentileCont",
            "percentilecont",
            "percentile_disc",
            "collect_list",
        ] {
            assert!(is_aggregate_name(name), "{name} must be aggregate");
        }
        assert!(!is_aggregate_name("abs"));
    }

    #[test]
    fn aggregate_alias_targets_are_members_of_the_canonical_set() {
        // The alias table may only point at members of the canonical set
        // (re-exported from `relate-ir`), and each display spelling must
        // be exactly its canonical target re-cased.
        for a in aggregate_aliases() {
            let (alias, canonical, display) = (a.spelling, a.canonical, a.display);
            assert!(
                AGGREGATES.contains(&canonical),
                "alias {alias} targets {canonical}, which is not in the canonical set"
            );
            assert_eq!(
                display.to_lowercase(),
                canonical,
                "alias {alias} display spelling {display} drifted from {canonical}"
            );
            assert!(
                !AGGREGATES.contains(&alias),
                "alias {alias} collides with a canonical name"
            );
            assert!(is_aggregate_name(alias), "alias {alias} must match");
        }
    }

    #[test]
    fn the_aggregate_alias_rows_are_pinned() {
        // A mistyped canonical would silently reclassify a row as scalar
        // (the class is derived from `AGGREGATES` membership), so the
        // expected aggregate spellings are pinned here.
        let mut got: Vec<&str> = aggregate_aliases().map(|a| a.spelling).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            [
                "collect_list",
                "percentile_cont",
                "percentile_disc",
                "stddev_pop",
                "stddev_samp",
                "stdev_pop",
                "stdev_samp",
            ]
        );
    }

    #[test]
    fn alias_spellings_are_unique() {
        for a in FUNCTION_ALIASES {
            assert_eq!(
                FUNCTION_ALIASES
                    .iter()
                    .filter(|b| b.spelling == a.spelling)
                    .count(),
                1,
                "duplicate alias spelling {}",
                a.spelling
            );
        }
    }

    #[test]
    fn scalar_aliases_lower_to_their_canonical_name() {
        let mut scalars = 0;
        for a in FUNCTION_ALIASES
            .iter()
            .filter(|a| !AGGREGATES.contains(&a.canonical))
        {
            scalars += 1;
            assert_eq!(a.display, a.canonical, "scalar alias {}", a.spelling);
            assert_eq!(lowered_alias_name(a.spelling), Some(a.canonical));
            assert!(!is_aggregate_name(a.spelling));
        }
        assert!(scalars > 0);
    }

    /// The lowering boundary records every alias-resolved call's authored
    /// spelling on the statement's `Query` — one entry per call site, in
    /// statement order, authored casing preserved, nested bodies included
    /// — and nothing for a statement without an alias call, whatever
    /// non-alias spellings it names. The record is pure syntax (a scalar
    /// alias is recorded exactly like an aggregate one); which spelling is
    /// deprecated stays the executor registry's fact.
    #[test]
    fn the_boundary_records_authored_alias_call_spellings() {
        let record = |cypher: &str| -> Vec<String> {
            crate::parse_and_lower(cypher)
                .unwrap()
                .authored_alias_calls
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        assert_eq!(
            record("UNWIND [1.0] AS x RETURN stdev_pop(x)"),
            ["stdev_pop"]
        );
        assert_eq!(
            record("UNWIND [1.0] AS x RETURN STDEV_SAMP(x), stdev_pop(x) + 1"),
            ["STDEV_SAMP", "stdev_pop"]
        );
        // A nested body's occurrences ride the statement's own record.
        assert_eq!(
            record("UNWIND [1.0] AS x CALL () { RETURN stdev_pop(1) AS i } RETURN i"),
            ["stdev_pop"]
        );
        // Scalar aliases are recorded like aggregate ones: the record
        // never decides by category.
        assert_eq!(record("RETURN local_time('12:00:00') AS t"), ["local_time"]);
        // Canonical and display spellings are not alias rewrites; the
        // graduated GQL pair is — it is recorded like every other alias,
        // because the deprecation filter is the registry's, never the
        // collector's.
        assert_eq!(
            record("UNWIND [1.0] AS x RETURN stDevP(x), stDev(x), stddev_pop(x), stddev_samp(x)"),
            ["stddev_pop", "stddev_samp"]
        );
    }

    #[test]
    fn ir_and_front_matchers_recognize_exactly_the_canonical_set() {
        use std::collections::BTreeSet;
        // Set-equality guard between the ir-owned canonical set and the two
        // matchers built on it. Probe pool: every canonical name, every
        // alias spelling, mixed-case variants, and near-miss non-aggregates.
        let probes = [
            "count",
            "sum",
            "avg",
            "min",
            "max",
            "collect",
            "stdev",
            "stdevp",
            "percentilecont",
            "percentiledisc",
            "COUNT",
            "stDev",
            "stDevP",
            "percentileCont",
            "percentileDisc",
            "collect_list",
            "stdev_samp",
            "stddev_samp",
            "stdev_pop",
            "stddev_pop",
            "percentile_cont",
            "percentile_disc",
            "abs",
            "rand",
            "stdevx",
            "percentile",
            "percentiledis",
            "collects",
        ];
        let canonical: BTreeSet<&str> = AGGREGATES.iter().copied().collect();
        // Pin the exact membership, so perturbing the ir-owned definition
        // itself (not just a matcher built on it) fails this test.
        let expected: BTreeSet<&str> = [
            "avg",
            "collect",
            "count",
            "max",
            "min",
            "percentilecont",
            "percentiledisc",
            "stdev",
            "stdevp",
            "sum",
        ]
        .into_iter()
        .collect();
        assert_eq!(canonical, expected, "AGGREGATES membership changed");
        // The ir matcher recognizes exactly the canonical set — the CIP-128
        // alias spellings are a front-layer concern and must NOT match here.
        let ir_hits: BTreeSet<String> = probes
            .iter()
            .filter(|n| relate_ir::is_agg_fn(n))
            .map(|n| n.to_lowercase())
            .collect();
        assert_eq!(
            ir_hits,
            canonical.iter().map(|n| n.to_string()).collect(),
            "relate_ir::is_agg_fn drifted from the canonical set"
        );
        // The front matcher recognizes the canonical set plus the alias
        // spellings, resolving to exactly the canonical set.
        let front_hits: BTreeSet<String> = probes
            .iter()
            .filter(|n| is_aggregate_name(n))
            .map(|n| canonical_agg_name(&n.to_lowercase()).to_string())
            .collect();
        assert_eq!(
            front_hits,
            canonical.iter().map(|n| n.to_string()).collect(),
            "front matcher resolved to names outside the canonical set"
        );
    }
}
