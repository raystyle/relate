//! The matcher arm's name-scan family (ADR-0478 §2): the reads of one
//! pattern's name structure every gate half consults — the boundary-pair
//! reads (the top-level pair and the `Exists` consumer's sole-group form,
//! REL8-2951), the boundary-name extraction, the name classification
//! (boundary-only, boundary-or-outer), and the name-uniqueness scans with
//! the `Exists` self-target exemption. Pure pattern reads: nothing here
//! touches the graph.

use std::collections::{HashMap, HashSet};

use relate_ir::{BinaryOp, Expr, NodePattern, PathPattern, PatternElement, PatternPayload};
use relate_names::SmallName;

use crate::eval::expr_vars;

use super::super::pattern_policies::gpm_group_vocabulary;

/// Whether `name` is bound by any non-boundary element of `pattern` (interior
/// node, relationship, path/subpath variable, or quantified group vocabulary).
pub(super) fn pattern_binds_non_boundary(pattern: &PathPattern, name: &str) -> bool {
    if pattern.path_names().any(|v| v == name)
        || pattern
            .length_variable
            .as_deref()
            .is_some_and(|v| v == name)
    {
        return true;
    }
    let last_idx = pattern.elements.len().saturating_sub(1);
    let mut vocab = Vec::new();
    for (idx, elem) in pattern.elements.iter().enumerate() {
        match PatternPayload::of(elem) {
            PatternPayload::Node(node) if idx > 0 && idx < last_idx => {
                if node.variable.as_ref().is_some_and(|v| v == name) {
                    return true;
                }
            }
            PatternPayload::Relationship(rel) => {
                if rel.variable.as_ref().is_some_and(|v| v == name) {
                    return true;
                }
            }
            PatternPayload::Quantified(qpp) => {
                vocab.clear();
                gpm_group_vocabulary(qpp, &mut vocab);
                if vocab.iter().any(|v| v == name) {
                    return true;
                }
            }
            PatternPayload::Node(_) => {}
        }
    }
    false
}

/// Whether `conjunct` is `<>` between the two boundary variables, either
/// order — the one pair comparison the closed vocabulary admits
/// ([`super::frontier_match::BoundaryPair::Distinct`]). Both sides must be
/// exactly the pattern's two named top-level boundary variables, and those
/// two names must differ — the self-target's one shared name compared with
/// itself (`a <> a`) is a contradiction the boundary admission's own
/// vocabulary answers, never a pair comparison: a comparison against an
/// interior, outer or group variable, or against the same variable twice,
/// is not this shape and keeps the `Conjunct` decline. A sole quantified
/// group has no top-level pair, so its own first/last names never form one
/// (they bind group lists — the comparison a list answer would decide).
pub(super) fn is_boundary_pair_neq(conjunct: &Expr, boundary: [Option<&SmallName>; 2]) -> bool {
    let Expr::Binary {
        op: BinaryOp::Neq,
        left,
        right,
    } = conjunct
    else {
        return false;
    };
    let (Expr::Variable(left), Expr::Variable(right)) = (left.as_ref(), right.as_ref()) else {
        return false;
    };
    left != right
        && left.with_str(|s| boundary_contains(boundary, s))
        && right.with_str(|s| boundary_contains(boundary, s))
}

/// Whether `name` is one of the boundary pair's variables — the one
/// spelling of the boundary-membership fact every classification site
/// consults ([`names_boundary_only`], [`names_boundary_or_outer`],
/// [`is_boundary_pair_neq`], and the matcher's single-variable
/// conjunct decode): a `None` slot is no name, so a nameless slot
/// contains nothing.
pub(super) fn boundary_contains(boundary: [Option<&SmallName>; 2], name: &str) -> bool {
    boundary.into_iter().flatten().any(|var| var == name)
}

/// The `Exists` consumer's boundary read (REL8-2951): the pattern's
/// top-level boundary pair — or, when the whole pattern is the one
/// quantified element, the group's own first and last node patterns,
/// which are exactly the seed side and the target side of the walk the
/// group's repetitions trace. Sound for a verdict alone: the group's
/// inner names bind group lists, and a verdict never reads them. The
/// row consumers bind those lists in their emitted rows, so they keep
/// [`PathPattern::boundary_nodes`]'s top-level decline — the
/// sole-group shape is this read's alone.
///
/// The group's own first/last read is `QuantifiedPathPattern::
/// boundary_nodes` in `relate-ir` — the same endpoint read
/// `PathPattern::boundary_nodes` states for the top level, the one
/// home of the group's-boundary rule (the NFA compiler's sole-group
/// chain normalization reads it too). That shared top-level read is
/// not widened instead: it serves the shortest static common-end rule
/// (51N23), and widening it would change shortest-path rejections for
/// sole-group patterns — another surface's answers — while this
/// boundary is an `Exists`-only fact.
pub(super) fn exists_boundary(pattern: &PathPattern) -> Option<(&NodePattern, &NodePattern)> {
    if let [PatternElement::Quantified(qpp)] = &pattern.elements[..] {
        return qpp.boundary_nodes();
    }
    pattern.boundary_nodes()
}

