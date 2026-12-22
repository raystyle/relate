//! The contracted kernels' structural matcher (ADR-0473): the plan-time
//! recognizer that decides, linear in pattern size, whether a `MATCH`
//! clause's patterns are one of the contracted families — and compiles
//! everything the kernel runs on. Everything it cannot prove it declines,
//! and the per-row walker keeps the clause unchanged, answers identical.
//!
//! The two traversal families (ADR-0473 §Decision):
//!
//! - **Unrolled fixed-k chain** — one pattern of 2..=4 fixed single hops
//!   with per-hop predicate programs. The planner has already oriented the
//!   path's selective end to `nodes[0]` (ADR-0218's `reverse_path`), so
//!   the kernel's scan segment sits there and the hops walk forward as
//!   written.
//! - **Hub-star** — exactly two patterns, each 1..=2 fixed single hops,
//!   sharing exactly one **hub** node variable at an end of both patterns
//!   (the q19/q01/q26 family), optionally sharing a **terminal** variable
//!   at the opposite ends (a bounded cycle — q30's shared creator). The
//!   kernel enumerates hub candidates and expands both sides per hub,
//!   intersecting locally.
//!
//! The scan-shaped single node is the third family, and it already runs as
//! the scan-filter chain (`exec/batch.rs`, LABS-359): the chain kernel's
//! scan segment is that chain over id slots, so what this matcher
//! recognizes is the two traversal families, each with its scan segment
//! inside.
//!
//! Structural proofs shared by both families ([`plain_pattern`]): no GPM
//! features, no named path, no var-length or quantified hop, static type
//! lists, and a static label conjunction per node.
//! Variable proofs: no repeated rel variable (the walker's pre-bound
//! reconciliation semantics), no node variable repetition beyond the
//! hub/terminal sharing the hub-star family is defined by. Predicate
//! proofs: every flattened `WHERE` conjunct references one pattern node
//! variable and compiles into `program` (`Prog::Cmp`, `Prog::Null`, or
//! `Prog::Bytecode`, ADR-0720).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

use relate_ir::{
    pattern_node_anchor_variables, Clause, Direction, Expr, MatchMode, NodePattern, PathMode,
    PathPattern, PatternElement, QuantifiedPathPattern, RelPattern, RelQuantification, UnaryOp,
};
use relate_names::SmallName;
use relate_planner::seed_on_rel_start;

use crate::eval::ValueScope;
use crate::exec::pushdown::and_conjuncts;
use crate::exec::scope::seed_is_scope_only;
use crate::row::Row;

use super::program::{compile_node_in_scope, NodeTarget};

/// The most hops an exact `*k` pattern may unroll before declining to the
/// general walker or frontier NFA (guarding against OOM on massive `*1000000` hops).
pub(crate) const MAX_UNROLL_HOPS: usize = 32;

/// One matched family with everything its kernel runs on.
pub(crate) enum Contract<'a> {
    /// (a) The unrolled fixed-k chain — boxed: a contract is built once
    /// per clause and matched once, never in a hot loop, and the compiled
    /// programs carry `String`s and `Expr`s that dwarf the enum's tags.
    Chain(Box<Chain<'a>>),
}

impl Contract<'_> {
    /// The rung this contract runs (LABS-1117): the chain with its hop
    /// count. The one derivation both the runtime
    /// engagement record and the PROFILE fact read.
    pub(crate) fn rung(&self) -> crate::metrics::KernelRung {
        match self {
            Contract::Chain(chain) => crate::metrics::KernelRung::Chain {
                hops: chain.hops.len(),
            },
        }
    }
}

/// One hop of a kernel's walk: the rel pattern, the traversal direction in
/// the kernel's walk order, the target node's admission, and the
/// degree-estimator's facts (the hop's seed-side node pattern and whether
/// the driving end rides the rel's start side at this hop).
pub(crate) struct Hop<'a> {
    pub(crate) rel: &'a RelPattern,
    /// The traversal direction of this hop in walk order (a walk against
    /// the written direction flips it).
    pub(crate) traverse: Direction,
    /// The hop's arrival node (the end the walk arrives at).
    pub(crate) target: NodeTarget<'a>,
    /// The hop's seed-side node pattern (the end the walk leaves).
    pub(crate) seed: &'a NodePattern,
    /// Whether the driving seed rides the rel's start side at this hop —
    /// the degree estimator's one derived fact (LABS-426's tail choice).
    pub(crate) seed_on_start: bool,
    /// When Some(slot), the target node variable was already bound earlier in the
    /// same pattern at `slot`, making this hop an ExpandInto rather than an Expand.
    pub(crate) expand_into: Option<usize>,
}

