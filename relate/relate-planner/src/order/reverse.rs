use std::collections::HashSet;

use relate_ir::{NodePattern, PathPattern, PatternElement, QuantifiedPathPattern, RelPattern};

use super::{seed_on_rel_start, Bound, Hop};

/// The implicit variable-length relationship of a reversible quantified group
/// (no subpath variable, no group-level `WHERE`, alternating `[Node, Rel, Node,
/// ...]` with no named interior variables, properties, or rel `WHERE`). Covers
/// every unnamed var-length (`-[:R*m..n]->`) and postfixed quantifier
/// (`-[:R]->{m,n}`) as well as unnamed parenthesized groups.
fn reversible_var_length_rel(qpp: &QuantifiedPathPattern) -> Option<&RelPattern> {
    qpp.implicit_var_length_rel()
        .filter(|r| r.variable.is_none() && r.properties.is_none() && r.where_clause.is_none())
}

/// Whether `path` is a reversible `elements`-backed chain of alternating
/// `[Node, Rel | Quantified, Node, ...]` (at least one hop, no path-level GPM
/// features, no named variable-length relationships, and every quantified group
/// reducible to an unnamed implicit variable-length relationship).
///
/// Covers both lone quantified segments (`(a)-[:R*0..3]->(b)`) and multi-step
/// mixed fixed + variable-length chains
/// (`(p:Product)-[:HAS_INGREDIENT]->(:Ingredient)-[:IS_A*0..3]->(i)`).
pub(super) fn has_reversible_quantified_elements(path: &PathPattern) -> bool {
    if path.has_path_level_gpm() || path.elements.len() < 3 || path.elements.len().is_multiple_of(2)
    {
        return false;
    }
    if !path.nodes.is_empty()
        && (path.elements.len() != path.nodes.len() + path.rels.len()
            || path.has_named_var_length_rel())
    {
        return false;
    }
    path.elements.iter().enumerate().all(|(i, el)| {
        if i % 2 == 0 {
            matches!(el, PatternElement::Node(_))
        } else {
            match el {
                PatternElement::Relationship(rel) => !rel.names_var_length(),
                PatternElement::Quantified(qpp) => reversible_var_length_rel(qpp).is_some(),
                PatternElement::Node(_) => false,
            }
        }
    })
}

/// The first and last node patterns of `path`, reading the compact `nodes`
/// view when populated and falling back to `boundary_nodes()` for
/// `elements`-only (quantified) patterns.
pub(super) fn path_endpoints(path: &PathPattern) -> Option<(&NodePattern, &NodePattern)> {
    if !path.nodes.is_empty() {
        path.nodes.first().zip(path.nodes.last())
    } else {
        path.boundary_nodes()
    }
}

/// Named paths, named variable-length relationships, path-level GPM
/// features (selectors, path modes, path-level `WHERE`), and quantified
/// groups with named interior variables stay in written order (TCK Match9).
/// Fixed-length patterns (including inline `WHERE`) and unnamed quantified
/// / var-length chains are eligible for reversal (`reversal_safe` guards
/// cross-variable inline predicates, and `reverse_path` flips both views).
fn orientation_locked(path: &PathPattern) -> bool {
    if path.has_path_name() || relate_ir::path_defers_qpp_predicates(path) {
        return true;
    }
    let compact_reversible = path.has_compact_alternating_elements()
        && path.nodes.len() >= 2
        && !path.has_named_var_length_rel();
    !(compact_reversible || has_reversible_quantified_elements(path))
}

/// True when `path` may be reversed without changing query semantics or
/// element-predicate evaluation order under `bound`.
pub fn can_reverse_path(path: &PathPattern, bound: Bound<'_>) -> bool {
    !orientation_locked(path) && reversal_safe(path, bound)
}