/// The boundary pair's variable names, seed side first — the one
/// spelling of the boundary-variable fact every re-derivation site
/// consults: the conjunct decode's name lookup (in the matcher,
/// [`super::frontier_match::compile_frontier`]), the consumer decode's
/// boundary-only rule ([`super::frontier_match::decode_consumer`]), and
/// the exists arm's counted-expression gate
/// (`frontier_run::try_frontier_exists`) — both of the latter through
/// [`names_boundary_only`].
pub(crate) fn boundary_vars<'a>(
    start: &'a NodePattern,
    target: &'a NodePattern,
) -> [Option<&'a SmallName>; 2] {
    [start.variable.as_ref(), target.variable.as_ref()]
}

/// Whether every name in `referenced` is one of the boundary pair's
/// variables — the one closed-boundary rule: the frontier binds only the
/// boundary pair (a full node value each), so an expression naming
/// anything else (the path variable, a group list, an interior or outer
/// variable) reads a binding only a witness carries.
pub(crate) fn names_boundary_only(
    referenced: &HashSet<String>,
    start: &NodePattern,
    target: &NodePattern,
) -> bool {
    let boundary = boundary_vars(start, target);
    referenced
        .iter()
        .all(|name| boundary_contains(boundary, name.as_str()))
}

/// One per-name occurrence census over a pattern's top-level element
/// names: the element list itself, each node name's slot count, each
/// rel name's occurrence count, and the quantified groups' accumulated
/// vocabulary interned once (the same `SmallName` key the element
/// tables carry, so no consumer re-interns at its own use site) — the
/// one pass the uniqueness rule and its exemption derive from, never a
/// nullable mode threaded through the scan signatures and never a
/// companion span scan the caller must remember to run beside the
/// first. The top-level kind-uniqueness rule reads the census's own
/// tables ([`NameCensus::unique_except`]); the one remaining scan
/// ([`element_names_unique`]) owns the quantified groups' inner
/// verdicts.
struct NameCensus<'p> {
    /// The pattern's top-level elements — the one list the groups'
    /// inner scan runs over.
    elements: &'p [PatternElement],
    /// The top-level node elements' variables, each with its slot count
    /// (boundary and interior slots count alike — the self-target rule
    /// reads the shared boundary name's exactly-two from the same
    /// table).
    node_slots: HashMap<&'p SmallName, usize>,
    /// The top-level plain rels' variables, each with its occurrence
    /// count.
    rel_slots: HashMap<&'p SmallName, usize>,
    /// Every quantified group's accumulated vocabulary (inner element
    /// names plus the subpath variable — the canonical
    /// `gpm_group_vocabulary` spelling), interned at accumulation.
    groups: HashSet<SmallName>,
    /// Whether every group's inner element names are kind-unique.
    inner_unique: bool,
}

impl<'p> NameCensus<'p> {
    /// One pass over the pattern's elements: count the node and rel
    /// slots, scan each group's inner names, accumulate the groups'
    /// vocabulary.
    fn of(pattern: &'p PathPattern) -> Self {
        let mut census = NameCensus {
            elements: &pattern.elements,
            node_slots: HashMap::new(),
            rel_slots: HashMap::new(),
            groups: HashSet::new(),
            inner_unique: true,
        };
        for element in census.elements {
            match PatternPayload::of(element) {
                PatternPayload::Node(node) => {
                    if let Some(var) = node.variable.as_ref() {
                        *census.node_slots.entry(var).or_insert(0) += 1;
                    }
                }
                PatternPayload::Relationship(rel) => {
                    if let Some(var) = rel.variable.as_ref() {
                        *census.rel_slots.entry(var).or_insert(0) += 1;
                    }
                }
                PatternPayload::Quantified(qpp) => {
                    census.inner_unique &= element_names_unique(&qpp.elements);
                    let mut vocabulary = Vec::new();
                    gpm_group_vocabulary(qpp, &mut vocabulary);
                    census
                        .groups
                        .extend(vocabulary.iter().map(|name| SmallName::from_name(name)));
                }
            }
        }
        census
    }

    /// Whether the groups' accumulated vocabulary holds `name` — the
    /// one membership read every exclusion site consults, on the
    /// interned key the vocabulary was accumulated under.
    fn groups_contains(&self, name: &SmallName) -> bool {
        self.groups.contains(name)
    }

    /// The `Exists` consumer's self-target exemption (REL8-2951) as one
    /// rule: `shared` spans exactly the pattern's two node slots and
    /// nothing else binds it — not a rel slot (the kind rule), not any
    /// group's vocabulary — the pair fact `BoundaryPair::Same` serves.
    /// `None` is the plain rule: no name is exempt.
    fn self_target_exempt(&self, shared: Option<&SmallName>) -> bool {
        shared.is_none_or(|shared| {
            self.node_slots.get(shared) == Some(&2) && !self.groups_contains(shared)
        })
    }