impl Hop<'_> {
    /// This hop scaled from the driving end by the planner's degree tail:
    /// `rows` rows sitting at the hop's seed side become the hop's
    /// arrival-side row estimate. A hop the walk model cannot price (an
    /// untyped rel, an unlabeled seed side) rides the any-label tail
    /// instead of passing the rows through (LABS-991).
    pub(crate) fn scaled_from_seed(
        &self,
        rows: u128,
        stats: &dyn relate_planner::PatternStats,
    ) -> u128 {
        relate_planner::apply_hop_bound(rows, self.seed, self.rel, self.seed_on_start, stats)
    }
}

/// Cross-slot predicate evaluated over bound node columns in `MorselPipeline`
/// as soon as both referenced slots are populated.
pub(crate) enum CrossSlotFilter<'a> {
    /// Unified two-slot scalar comparison (`a <> b`, `elementId(a) = elementId(b)`,
    /// `id(a) <op> id(b)`, `a.prop <op> b.prop`, and `NOT` over non-null identity forms).
    SlotPred(crate::eval::slot_pred::SlotPred),
    /// 1-hop `(a)-[r:T]-(b)` / `EXISTS { (a)-[:T]-(b) }` or its `NOT` negation
    /// between two bound node slots.
    EdgeExists {
        slot_a: usize,
        slot_b: usize,
        rel: &'a RelPattern,
        dir: Direction,
        node_a: &'a NodePattern,
        node_b: &'a NodePattern,
        /// `true` for `NOT (a)-[:T]-(b)` / `NOT EXISTS { ... }`.
        negated: bool,
    },
    /// Correlated 1-hop semi-join: `[NOT] EXISTS { MATCH (a)-[:T]->(g:L) [WHERE P(g)] }`
    /// or `[NOT] (a)-[:T]->(g:L)` where `a` is a bound outer node slot and `g` is a
    /// fresh local target node compiled into [`NodeTarget`] (`NodeBytecode`, ADR-0720).
    HopExists {
        slot_a: usize,
        rel: &'a RelPattern,
        /// Traversal direction from `slot_a` to `target`.
        dir: Direction,
        node_a: &'a NodePattern,
        target: Box<NodeTarget<'a>>,
        /// `true` for `NOT EXISTS { ... }` / `NOT (a)-[:T]->(...)`.
        negated: bool,
    },
}

impl<'a> CrossSlotFilter<'a> {
    #[inline]
    pub(crate) fn slots(&self) -> [usize; 2] {
        match self {
            Self::SlotPred(pred) => [pred.slot_a, pred.slot_b],
            Self::EdgeExists { slot_a, slot_b, .. } => [*slot_a, *slot_b],
            Self::HopExists { slot_a, .. } => [*slot_a, *slot_a],
        }
    }

    #[inline]
    pub(crate) fn max_slot(&self) -> usize {
        let [a, b] = self.slots();
        a.max(b)
    }
}

/// The chain contract: the scan segment's subject plus the unrolled hops.
pub(crate) struct Chain<'a> {
    /// The scan segment's subject — `nodes[0]`, the planner-oriented
    /// selective end (ADR-0218's `reverse_path`).
    pub(crate) start: NodeTarget<'a>,
    /// Hops in walk order; hop `j`'s target is `nodes[j + 1]`.
    pub(crate) hops: Vec<Hop<'a>>,
    /// Cross-slot predicates (`a <> b`, `[NOT] (a)-[:T]-(b)`,
    /// `[NOT] EXISTS { (a)-[:T]-(b) }`) evaluated at the earliest stage where
    /// both referenced node slots are bound.
    pub(crate) cross_filters: Vec<CrossSlotFilter<'a>>,
}

