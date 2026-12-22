//! `O(1)` CSR degree fast path for single-hop bound-anchor `COUNT { ... }`
//! subqueries (ADR-0739).
//!
//! Owns the subquery-body admission and outer-binding classification on the
//! evaluator side and delegates the graph-level homogeneity proof and CSR
//! degree read to [`ProvenHop::try_one_hop_degree`].

use relate_core::{NodeId, Result, Value};
use relate_ir::{Direction, NodePattern, Query, RelPattern};

use super::catalog::count_value;
use super::degree_count::ProvenHop;
use super::shortcut_common::match_row_preserving_return_pattern;
use super::subquery_eval::SubqueryImports;
use crate::overlay::ExecGraph;

/// Classified outer anchor binding for an admitted one-hop `COUNT` subquery.
enum Anchor {
    Null,
    Node(NodeId),
}

/// Admitted single-hop bound-anchor shape for a `COUNT { ... }` subquery:
/// the classified outer anchor, the traversed relationship pattern and
/// direction from the anchor, and the opposite target endpoint pattern.
struct OneHopDegreeShape<'a> {
    anchor: Anchor,
    rel: &'a RelPattern,
    dir: Direction,
    target: &'a NodePattern,
}

/// Admit a single-hop bound-anchor `COUNT` body and classify its outer anchor
/// binding once from `imports` (declining non-node bindings before any graph
/// proof runs).
fn admit_one_hop_degree<'a>(
    query: &'a Query,
    imports: &SubqueryImports,
) -> Option<OneHopDegreeShape<'a>> {
    if !query.is_single_flat_part() {
        return None;
    }
    let path = match_row_preserving_return_pattern(&query.parts[0].clauses)?;
    if path.is_shortest_path_function || path.nodes.len() != 2 || path.rels.len() != 1 {
        return None;
    }
    if path.path_names().any(|var| imports.get(var).is_some()) {
        return None;
    }
    let rel = &path.rels[0];
    if rel
        .variable
        .as_ref()
        .is_some_and(|var| imports.get(var).is_some())
    {
        return None;
    }

    let left = &path.nodes[0];
    let right = &path.nodes[1];
    let left_val = left.variable.as_ref().and_then(|var| imports.get(var));
    let right_val = right.variable.as_ref().and_then(|var| imports.get(var));
    let (anchor_pat, anchor_val, target, dir) = match (left_val, right_val) {
        (Some(val), None) => (left, val, right, rel.direction),
        (None, Some(val)) => (right, val, left, rel.direction.flip()),
        _ => return None,
    };
    if !anchor_pat.is_unconstrained() {
        return None;
    }
    let anchor = match anchor_val {
        Value::Null => Anchor::Null,
        Value::Node(node) => Anchor::Node(node.id),
        _ => return None,
    };
    Some(OneHopDegreeShape {
        anchor,
        rel,
        dir,
        target,
    })
}

/// `O(1)` CSR degree fast path for a single-hop bound-anchor `COUNT { ... }`
/// subquery (e.g. `COUNT { MATCH (n)-[r:E]->() }` or `COUNT { (n)-[:E]->(:N) }`,
/// including the form produced by `optional_degree_count` for `OPTIONAL MATCH`
/// degree histograms).
///
/// Returns `Ok(None)` whenever any precondition or consistency check declines,
/// falling through to the general evaluator.
pub(super) fn try_eval_one_hop_degree(
    graph: &ExecGraph<'_>,
    imports: &SubqueryImports,
    query: &Query,
) -> Result<Option<Value>> {
    let Some(shape) = admit_one_hop_degree(query, imports) else {
        return Ok(None);
    };
    let anchor_id = match shape.anchor {
        Anchor::Null => {
            graph.cancel_tick()?;
            return Ok(Some(count_value(0)));
        }
        Anchor::Node(id) => id,
    };
    let Some(degree) =
        ProvenHop::try_one_hop_degree(graph, anchor_id, shape.rel, shape.dir, shape.target)?
    else {
        return Ok(None);
    };
    Ok(Some(count_value(degree)))
}
