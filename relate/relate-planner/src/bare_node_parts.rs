//! A bare node part of a comma-separated `MATCH` that a relationship part
//! reuses is that node's constraint, not a pattern of its own.
//!
//! `MATCH (f:Person), (f)-[:FOLLOWS]->(p:Person)` and
//! `MATCH (f:Person)-[:FOLLOWS]->(p:Person)` bind the same rows: the
//! bare `(f:Person)` only restricts the node the second part names `f`.
//! Left as two patterns the clause plans as a two-pattern join (a
//! `Walker`, or a hash join the cost model may not pick) and the
//! aggregate path fold declines it; absorbed into the relationship part
//! it is one pattern, so every rung that serves the single-pattern
//! spelling serves it too — no new operator.
//!
//! The same holds across two consecutive plain `MATCH` clauses:
//! `MATCH (f:Person) MATCH (f)-[:FOLLOWS]->(p:Person)` is the single
//! pattern too. Relationship uniqueness is per clause and the leading
//! clause holds no relationship, so merging changes no row; the leading
//! clause must be exactly one bare node with no `WHERE`, no `SEARCH` and
//! no index or join hint, and the clause after it must be a plain
//! `MATCH` whose relationship part reuses the node.
//!
//! The absorbed node merges by [`NodePattern::merged_with`] (labels
//! union, one property map). A part is left alone when:
//! - its variable is not reused by a relationship part — an unshared bare
//!   node is a cross product and stays one;
//! - either node carries an inline `WHERE`, or both carry a property map
//!   (the merge is not one node pattern);
//! - a leading single-node `MATCH` carries constraints not proven raise-free
//!   (dynamic label or fallible property-map value), so merging into the next
//!   `MATCH` cannot suppress an error before the second pattern matches;
//! - the part binds a path value, or the clause is `OPTIONAL`, carries a
//!   `SEARCH`, or the target holds a quantified group, a path mode or
//!   selector, or a shortest-path function.

use relate_ir::{Clause, NodePattern, PathPattern};

/// Absorb every bare node part of each plain `MATCH` in `clauses` into the
/// relationship part that reuses its variable, then every single-node
/// `MATCH` into the plain `MATCH` right after it that reuses the node.
pub(crate) fn absorb_bare_node_parts(clauses: &mut Vec<Clause>) {
    for clause in clauses.iter_mut() {
        if let Clause::Match {
            optional: false,
            patterns,
            search: None,
            ..
        } = clause
        {
            while absorb_one(patterns) {}
        }
    }
    let mut at = 0;
    while at + 1 < clauses.len() {
        if absorb_leading_match(clauses, at) {
            clauses.remove(at);
            // The clause before `at` is now adjacent to the merged one
            // (`MATCH (a) MATCH (b) MATCH (a)-[:R]->(b)` folds to one
            // pattern in two merges), so re-examine that pair.
            at = at.saturating_sub(1);
        } else {
            at += 1;
        }
    }
}

/// Merge the single bare node of the `MATCH` at `at` into the plain
/// `MATCH` after it; whether it was absorbed (the caller drops the clause).
fn absorb_leading_match(clauses: &mut [Clause], at: usize) -> bool {
    let Clause::Match {
        optional: false,
        patterns,
        where_clause: None,
        using_index,
        using_join,
        search: None,
        ..
    } = &clauses[at]
    else {
        return false;
    };
    let ([pattern], true, true) = (
        patterns.as_slice(),
        using_index.is_empty(),
        using_join.is_empty(),
    ) else {
        return false;
    };
    let Some(bare) = bare_node(pattern).cloned() else {
        return false;
    };
    if !relate_ir::bare_node_constraints_cannot_raise(&bare) {
        return false;
    }
    let Clause::Match {
        optional: false,
        patterns: target,
        search: None,
        ..
    } = &mut clauses[at + 1]
    else {
        return false;
    };
    merge_into_target(target, &bare)
}

/// The bare part's single node, when `pattern` is a plain bare node with a
/// variable.
fn bare_node(pattern: &PathPattern) -> Option<&NodePattern> {
    let [node] = pattern.nodes.as_slice() else {
        return None;
    };
    let plain = pattern.rels.is_empty()
        && !pattern.has_path_name()
        && !pattern.is_shortest_path_function
        && pattern.has_compact_alternating_elements();
    (plain && node.variable.is_some()).then_some(node)
}

/// Whether `pattern` is a relationship part a node can be merged into: the
/// compact and lossless views correspond one to one and nothing path-level
/// rides on it.
fn absorbs_into(pattern: &PathPattern) -> bool {
    !pattern.rels.is_empty()
        && !pattern.is_shortest_path_function
        && pattern.has_compact_alternating_elements()
}