/// Recognize a contracted family over the planned patterns — the
/// plan-time half of engagement (ADR-0473). `None` declines: the shape is
/// not one of the families, the driving row carries bindings beyond the
/// VALUE scope (a mid-statement clause keeps the walker's per-row
/// semantics), or the mode is not `DIFFERENT RELATIONSHIPS` (relationship
/// uniqueness would not apply). `scope` carries the VALUE constants the
/// clause runs under — [`ValueScope::none`] at every scope-free site.
///
/// Linear in pattern size: one pass over nodes and rels per pattern, plus
/// one pass over the conjuncts. Nothing here reads the graph.
pub(crate) fn compile_in_scope<'a>(
    patterns: &'a [PathPattern],
    match_mode: MatchMode,
    row: &Row,
    conjuncts: &'a [Expr],
    scope: ValueScope<'_>,
) -> Option<Contract<'a>> {
    if match_mode != MatchMode::DifferentRelationships || !seed_is_scope_only(row, scope) {
        return None;
    }
    // `seed_is_scope_only` has proven the driving row carries nothing
    // beyond this scope's constants, so "a pattern name pre-bound in the
    // row" is "a pattern name the VALUE scope binds" — the scope's one
    // predicate for that question (`ValueScope::binds`), never a second
    // membership walk over the row (and no row-emptiness guard to skip:
    // an empty scope binds nothing).
    if pattern_binds_value(patterns, scope) {
        return None;
    }
    match patterns.len() {
        1 => compile_chain_in_scope(&patterns[0], conjuncts, scope)
            .map(|c| Contract::Chain(Box::new(c))),
        _ => None,
    }
}

/// Whether any name a pattern BINDS is already a VALUE binding of this
/// scope — a VALUE binding is a value, not a store node, so no kernel
/// can match it. [`ValueScope::binds`] is the one predicate; this walk
/// only reaches every pattern-bound name to it.
fn pattern_binds_value(patterns: &[PathPattern], scope: ValueScope<'_>) -> bool {
    patterns.iter().any(|path| {
        let mut hit = false;
        crate::exec::scope::for_each_pattern_bound_name(path, &mut |name| {
            hit |= scope.binds(&SmallName::from_name(name));
        });
        hit
    })
}

/// The rel-spelling facts for exact-`*k` unrolling: non-postfix spelling with
/// no inline property map or inline `WHERE` (derived from
/// [`RelPattern::has_no_inline_predicates`]).
fn rel_plain(rel: &RelPattern) -> bool {
    !rel.quantification.is_postfix() && rel.has_no_inline_predicates()
}

/// The per-pattern proofs both families share. Every condition is a proof,
/// not a heuristic: a shape the kernels' loops cannot reproduce exactly
/// keeps the per-row walker.
fn plain_pattern(path: &PathPattern) -> Option<()> {
    // GPM-only features (path modes, selectors, pattern/element WHERE),
    // the shapes that clear the compact form, and named paths.
    if path.needs_gpm() || path.is_shortest_path_function || path.has_path_name() {
        return None;
    }
    if path.nodes.len() != path.rels.len() + 1 {
        return None;
    }
    for node in &path.nodes {
        // The exactness proof alone: an inline element `WHERE` already
        // declined above (`needs_gpm`'s sweep), so this loop states only
        // the label-servability fact it adds.
        if !node.scan_answers_exactly() {
            return None;
        }
    }
    for rel in &path.rels {
        // Each hop must be a plain unquantified single hop with a complete
        // static type filter and no inline properties or `WHERE`.
        if !rel.is_plain_one_hop() {
            return None;
        }
    }
    Some(())
}

/// The patterns the chain count fold compiles: the lone pattern's
/// exact-`*k` unrolling ([`unroll_fixed`]) when it has one, the written
/// patterns otherwise. The count fold is the one consumer — the rows
/// kernel and the existence probe compile the written patterns, and the
/// `*k` spelling reaches only this fold; the caller holds the returned
/// value for the compile's lifetime.
pub(crate) fn chain_spelling(patterns: &[PathPattern]) -> Cow<'_, [PathPattern]> {
    let [only] = patterns else {
        return Cow::Borrowed(patterns);
    };
    unroll_fixed(only).map_or(Cow::Borrowed(patterns), |unrolled| {
        Cow::Owned(vec![unrolled])
    })
}

