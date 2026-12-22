//! Executor-side expression raise-safety predicates that inspect runtime rows
//! or executor-specific pattern shapes. Pure IR safety classifiers live in
//! `relate_ir` so the planner and executor share one canonical definition.

use std::collections::BTreeMap;

use relate_core::Value;
use relate_ir::{
    id_call_variable, is_literal_expr, property_root_variable, where_cannot_fail, Expr, PathPattern,
};
use relate_names::SmallName;

use crate::overlay::ExecGraph;
use crate::row::Row;

/// The one eligibility test for stopping a node scan early: the clause is a
/// single bare node pattern binding `var`, and its `WHERE` (clause or inline),
/// if any, cannot raise on a row past the page. The ladder reads it to route
/// the clause to the walker, and the walker's stop reads it again, so a clause
/// the walker runs for another reason never stops over a filter that could
/// raise.
pub(crate) fn is_bare_node_scan_of(
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    var: &SmallName,
    params: &BTreeMap<String, Value>,
) -> bool {
    let [path] = patterns else {
        return false;
    };
    let Some(node) = super::one_path::single_node_classic_shape(path) else {
        return false;
    };
    node.variable.as_ref() == Some(var)
        && node.properties.is_none()
        && [node.where_clause.as_ref(), where_clause]
            .into_iter()
            .flatten()
            .all(|predicate| where_cannot_fail(predicate, var, params))
}

/// Whether evaluating `expr` against `row` cannot raise: a literal, a bound
/// variable, a property read of a node, relationship, map or null, or `id()`
/// of a node, relationship or null. The one list the key-before-projection
/// path trusts to skip an expression on a row it rejects.
pub(crate) fn cannot_fail_on(expr: &Expr, row: &Row, graph: &ExecGraph<'_>) -> bool {
    // A property read raises on an entity deleted earlier in the statement, so
    // a bound node or relationship must still exist.
    let readable = |value: Option<&Value>| match value {
        Some(Value::Node(node)) => graph.node_exists(node.id),
        Some(Value::Relationship(rel)) => graph.rel_exists(rel.id),
        Some(Value::Map(_) | Value::Null) => true,
        _ => false,
    };
    if is_literal_expr(expr) {
        return true;
    }
    match expr {
        Expr::Variable(name) => row.get_name(name).is_some(),
        Expr::Property { .. } => {
            property_root_variable(expr).is_some_and(|name| readable(row.get_name(name)))
        }
        Expr::Function { .. } => id_call_variable(expr).is_some_and(|arg| {
            matches!(
                row.get_name(arg),
                Some(Value::Node(_) | Value::Relationship(_) | Value::Null)
            )
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use relate_front::parse_and_lower;
    use relate_ir::{BindingKinds, Clause};

    use super::*;

    /// Whether the lone `MATCH` of `cypher` is a bare node scan of `n` the
    /// walker may stop early.
    fn stoppable(cypher: &str) -> bool {
        let query = parse_and_lower(cypher).unwrap();
        let Clause::Match {
            patterns,
            where_clause,
            ..
        } = &query.parts[0].clauses[0]
        else {
            panic!("the first clause is a MATCH");
        };
        is_bare_node_scan_of(
            patterns,
            where_clause.as_ref(),
            &SmallName::from("n"),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn a_bare_scan_with_a_comparison_filter_may_stop() {
        assert!(stoppable("MATCH (n:N) RETURN n"));
        assert!(stoppable("MATCH (n:N) WHERE n.k > 3 AND n.k <> 9 RETURN n"));
    }

    #[test]
    fn a_filter_that_can_raise_never_stops_the_scan() {
        assert!(!stoppable("MATCH (n:N) WHERE 1 / (n.k - 1) > 0 RETURN n"));
        assert!(!stoppable("MATCH (n:N) WHERE n.k + 1 > 3 RETURN n"));
    }

    #[test]
    fn an_element_pattern_where_obeys_the_same_raise_safety() {
        // Single-node inline WHERE routes through the classic walker (REL8-3014),
        // so a raise-free inline predicate may stop while a fallible one cannot.
        assert!(stoppable("MATCH (n:N WHERE n.k > 3) RETURN n"));
        assert!(!stoppable("MATCH (n:N WHERE 1 / (n.k - 1) > 0) RETURN n"));
    }

    #[test]
    fn a_pattern_beyond_one_bare_node_never_stops_the_scan() {
        assert!(!stoppable("MATCH (n:N {k: 1}) RETURN n"));
        assert!(!stoppable("MATCH (n:N), (m:M) RETURN n"));
        assert!(!stoppable("MATCH (n:N)-[]->(m) RETURN n"));
        assert!(!stoppable("MATCH p = (n:N) RETURN n"));
    }

    /// REL8-2951: the bound-name safety grammar — the projections the
    /// EXISTS probe's trailing-`RETURN` decode may skip evaluating,
    /// because evaluating them cannot raise on any row the body's own
    /// patterns bind: a literal, a bound parameter, a variable, or a
    /// single-hop property of a name the caller's exempt set carries
    /// (a map-like binding only — the set's own walk lives in the
    /// probe). A deeper chain declines — its root being a seek
    /// constant proves constancy, not map-likeness (`b.id.name` reads
    /// `.name` over the store's integer, `$p.id` reads `.id` over a
    /// scalar) — and a property read of any other name (an outer name
    /// whose entity may have been deleted), arithmetic, functions and
    /// subscripts decline too, so those returns keep the engine path
    /// that performs the evaluation.
    #[test]
    fn the_bound_name_safety_grammar() {
        let params = BTreeMap::from([("p".to_string(), Value::Int(1))]);
        let safe = |cypher: &str| {
            let query = parse_and_lower(cypher).unwrap();
            let Clause::Match { patterns, .. } = &query.parts[0].clauses[0] else {
                panic!("{cypher}: the statement starts with a MATCH");
            };
            let Clause::Return { items, .. } = query.parts[0].clauses.last().unwrap() else {
                panic!("{cypher}: the statement ends in a RETURN");
            };
            BindingKinds::from_patterns(patterns).projection_cannot_raise(items, &params)
        };
        assert!(safe("MATCH (b) RETURN 1"));
        assert!(safe("MATCH (b) RETURN $p"));
        assert!(safe("MATCH (b) RETURN b"));
        assert!(safe("MATCH (b) RETURN b.id"));
        assert!(safe("MATCH (b) RETURN date('1990-01-01')"));
        assert!(safe("MATCH (b)-[r:R]->(c) RETURN r.id"));
        assert!(!safe("MATCH (b) RETURN b.id.name"));
        assert!(!safe("MATCH (b) RETURN $p.id"));
        assert!(!safe("MATCH (b) RETURN $missing"));
        assert!(!safe("MATCH (b)-[r*1..2]->(c) RETURN r.id"));
        assert!(!safe("MATCH (b) RETURN b.id + 1"));
        assert!(!safe("MATCH (b) RETURN size(b.tags)"));
        assert!(!safe("MATCH (b) RETURN b.tags[0]"));
    }
}