/// Collect all variable names referenced by inline predicates on `path`
/// (node/relationship property maps, inline `WHERE` clauses, dynamic label/type
/// expressions, quantified group `WHERE` clauses, and path-level `WHERE`),
/// excluding each payload's own variable from its own inline predicates.
///
/// Built on [`relate_ir::walk_pattern_payloads`] and
/// [`relate_ir::for_each_payload_field`] so one post-rewrite view precedence
/// and payload field list serves the planner.
pub(super) fn pattern_inline_refs(path: &PathPattern) -> HashSet<String> {
    let mut refs = HashSet::new();
    relate_ir::walk_pattern_payloads(path, &mut |payload| {
        let mut local = HashSet::new();
        relate_ir::for_each_payload_field(payload, &mut |expr| {
            relate_ir::expr_vars(expr, &mut local);
        });
        // An inline predicate on a payload naturally names its own variable,
        // which is bound when the payload is visited in either direction; only
        // references to *other* variables depend on evaluation order.
        if let Some(self_var) = payload.variable() {
            self_var.with_str(|s| {
                local.remove(s);
            });
        }
        refs.extend(local);
    });
    if let Some(w) = &path.where_clause {
        relate_ir::expr_vars(w, &mut refs);
    }
    refs
}

/// Whether any element payload or path-level `WHERE` on `path` references a
/// variable other than the element's own variable.
///
/// A pattern that returns `true` cannot be evaluated standalone from an empty
/// row (e.g. as the build side of a cross-clause or junction-split hash join):
/// either it depends on an incoming outer variable absent from the empty row,
/// or it references a peer element whose binding order path reversal may invert.
pub fn pattern_has_external_inline_refs(path: &PathPattern) -> bool {
    !pattern_inline_refs(path).is_empty()
}

/// The set of anchor variables introduced by `path`.
pub(super) fn pattern_own_vars(path: &PathPattern) -> HashSet<String> {
    relate_ir::pattern_anchor_variables(path)
        .into_iter()
        .map(|name| name.to_string())
        .collect()
}

/// True when `refs` names an unbound variable not owned by this pattern (`own`)
/// that is introduced by a peer pattern (`peer_own`).
pub(super) fn inline_refs_need_peer(
    refs: &HashSet<String>,
    own: &HashSet<String>,
    peer_own: &HashSet<String>,
    bound: Bound<'_>,
) -> bool {
    refs.iter()
        .any(|var| !bound(var.as_str()) && !own.contains(var) && peer_own.contains(var))
}

/// True when either `left` or `right` has an inline predicate referencing a
/// variable that is neither already `bound` nor owned by itself, and is
/// introduced by the peer pattern — meaning the two patterns cannot be
/// evaluated independently (e.g. as build/probe sides of a hash join).
pub fn patterns_have_cross_inline_refs(
    left: &PathPattern,
    right: &PathPattern,
    bound: Bound<'_>,
) -> bool {
    let left_refs = pattern_inline_refs(left);
    let right_refs = pattern_inline_refs(right);
    if left_refs.is_empty() && right_refs.is_empty() {
        return false;
    }
    let left_own = pattern_own_vars(left);
    let right_own = pattern_own_vars(right);
    inline_refs_need_peer(&left_refs, &left_own, &right_own, bound)
        || inline_refs_need_peer(&right_refs, &right_own, &left_own, bound)
}

/// The reversal's evaluation-order gate — the planner-side twin of the
/// executor's `pattern_self_contained` (ADR-0350): the forward walk binds a
/// pattern's elements left to right, so an element's predicate may legally
/// reference another element's variable and see it bound. Reversing the
/// path evaluates those predicates in the opposite order, so the reference
/// would see an unbound variable — the strict evaluator rejects that
/// (ADR-0335) instead of fabricating null. A path whose element predicates
/// reference a peer pattern variable therefore keeps its written
/// orientation; a variable the surrounding scope already binds is safe in
/// every order.
pub(super) fn reversal_safe(path: &PathPattern, bound: Bound<'_>) -> bool {
    let own = |var: &str| {
        relate_ir::path_pattern_vars(path).any(|name| name.with_str(|s| s == var))
            || path.elements.iter().any(|el| {
                let mut hit = false;
                relate_ir::each_element_binding_name(el, &mut |name| {
                    hit |= name.with_str(|s| s == var);
                });
                hit
            })
    };
    let refs = pattern_inline_refs(path);
    !refs.iter().any(|var| own(var) && !bound(var.as_str()))
}