/// Build a compact fixed-hop [`PathPattern`] by repeating each relationship in
/// `src_rels` `copies[i]` times (with anonymous interior nodes) and validating
/// it through [`plain_pattern`]. Shared by [`unroll_fixed`] and bounded
/// var-length unrolling (`morsel_agg_varlen`).
pub(crate) fn build_unrolled_path(
    template: &PathPattern,
    src_nodes: &[NodePattern],
    src_rels: &[RelPattern],
    copies: &[u32],
) -> Option<PathPattern> {
    if src_nodes.len() != src_rels.len() + 1 || src_rels.len() != copies.len() {
        return None;
    }
    let total = copies
        .iter()
        .fold(0usize, |sum, &c| sum.saturating_add(c as usize));
    if !(1..=MAX_UNROLL_HOPS).contains(&total) {
        return None;
    }
    let mut nodes = vec![src_nodes[0].clone()];
    let mut rels = Vec::with_capacity(total);
    for ((rel, next), &count) in src_rels.iter().zip(&src_nodes[1..]).zip(copies) {
        // `count - 1` anonymous hops, then the written end node — the
        // unrolled chain's real shape, no loop index special-casing the
        // last copy (callers guarantee `count >= 1`).
        let mut single = rel.clone();
        single.quantification = RelQuantification::SingleFixed;
        for _ in 0..count - 1 {
            rels.push(single.clone());
            nodes.push(NodePattern::anonymous());
        }
        rels.push(single);
        nodes.push(next.clone());
    }
    let mut elements = vec![PatternElement::Node(nodes[0].clone())];
    for (rel, node) in rels.iter().zip(&nodes[1..]) {
        elements.push(PatternElement::Relationship(rel.clone()));
        elements.push(PatternElement::Node(node.clone()));
    }
    let unrolled = PathPattern {
        elements,
        nodes,
        rels,
        ..template.clone()
    };
    plain_pattern(&unrolled).is_some().then_some(unrolled)
}

/// Repetition bound of one hop extracted from a canonical `path.elements` chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HopBound {
    /// Fixed repetition count (`min == max >= 1`, including plain single hops).
    Exact(u32),
    /// Strictly bounded range (`1 <= min < max`).
    Ranged { min: u32, max: u32 },
}

/// Decomposed `path.elements` chain shared by [`unroll_fixed`] and
/// `morsel_agg_varlen::unroll_bounded_varlen`.
pub(crate) struct ElementChain {
    pub(crate) nodes: Vec<NodePattern>,
    pub(crate) rels: Vec<RelPattern>,
    pub(crate) bounds: Vec<HopBound>,
    pub(crate) hoisted_where: Vec<Expr>,
}

/// Shared head gate for unrolling a trail-mode `PathPattern` with no path
/// variable, selector, shortest-path function, or pattern-level `WHERE`.
pub(crate) fn unrollable_head(path: &PathPattern) -> bool {
    !path.has_path_name()
        && path.selector.is_none()
        && !path.is_shortest_path_function
        && path.where_clause.is_none()
        && matches!(path.mode, None | Some(PathMode::Trail))
}

/// Extract a single anonymous 1-hop quantified relationship `(rel, bound)`
/// from a `QuantifiedPathPattern` (`*min..max`, `->{min,max}`, or
/// `(()-[:T]->()){min,max}` with `min >= 1`, finite `max >= min`, no subpath
/// variable, no QPP `WHERE`, anonymous endpoints, and plain anonymous rel).
fn extract_plain_quantified_hop(q: &QuantifiedPathPattern) -> Option<(RelPattern, HopBound)> {
    let rel = q.implicit_var_length_rel()?;
    if q.min == 0 {
        return None;
    }
    let max = q.max?;
    if max < q.min {
        return None;
    }
    let mut single_rel = rel.clone();
    single_rel.quantification = RelQuantification::SingleFixed;
    if single_rel.variable.is_some() || !rel_plain(&single_rel) {
        return None;
    }
    let bound = if q.min == max {
        HopBound::Exact(q.min)
    } else {
        HopBound::Ranged { min: q.min, max }
    };
    Some((single_rel, bound))
}