/// Merge `bare` into the first relationship part that reuses its variable
/// and takes the merge; whether it was merged. A bare node holds no
/// relationship, so [`absorbs_into`] never selects the bare part itself.
fn merge_into_target(patterns: &mut [PathPattern], bare: &NodePattern) -> bool {
    for target in patterns.iter_mut() {
        if !absorbs_into(target) {
            continue;
        }
        let Some(node_at) = target
            .nodes
            .iter()
            .position(|n| n.variable == bare.variable)
        else {
            continue;
        };
        let Some(merged) = target.nodes[node_at].merged_with(bare) else {
            continue;
        };
        target.replace_node(node_at, merged);
        return true;
    }
    false
}

/// Merge the first absorbable bare part into its target and drop it;
/// whether one was absorbed.
fn absorb_one(patterns: &mut Vec<PathPattern>) -> bool {
    for bare_at in 0..patterns.len() {
        let Some(bare) = bare_node(&patterns[bare_at]).cloned() else {
            continue;
        };
        if merge_into_target(patterns, &bare) {
            patterns.remove(bare_at);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use relate_ir::Clause;

    /// The clauses of a planned one-part statement: the one place the
    /// single-part invariant and its failure text live.
    fn planned_clauses(query: &str) -> Vec<Clause> {
        let plan = crate::plan_of(query);
        let [part] = plan.parts.as_slice() else {
            panic!("expected one part");
        };
        part.clauses.clone()
    }

    /// The pattern list of the first `MATCH` of a planned statement.
    fn first_match_patterns(query: &str) -> Vec<relate_ir::PathPattern> {
        planned_clauses(query)
            .into_iter()
            .find_map(|c| match c {
                Clause::Match { patterns, .. } => Some(patterns),
                _ => None,
            })
            .expect("no MATCH")
    }

    /// Each pattern of the first `MATCH` as its node variables (an
    /// anonymous node as `""`).
    fn parts(query: &str) -> Vec<Vec<String>> {
        node_vars(&first_match_patterns(query))
    }

    /// Each pattern as its node variables (an anonymous node as `""`).
    fn node_vars(patterns: &[relate_ir::PathPattern]) -> Vec<Vec<String>> {
        patterns
            .iter()
            .map(|p| {
                p.nodes
                    .iter()
                    .map(|n| n.variable.as_ref().map_or(String::new(), |v| v.to_string()))
                    .collect()
            })
            .collect()
    }

    fn labels_of(query: &str, var: &str) -> Vec<String> {
        first_match_patterns(query)
            .iter()
            .flat_map(|p| p.nodes.iter())
            .find(|n| n.variable.as_ref().is_some_and(|v| v == var))
            .map(|n| n.labels.iter().map(|(l, _)| l.to_string()).collect())
            .expect("the node")
    }

    #[test]
    fn a_bare_node_before_its_relationship_part_is_absorbed() {
        let q = "MATCH (f:Person), (f)-[:R]->(p:Person) RETURN count(f)";
        assert_eq!(parts(q), [["f", "p"]]);
        assert_eq!(labels_of(q, "f"), ["Person"]);
    }

    #[test]
    fn a_bare_node_the_relationship_part_ends_on_is_absorbed() {
        let q = "MATCH (p:Person), (f:Person)-[:R]->(p) RETURN count(f)";
        assert_eq!(parts(q), [["f", "p"]]);
        assert_eq!(labels_of(q, "p"), ["Person"]);
    }

    #[test]
    fn two_bare_nodes_and_a_relationship_part_become_one_pattern() {
        let q = "MATCH (f:Person), (p:Person), (f)-[:R]->(p) RETURN count(f)";
        assert_eq!(parts(q), [["f", "p"]]);
        assert_eq!(labels_of(q, "f"), ["Person"]);
        assert_eq!(labels_of(q, "p"), ["Person"]);
    }

    #[test]
    fn labels_union_on_the_absorbing_node() {
        let q = "MATCH (f:A), (f:B)-[:R]->(p) RETURN count(f)";
        assert_eq!(parts(q), [["f", "p"]]);
        assert_eq!(labels_of(q, "f"), ["B", "A"]);
    }

    #[test]
    fn an_unshared_bare_node_stays_a_cross_product() {
        assert_eq!(
            parts("MATCH (x:Person), (a)-[:R]->(b) RETURN count(*)"),
            [vec!["x"], vec!["a", "b"]]
        );
    }

    #[test]
    fn two_property_maps_decline_the_merge() {
        assert_eq!(
            parts("MATCH (f {id: 1}), (f {id: 1})-[:R]->(p) RETURN count(*)"),
            [vec!["f"], vec!["f", "p"]]
        );
    }

    #[test]
    fn an_inline_where_declines_the_merge() {
        assert_eq!(
            parts("MATCH (f:A WHERE f.x > 1), (f)-[:R]->(p) RETURN count(*)"),
            [vec!["f"], vec!["f", "p"]]
        );
    }

    #[test]
    fn a_named_path_part_is_not_absorbed() {
        assert_eq!(
            parts("MATCH q = (f:A), (f)-[:R]->(p) RETURN count(*)"),
            [vec!["f"], vec!["f", "p"]]
        );
    }

    #[test]
    fn an_optional_match_is_left_whole() {
        let plan = crate::plan_of("OPTIONAL MATCH (f:A), (f)-[:R]->(p) RETURN count(*)");
        let Some(Clause::Match { patterns, .. }) = plan.parts[0].clauses.first() else {
            panic!("no MATCH");
        };
        assert_eq!(patterns.len(), 2);
    }

    #[test]
    fn a_quantified_target_is_not_absorbed_into() {
        assert_eq!(
            parts("MATCH (f:A), (f) ((a)-[:R]->(b))+ (p) RETURN count(*)").len(),
            2
        );
    }
    /// The `MATCH` clauses of a planned statement's first part, as
    /// `(pattern node variables, has a WHERE)`.
    fn match_clauses(query: &str) -> Vec<(Vec<Vec<String>>, bool)> {
        planned_clauses(query)
            .iter()
            .filter_map(|c| match c {
                Clause::Match {
                    patterns,
                    where_clause,
                    ..
                } => Some((node_vars(patterns), where_clause.is_some())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_leading_single_node_match_is_absorbed_into_the_next_match() {
        let q = "MATCH (f:Person) MATCH (f)-[:R]->(p:Person) RETURN count(f)";
        assert_eq!(
            match_clauses(q),
            [(vec![vec!["f".to_string(), "p".to_string()]], false)]
        );
        assert_eq!(labels_of(q, "f"), ["Person"]);
    }

    #[test]
    fn the_node_the_next_match_ends_on_is_absorbed_too() {
        let q = "MATCH (p:Person) MATCH (f:Person)-[:R]->(p) RETURN count(f)";
        assert_eq!(match_clauses(q).len(), 1);
        assert_eq!(labels_of(q, "p"), ["Person"]);
    }

    #[test]
    fn the_next_match_keeps_its_where() {
        let q = "MATCH (f:Person) MATCH (f)-[:R]->(p) WHERE p.x > 1 RETURN count(f)";
        assert_eq!(
            match_clauses(q),
            [(vec![vec!["f".to_string(), "p".to_string()]], true)]
        );
    }

    #[test]
    fn the_leading_match_is_left_whole_unless_it_is_one_plain_bare_node() {
        for q in [
            // a WHERE on the leading clause
            "MATCH (f:Person) WHERE f.x > 1 MATCH (f)-[:R]->(p) RETURN count(f)",
            // an inline WHERE on its node
            "MATCH (f:Person WHERE f.x > 1) MATCH (f)-[:R]->(p) RETURN count(f)",
            // a relationship in the leading clause
            "MATCH (f:Person)-[:S]->(g) MATCH (f)-[:R]->(p) RETURN count(f)",
            // two patterns in the leading clause
            "MATCH (f:Person), (g:Person) MATCH (f)-[:R]->(p) RETURN count(f)",
            // a node the next clause does not reuse
            "MATCH (x:Person) MATCH (f)-[:R]->(p) RETURN count(f)",
            // a named path
            "MATCH q = (f:Person) MATCH (f)-[:R]->(p) RETURN count(f)",
            // two property maps: the merge is not one node pattern
            "MATCH (f {id: 1}) MATCH (f {id: 1})-[:R]->(p) RETURN count(f)",
        ] {
            assert_eq!(match_clauses(q).len(), 2, "{q}");
        }
    }

    #[test]
    fn an_optional_or_searching_next_match_is_not_a_target() {
        assert_eq!(
            match_clauses("MATCH (f:Person) OPTIONAL MATCH (f)-[:R]->(p) RETURN count(f)").len(),
            2
        );
        assert_eq!(
            match_clauses("OPTIONAL MATCH (f:Person) MATCH (f)-[:R]->(p) RETURN count(f)").len(),
            2
        );
    }

    #[test]
    fn a_clause_between_the_two_matches_stops_the_merge() {
        assert_eq!(
            match_clauses("MATCH (f:Person) WITH f MATCH (f)-[:R]->(p) RETURN count(f)").len(),
            2
        );
    }
    #[test]
    fn a_chain_of_bare_matches_folds_to_one_pattern() {
        // The leading node merges only after the second bare node has
        // merged into the relationship part, so the earlier pair is
        // re-examined after a removal.
        let q = "MATCH (a:Person) MATCH (b:Person) MATCH (a)-[:R]->(b) RETURN count(*)";
        assert_eq!(match_clauses(q).len(), 1);
        assert_eq!(parts(q), [["a", "b"]]);
        assert_eq!(labels_of(q, "a"), ["Person"]);
        assert_eq!(labels_of(q, "b"), ["Person"]);
    }

    #[test]
    fn declines_absorption_when_leading_bare_node_has_fallible_property_expr() {
        let q = "MATCH (a:A {k: 1 / 0}) MATCH (a)-[:R]->(b:B) RETURN b";
        assert_eq!(
            match_clauses(q).len(),
            2,
            "fallible inline property must keep the leading MATCH separate"
        );
    }
}