fn reverse_elements(elements: &mut [PatternElement]) {
    elements.reverse();
    for element in elements {
        match element {
            PatternElement::Node(_) => {}
            PatternElement::Relationship(rel) => {
                rel.direction = rel.direction.flip();
            }
            PatternElement::Quantified(qpp) => {
                reverse_elements(&mut qpp.elements);
            }
        }
    }
}

/// Reverse a linear path pattern in place, flipping its node/relationship
/// sequence, relationship directions, and any reversible quantified element
/// groups.
pub fn reverse_path(path: &mut PathPattern) {
    path.nodes.reverse();
    path.rels.reverse();
    for rel in &mut path.rels {
        rel.direction = rel.direction.flip();
    }
    if path.elements.len() == path.nodes.len() + path.rels.len() || path.nodes.is_empty() {
        reverse_elements(&mut path.elements);
    }
}

/// Oriented hop iterator for a reversible `elements`-backed `PathPattern`
/// (written or reversed) carrying its exact hop count via [`ExactSizeIterator`].
pub(super) struct ElementHops<'a> {
    elements: &'a [PatternElement],
    next_hop: usize,
    hop_count: usize,
    reversed: bool,
}

impl<'a> Iterator for ElementHops<'a> {
    type Item = Hop<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next_hop >= self.hop_count {
            return None;
        }
        let k = self.next_hop;
        self.next_hop += 1;
        let (node_idx, rel_idx) = if self.reversed {
            let rel_idx = self.elements.len() - 2 - 2 * k;
            (rel_idx + 1, rel_idx)
        } else {
            (2 * k, 2 * k + 1)
        };
        let PatternElement::Node(node) = &self.elements[node_idx] else {
            return None;
        };
        let rel = match &self.elements[rel_idx] {
            PatternElement::Relationship(rel) => rel,
            PatternElement::Quantified(qpp) => reversible_var_length_rel(qpp)?,
            PatternElement::Node(_) => return None,
        };
        Some(Hop::new(node, rel, seed_on_rel_start(rel, self.reversed)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.hop_count.saturating_sub(self.next_hop);
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for ElementHops<'_> {}

/// Oriented hop iterator for a reversible `elements`-backed `PathPattern`
/// (written or reversed), so `direction_cost` can price both orientations with
/// the same `walk_cost` and `score_multi_hop_work` model used for compact
/// patterns.
pub(super) fn element_hops(path: &PathPattern, reversed: bool) -> ElementHops<'_> {
    ElementHops {
        elements: &path.elements,
        next_hop: 0,
        hop_count: path.elements.len() / 2,
        reversed,
    }
}

/// Oriented hop iterator for a compact `PathPattern` (written or reversed)
/// carrying its exact hop count via [`ExactSizeIterator`].
pub(super) struct CompactHops<'a> {
    nodes: std::slice::Iter<'a, NodePattern>,
    rels: std::slice::Iter<'a, RelPattern>,
    reversed: bool,
}

impl<'a> Iterator for CompactHops<'a> {
    type Item = Hop<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (node, rel) = if self.reversed {
            (self.nodes.next_back()?, self.rels.next_back()?)
        } else {
            (self.nodes.next()?, self.rels.next()?)
        };
        Some(Hop::new(node, rel, seed_on_rel_start(rel, self.reversed)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.rels.len().min(self.nodes.len());
        (len, Some(len))
    }
}

impl ExactSizeIterator for CompactHops<'_> {}

/// Oriented hop iterator for a compact `PathPattern` (written or reversed).
pub(super) fn compact_hops(path: &PathPattern, reversed: bool) -> CompactHops<'_> {
    CompactHops {
        nodes: path.nodes.iter(),
        rels: path.rels.iter(),
        reversed,
    }
}