/// Walk a canonical `path.elements` chain (`Node`, alternating `Relationship` /
/// `Quantified`, `Node`) into parallel nodes, rels, and [`HopBound`]s.
/// When `hoist_inline_where` is true, named-node inline `WHERE` conjuncts are
/// stripped from the node copies and returned in `hoisted_where`.
pub(crate) fn walk_element_chain(
    path: &PathPattern,
    hoist_inline_where: bool,
) -> Option<ElementChain> {
    if !unrollable_head(path) {
        return None;
    }
    let mut it = path.elements.iter();
    let PatternElement::Node(first) = it.next()? else {
        return None;
    };
    let mut hoisted_where = Vec::new();
    let take_node = |node: &NodePattern, hoisted: &mut Vec<Expr>| -> Option<NodePattern> {
        let mut copy = node.clone();
        if hoist_inline_where {
            if let Some(inline_where) = copy.where_clause.take() {
                copy.variable.as_ref()?;
                hoisted.extend(crate::exec::pushdown::flatten_and_owned(&inline_where));
            }
        }
        Some(copy)
    };

    let mut nodes = vec![take_node(first, &mut hoisted_where)?];
    let mut rels = Vec::new();
    let mut bounds = Vec::new();

    while let Some(hop) = it.next() {
        match hop {
            PatternElement::Relationship(rel) => {
                let count = fixed_copies(rel)?;
                rels.push(rel.clone());
                bounds.push(HopBound::Exact(count));
            }
            PatternElement::Quantified(q) => {
                let (single_rel, bound) = extract_plain_quantified_hop(q)?;
                rels.push(single_rel);
                bounds.push(bound);
            }
            PatternElement::Node(_) => return None,
        }
        let PatternElement::Node(next) = it.next()? else {
            return None;
        };
        nodes.push(take_node(next, &mut hoisted_where)?);
    }

    Some(ElementChain {
        nodes,
        rels,
        bounds,
        hoisted_where,
    })
}

/// The pattern with every exact `*k` / `->{k}` / `(()-[:T]->()){k}` hop
/// spelled out as `k` anonymous single hops (`(a)-[:R*3]->(b)` becomes
/// `(a)-[:R]->()-[:R]->()-[:R]->(b)`), or `None` when no relationship is
/// var-length/quantified or a spelling is not exactly unrollable: a named
/// variable (it binds a list), a property map or inline `WHERE` (the shared
/// `rel_plain` facts), a ranged or zero-length hop, or an unrolled hop count
/// past the chain bound. The unrolled pattern has the same default-mode
/// (trail) semantics — one relationship per hop, pairwise distinct.
///
/// It lives here, beside [`rel_plain`] and [`plain_pattern`]: the three
/// are the pattern-spelling gates, and this one shares its rel-spelling
/// facts with the proof that declines var-length outright. Its consumer
/// is [`chain_spelling`], which preprocesses the exact-`*k` spelling
/// into a fixed-hop pattern for the morsel and chain count folds —
/// `compile` itself never calls it. The walker-facing var-length semantics stay
/// `relate-front`'s `quantify_var_length` (ADR-0471), which lowers the
/// parser's spellings into these bounds.
pub(super) fn unroll_fixed(path: &PathPattern) -> Option<PathPattern> {
    if !unrollable_head(path) {
        return None;
    }
    // Canonical ADR-0471 form: `relate-front::quantify_var_length` lowers
    // `*k` / `->{k,k}` / `(()-[:T]->()){k,k}` into `PatternElement::Quantified`
    // in `path.elements` (leaving `path.rels` empty).
    if path
        .elements
        .iter()
        .any(|e| matches!(e, PatternElement::Quantified(_)))
    {
        let chain = walk_element_chain(path, false)?;
        let copies: Vec<u32> = chain
            .bounds
            .into_iter()
            .map(|b| match b {
                HopBound::Exact(k) => Some(k),
                HopBound::Ranged { .. } => None,
            })
            .collect::<Option<_>>()?;
        return build_unrolled_path(path, &chain.nodes, &chain.rels, &copies);
    }
    if !path
        .rels
        .iter()
        .any(|rel| rel.quantification.is_var_length())
        || path.rels.len() + 1 != path.nodes.len()
    {
        return None;
    }
    // The per-rel unroll counts, derived once: the total (not each `k`
    // alone: one fixed hop beside a `*4` unrolls past the bound a lone
    // `*4` does not) must land in the chain's own range — one gate
    // before any allocation.
    let copies: Vec<u32> = path.rels.iter().map(fixed_copies).collect::<Option<_>>()?;
    build_unrolled_path(path, &path.nodes, &path.rels, &copies)
}

/// One rel's fixed-hop count when the spelling unrolls exactly: `k` for a
/// var-length hop, `1` for a fixed one, `None` for a spelling that does
/// not unroll — a zero-length hop (`*0`, which would unroll to nothing
/// and silently drop its end node's variable, labels and property map), a
/// named variable (it binds a list), a ranged hop (max not the exact
/// `k`), or the shared `rel_plain` facts.
fn fixed_copies(rel: &RelPattern) -> Option<u32> {
    match rel.quantification.bounds() {
        None => Some(1),
        Some((min, max)) => {
            (min != 0 && max == Some(min) && rel.variable.is_none() && rel_plain(rel))
                .then_some(min)
        }
    }
}