    /// The pattern's name-uniqueness rule, parameterized by the
    /// `Exists` consumer's self-target exemption (REL8-2951): the
    /// census's tables answer all of it — the exemption's own rule
    /// ([`NameCensus::self_target_exempt`]), every node name within its
    /// allowance (the exempt name's two, every other's one), every rel
    /// name single, no name in both kinds, every group's own inner
    /// kind-uniqueness, and the groups' vocabulary colliding with no
    /// element name. `unique()` is the `None` call; a repeat is the
    /// walker's pre-bound reconciliation, which the pair-dedup cannot
    /// reproduce.
    fn unique_except(&self, shared: Option<&SmallName>) -> bool {
        self.inner_unique
            && self.self_target_exempt(shared)
            && self
                .node_slots
                .iter()
                .all(|(name, &slots)| slots == 1 || Some(*name) == shared)
            && self.rel_slots.values().all(|&slots| slots <= 1)
            && self
                .node_slots
                .keys()
                .all(|name| !self.rel_slots.contains_key(name))
            && self.groups.iter().all(|name| {
                !self.node_slots.contains_key(name) && !self.rel_slots.contains_key(name)
            })
    }

    /// The plain rule: every name kind-unique, no collisions.
    fn unique(&self) -> bool {
        self.unique_except(None)
    }

    /// [`NameCensus::unique`] with the `Exists` consumer's self-target
    /// exemption ([`NameCensus::self_target_exempt`]): `shared`'s two
    /// node slots are the exemption's allowance, every other name
    /// follows the plain rule, and the shared name's own node
    /// occurrences are this rule's to read, not a repeat.
    fn unique_with_self_target(&self, shared: &SmallName) -> bool {
        self.unique_except(Some(shared))
    }
}

/// Whether the pattern's element names are unique: the census's plain
/// rule, or — for the `Exists` consumer's self-target (REL8-2951) — the
/// plain rule with the shared boundary name's exactly-two-span
/// exemption ([`NameCensus::unique_with_self_target`]): the two
/// boundary slots share one binding by design, every other repeat
/// stays the walker's pre-bound reconciliation, which the pair-dedup
/// cannot reproduce.
pub(super) fn names_unique_for(pattern: &PathPattern, shared_boundary: Option<&SmallName>) -> bool {
    let census = NameCensus::of(pattern);
    match shared_boundary {
        None => census.unique(),
        Some(shared) => census.unique_with_self_target(shared),
    }
}

/// Whether every name `conjunct` reads is one of the pattern's top-level
/// boundary variables or a name no element of the pattern binds — an
/// outer name the entering row carries: the names decidable per (seed,
/// endpoint) pair, the exists arm's pair-check vocabulary (REL8-2951). A
/// name a non-boundary element binds — an interior node, a rel, a group
/// list, the path or subpath variable, or a sole quantified group's own
/// first/last names (group lists again) — reads a binding only a witness
/// trail carries and is not pair-checkable.
pub(super) fn names_boundary_or_outer(
    conjunct: &Expr,
    pattern: &PathPattern,
    boundary: [Option<&SmallName>; 2],
) -> bool {
    let mut names = HashSet::new();
    expr_vars(conjunct, &mut names);
    names.iter().all(|name| {
        boundary_contains(boundary, name.as_str()) || !pattern_binds_non_boundary(pattern, name)
    })
}

/// One scope's plain-element names are kind-unique: every node
/// element's variable and every plain rel's variable occurs once in
/// its kind, and none in both kinds. The quantified groups' inner
/// scan — the one the census ([`NameCensus::of`]) runs per group and
/// carries beside its own top-level rule over the tables
/// ([`NameCensus::unique_except`]). A quantified element is passed by:
/// its names are the caller's to accumulate (the census's `groups`
/// set; a nested group contributes only its subpath variable, through
/// the enclosing group's `gpm_group_vocabulary` — its inner names are
/// never checked here, and a nested quantified shape is declined
/// before the frontier by the spine gate).
fn element_names_unique(elements: &[PatternElement]) -> bool {
    let mut nodes: HashSet<&SmallName> = HashSet::new();
    let mut rels: HashSet<&SmallName> = HashSet::new();
    for element in elements {
        match PatternPayload::of(element) {
            PatternPayload::Node(node) => {
                if let Some(var) = node.variable.as_ref() {
                    if !nodes.insert(var) || rels.contains(var) {
                        return false;
                    }
                }
            }
            PatternPayload::Relationship(rel) => {
                if let Some(var) = rel.variable.as_ref() {
                    if !rels.insert(var) || nodes.contains(var) {
                        return false;
                    }
                }
            }
            PatternPayload::Quantified(_) => {}
        }
    }
    true
}