/// Recognize a cross-slot predicate over already-bound node slots:
/// - Unified two-slot scalar comparison (`SlotPred`: `a <> b`, `id(a) <op> id(b)`,
///   `elementId(a) = elementId(b)`, `a.prop <op> b.prop`, etc.)
/// - `[NOT] (a)-[:T]-(b)` (`Expr::PatternPred`, anonymous relationship)
/// - `[NOT] EXISTS { MATCH (a)-[:T]-(b) }` (both ends bound)
/// - `[NOT] EXISTS { MATCH (a)-[:T]->(g:L) [WHERE P(g)] }` (one end bound, fresh target `g`
///   whose labels/properties/`WHERE` compile to `NodeBytecode`, ADR-0720)
fn try_compile_cross_filter<'a>(
    conjunct: &'a Expr,
    node_var_slots: &BTreeMap<&SmallName, usize>,
    scope: ValueScope<'_>,
) -> Option<CrossSlotFilter<'a>> {
    if let Some(pred) = crate::eval::slot_pred::SlotPred::compile(conjunct, true, |var| {
        node_var_slots.get(var).copied()
    }) {
        return Some(CrossSlotFilter::SlotPred(pred));
    }

    let mut expr = conjunct;
    let mut negated = false;
    while let Expr::Unary {
        op: UnaryOp::Not,
        expr: inner,
    } = expr
    {
        negated = !negated;
        expr = inner.as_ref();
    }

    let (sub_path, sub_where): (&'a PathPattern, Option<&'a Expr>) = match expr {
        Expr::PatternPred { path } => (path, None),
        Expr::ExistsSubquery { query, .. } => {
            if !query.is_single_flat_part()
                || relate_planner::query_any_clause(query, &mut crate::exec::mutates_store)
            {
                return None;
            }
            let [Clause::Match {
                optional: false,
                patterns,
                where_clause,
                search: None,
                ..
            }] = query.parts[0].clauses.as_slice()
            else {
                return None;
            };
            let [path] = patterns.as_slice() else {
                return None;
            };
            (path, where_clause.as_ref())
        }
        _ => return None,
    };

    if sub_path.rels.len() != 1 || sub_path.nodes.len() != 2 || plain_pattern(sub_path).is_none() {
        return None;
    }
    let rel = &sub_path.rels[0];
    // Require an anonymous relationship so an outer entering-row binding
    // (e.g., `WITH x, r MATCH ... WHERE EXISTS { (a)-[r:R]->(b) }`) is never
    // silently ignored when `compile_chain` is called with pre-bound rows.
    if rel.variable.is_some() {
        return None;
    }
    let node_a = &sub_path.nodes[0];
    let node_b = &sub_path.nodes[1];
    let bound_a = node_a
        .variable
        .as_ref()
        .and_then(|v| node_var_slots.get(v).copied());
    let bound_b = node_b
        .variable
        .as_ref()
        .and_then(|v| node_var_slots.get(v).copied());

    match (bound_a, bound_b) {
        (Some(slot_a), Some(slot_b)) => {
            // Existing two-bound-endpoint EdgeExists: no subquery WHERE or inline props.
            if sub_where.is_some() || node_a.properties.is_some() || node_b.properties.is_some() {
                return None;
            }
            Some(CrossSlotFilter::EdgeExists {
                slot_a,
                slot_b,
                rel,
                dir: rel.direction,
                node_a,
                node_b,
                negated,
            })
        }
        (Some(slot_a), None) => compile_hop_exists(
            slot_a,
            rel,
            rel.direction,
            node_a,
            node_b,
            sub_where,
            scope,
            negated,
        ),
        (None, Some(slot_b)) => compile_hop_exists(
            slot_b,
            rel,
            rel.direction.flip(),
            node_b,
            node_a,
            sub_where,
            scope,
            negated,
        ),
        (None, None) => None,
    }
}

/// Compile a 1-hop correlated semi-join (`slot_a` bound outer anchor,
/// `target_node` fresh local endpoint) into [`CrossSlotFilter::HopExists`].
#[allow(clippy::too_many_arguments)]
fn compile_hop_exists<'a>(
    slot_a: usize,
    rel: &'a RelPattern,
    dir: Direction,
    anchor_node: &'a NodePattern,
    target_node: &'a NodePattern,
    sub_where: Option<&'a Expr>,
    scope: ValueScope<'_>,
    negated: bool,
) -> Option<CrossSlotFilter<'a>> {
    // Anchor node carries at most static labels (no inline props/WHERE).
    if anchor_node.properties.is_some() || anchor_node.where_clause.is_some() {
        return None;
    }
    // Target node must be fresh (not already bound in outer scope).
    if let Some(var) = target_node.variable.as_ref() {
        if scope.binds(var) {
            return None;
        }
    }
    let mut grouped: BTreeMap<SmallName, Vec<&'a Expr>> = BTreeMap::new();
    if let Some(expr) = sub_where {
        let mut sub_conjuncts: Vec<&'a Expr> = Vec::new();
        and_conjuncts(expr, &mut sub_conjuncts);
        let target_var = target_node.variable.as_ref()?;
        for &c in &sub_conjuncts {
            if scope.sole_pattern_var(c).as_ref() != Some(target_var) {
                return None;
            }
        }
        grouped.insert(target_var.clone(), sub_conjuncts);
    }
    let target = Box::new(compile_node_in_scope(target_node, &grouped, scope)?);
    Some(CrossSlotFilter::HopExists {
        slot_a,
        rel,
        dir,
        node_a: anchor_node,
        target,
        negated,
    })
}

struct PartitionedConjuncts<'a> {
    node_exprs: BTreeMap<SmallName, Vec<&'a Expr>>,
    cross_filters: Vec<CrossSlotFilter<'a>>,
}

/// Partition `WHERE` conjuncts into single-variable node predicates (compiled
/// into `NodeBytecode`, ADR-0720) and cross-slot predicates (`CrossSlotFilter`).
/// Any conjunct fitting neither declines (`None`), keeping the per-row walker.
fn partition_conjuncts<'a>(
    node_var_slots: &BTreeMap<&SmallName, usize>,
    conjuncts: &'a [Expr],
    scope: ValueScope<'_>,
) -> Option<PartitionedConjuncts<'a>> {
    let mut node_exprs: BTreeMap<SmallName, Vec<&'a Expr>> = BTreeMap::new();
    let mut cross_filters: Vec<CrossSlotFilter<'a>> = Vec::new();
    for conjunct in conjuncts {
        if let Some(filter) = try_compile_cross_filter(conjunct, node_var_slots, scope) {
            cross_filters.push(filter);
            continue;
        }
        let var = scope.sole_pattern_var(conjunct)?;
        if !node_var_slots.contains_key(&var) {
            return None;
        }
        node_exprs.entry(var).or_default().push(conjunct);
    }
    Some(PartitionedConjuncts {
        node_exprs,
        cross_filters,
    })
}

/// The set of node variable names across `patterns`.
fn node_var_set(patterns: &[PathPattern]) -> HashSet<SmallName> {
    patterns
        .iter()
        .flat_map(pattern_node_anchor_variables)
        .collect()
}

/// No rel variable repeats — within a pattern (the walker's pre-bound
/// reconciliation in `bind_trail`), across the pair (the same
/// reconciliation), or against any node variable. A named rel binds one
/// relationship; the kernels bind one rel per hop and cannot reproduce a
/// repeated name's reconciliation.
fn rel_vars_unique(patterns: &[PathPattern]) -> bool {
    let mut seen: HashSet<&SmallName> = HashSet::new();
    let node_vars = node_var_set(patterns);
    for path in patterns {
        for rel in &path.rels {
            if let Some(var) = rel.variable.as_ref() {
                if !seen.insert(var) || node_vars.contains(var) {
                    return false;
                }
            }
        }
    }
    true
}

/// The chain family: one pattern, fixed single hops (k >= 1), every
/// node variable occurring at most once per slot or repeating an earlier slot (cycles / ExpandInto),
/// every conjunct compiled.
pub(crate) fn compile_chain_in_scope<'a>(
    path: &'a PathPattern,
    conjuncts: &'a [Expr],
    scope: ValueScope<'_>,
) -> Option<Chain<'a>> {
    plain_pattern(path)?;
    if path.rels.is_empty() || path.rels.len() > MAX_UNROLL_HOPS {
        return None;
    }
    let mut node_var_slots: BTreeMap<&SmallName, usize> = BTreeMap::new();
    if let Some(var) = path.nodes[0].variable.as_ref() {
        node_var_slots.insert(var, 0);
    }
    let mut expand_intos: Vec<Option<usize>> = Vec::with_capacity(path.rels.len());
    for (j, node) in path.nodes[1..].iter().enumerate() {
        if let Some(var) = node.variable.as_ref() {
            if let Some(&prev_slot) = node_var_slots.get(var) {
                expand_intos.push(Some(prev_slot));
            } else {
                node_var_slots.insert(var, j + 1);
                expand_intos.push(None);
            }
        } else {
            expand_intos.push(None);
        }
    }
    if !rel_vars_unique(std::slice::from_ref(path)) {
        return None;
    }
    let PartitionedConjuncts {
        node_exprs: grouped,
        cross_filters,
    } = partition_conjuncts(&node_var_slots, conjuncts, scope)?;
    let start = compile_node_in_scope(&path.nodes[0], &grouped, scope)?;
    let hops = path
        .rels
        .iter()
        .enumerate()
        .map(|(j, rel)| {
            Some(Hop {
                rel,
                traverse: rel.direction,
                target: compile_node_in_scope(&path.nodes[j + 1], &grouped, scope)?,
                seed: &path.nodes[j],
                seed_on_start: seed_on_rel_start(rel, false),
                expand_into: expand_intos[j],
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Chain {
        start,
        hops,
        cross_filters,
    })
}

/// Merge two comma-separated 1-hop patterns sharing a single join node into one
/// 2-hop linear `PathPattern` for chain matching and degree-product folding.
pub(crate) fn merge_two_one_hop_patterns(
    patterns: &[relate_ir::PathPattern],
) -> Option<relate_ir::PathPattern> {
    if patterns.len() != 2 {
        return None;
    }
    let p0 = &patterns[0];
    let p1 = &patterns[1];
    if p0.rels.len() != 1 || p1.rels.len() != 1 || p0.nodes.len() != 2 || p1.nodes.len() != 2 {
        return None;
    }
    let n0_0 = p0.nodes[0].variable.as_ref();
    let n0_1 = p0.nodes[1].variable.as_ref();
    let n1_0 = p1.nodes[0].variable.as_ref();
    let n1_1 = p1.nodes[1].variable.as_ref();

    let m_00 = n0_0.is_some() && n0_0 == n1_0;
    let m_01 = n0_0.is_some() && n0_0 == n1_1;
    let m_10 = n0_1.is_some() && n0_1 == n1_0;
    let m_11 = n0_1.is_some() && n0_1 == n1_1;

    if (m_00 as usize + m_01 as usize + m_10 as usize + m_11 as usize) != 1 {
        return None;
    }

    if m_10 {
        let shared = p0.nodes[1].merged_with(&p1.nodes[0])?;
        let mut merged = p0.clone();
        merged.elements.clear();
        merged.nodes[1] = shared;
        merged.nodes.push(p1.nodes[1].clone());
        merged.rels.push(p1.rels[0].clone());
        return Some(merged);
    }
    if m_11 {
        let shared = p0.nodes[1].merged_with(&p1.nodes[1])?;
        let mut merged = p0.clone();
        merged.elements.clear();
        merged.nodes[1] = shared;
        merged.nodes.push(p1.nodes[0].clone());
        let mut r1 = p1.rels[0].clone();
        r1.direction = r1.direction.flip();
        merged.rels.push(r1);
        return Some(merged);
    }
    if m_00 {
        let shared = p0.nodes[0].merged_with(&p1.nodes[0])?;
        let mut merged = relate_ir::PathPattern {
            nodes: vec![p0.nodes[1].clone(), shared, p1.nodes[1].clone()],
            rels: vec![
                {
                    let mut r0 = p0.rels[0].clone();
                    r0.direction = r0.direction.flip();
                    r0
                },
                p1.rels[0].clone(),
            ],
            ..p0.clone()
        };
        merged.elements.clear();
        return Some(merged);
    }
    if m_01 {
        let shared = p0.nodes[0].merged_with(&p1.nodes[1])?;
        let mut merged = p1.clone();
        merged.elements.clear();
        merged.nodes[1] = shared;
        merged.nodes.push(p0.nodes[1].clone());
        merged.rels.push(p0.rels[0].clone());
        return Some(merged);
    }
    None
}
