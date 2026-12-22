//! The route's one guard: the patterns ADR-0186's Decision sends to BFS.

use crate::UsedSet;
use std::collections::HashSet;

use relate_core::Value;
use relate_ir::{
    pattern_prop_key, Expr, MatchMode, NodePattern, PathMode, PathPattern, PathSelector,
    PatternElement, QuantifiedPathPattern, RelPattern,
};
use relate_names::{NamedToken, PropKeyId};

use crate::ctx::ExecCtx;
use crate::eval::{bytecode::NodeBytecode, expr_vars};
use crate::row::{row_bound, Row};
use crate::shortest::followable;

use super::super::selector::resolve_gpm_count;
use super::super::{GpmFilters, Slot};
use crate::pattern_walk::RelFilter;
use crate::shortest::CommonEndNodes;

/// Which shortest-path spelling a routed pattern is: the one fact the
/// element decode cannot read off the lowered pattern. The function and
/// expression forms reject a same-node pair, the keyword selectors keep
/// their closed trails (51N23), and only the expression form stops a fan
/// at its first productive layer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Spelling {
    KeywordSelector,
    Function,
    Expression,
}

impl Spelling {
    /// The `MATCH`-clause spelling: the function forms carry the flag, a
    /// keyword selector does not. The expression form is stamped by its
    /// own entry ([`super::fold_shortest_route`]), which hands
    /// [`Spelling::Expression`] to the one driver.
    pub(super) fn of(path: &PathPattern) -> Self {
        if path.is_shortest_path_function {
            Spelling::Function
        } else {
            Spelling::KeywordSelector
        }
    }

    /// 51N23's runtime policy.
    pub(super) fn common_end_nodes(self) -> CommonEndNodes {
        match self {
            Spelling::KeywordSelector => CommonEndNodes::Allowed,
            Spelling::Function | Spelling::Expression => CommonEndNodes::Forbidden,
        }
    }

    /// The expression form keeps only the global shortest: an origin's
    /// deeper layers are longer than its own shortest, so they cannot win.
    pub(super) fn first_layer_only(self) -> bool {
        self == Spelling::Expression
    }

    /// Whether a clause-level `WHERE` conjunct that reads the path filters
    /// the *search* (the function and expression forms, as live
    /// `shortestPath()` plans it) or only the selected paths afterwards (a
    /// keyword selector).
    pub(super) fn filters_search_by_clause_where(self) -> bool {
        self != Spelling::KeywordSelector
    }

    /// The hop ceiling an unbounded relationship takes: only the expression
    /// form carries one (the walk's flat default); the clause spellings keep
    /// the pattern's own bound.
    fn unbounded_ceiling(self) -> Option<u32> {
        (self == Spelling::Expression).then_some(crate::pattern_walk::DEFAULT_MAX_HOPS)
    }
}

/// What a pair partition keeps of its trails when the selector counts more
/// than one (ADR-0607): the `k` shortest trails, or every trail of the `k`
/// shortest distinct lengths. A selector that fits the single-path or
/// all-shortest searches carries none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Keep {
    Paths(usize),
    Groups(usize),
}

impl Keep {
    /// Target quota (`k` paths or `k` non-empty length classes).
    pub(super) fn target(self) -> usize {
        match self {
            Self::Paths(k) | Self::Groups(k) => k,
        }
    }

    /// How much one finished length class with `class_trails` emitted trails
    /// advances the `taken` counter. For `Keep::Paths`, the caller bounds
    /// `class_trails` to the remaining `usize` quota.
    pub(super) fn advance(self, class_trails: u128) -> usize {
        match self {
            Self::Groups(_) => usize::from(class_trails > 0),
            Self::Paths(_) => usize::try_from(class_trails)
                .expect("Keep::Paths class count is bounded by the remaining usize quota"),
        }
    }

    /// Per-class trail cap for `taken` already emitted: `None` for
    /// `Keep::Groups` (every trail in the class counts), `Some(remaining)` for
    /// `Keep::Paths`.
    pub(super) fn class_budget(self, taken: usize) -> Option<usize> {
        match self {
            Self::Groups(_) => None,
            Self::Paths(target) => Some(target.saturating_sub(taken)),
        }
    }
}

/// What a routed pattern's selector asks of a partition: the one shortest
/// trail, every shortest trail, or a count above one (ADR-0607).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Single,
    AllShortest,
    Count(Keep),
}

impl Selection {
    /// All-path selector (every shortest trail) rather than single-path.
    pub(super) fn all(self) -> bool {
        self == Selection::AllShortest
    }

    /// The count the length-class walk answers, if this is one.
    pub(super) fn counted(self) -> Option<Keep> {
        match self {
            Selection::Count(keep) => Some(keep),
            Selection::Single | Selection::AllShortest => None,
        }
    }

    /// Whether this is a counted multi-path or group selector (`SHORTEST k`
    /// with `k > 1`, or `SHORTEST k GROUPS`), distinct from single-path and
    /// `ALL SHORTEST` selectors.
    fn counts_more_than_one(self) -> bool {
        matches!(self, Self::Count(Keep::Paths(n) | Keep::Groups(n)) if n > 1)
    }
}

/// How one inner boundary node of a 1-hop QPP evaluates its predicates.
#[derive(Clone, Debug)]
pub(super) enum InnerPlan {
    /// Bare node or static labels only — no property map or inline `WHERE`.
    LabelsOnly,
    /// Property entries and/or inline `WHERE` compiled to flat bytecode (ADR-0720).
    Bytecode(NodeBytecode),
    /// Predicates outside the bytecode vocabulary (e.g. outer row variable
    /// references) or dynamic label expression; evaluated via general tree eval.
    Fallback,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InnerPlanKind {
    LabelsOnly,
    Bytecode,
    Fallback,
}

#[cfg(test)]
impl InnerPlan {
    pub(crate) fn kind(&self) -> InnerPlanKind {
        match self {
            Self::LabelsOnly => InnerPlanKind::LabelsOnly,
            Self::Bytecode(_) => InnerPlanKind::Bytecode,
            Self::Fallback => InnerPlanKind::Fallback,
        }
    }
}

/// An inner boundary node pattern paired with any QPP-level `WHERE` conjuncts
/// promoted to it and its compiled evaluation plan.
#[derive(Clone)]
pub(super) struct InnerNode<'p> {
    pub(super) pattern: &'p NodePattern,
    pub(super) extra_where: Vec<&'p Expr>,
    pub(super) plan: InnerPlan,
}

impl<'p> InnerNode<'p> {
    fn new(
        pattern: &'p NodePattern,
        extra_where: Vec<&'p Expr>,
        value_scope: crate::eval::ValueScope<'_>,
    ) -> Self {
        Self {
            plan: compile_inner_node_plan(pattern, &extra_where, value_scope),
            pattern,
            extra_where,
        }
    }
}

/// Inner boundary node patterns, compiled plans, and any remaining per-hop
/// QPP-level `WHERE` conjuncts of a 1-hop quantified path pattern
/// `((head)-[rel]-(tail) WHERE ...){m,n}`.
#[derive(Clone)]
pub(super) struct QppInner<'p> {
    pub(super) head: InnerNode<'p>,
    pub(super) tail: InnerNode<'p>,
    pub(super) edge_where: Vec<&'p Expr>,
    pub(super) growth: crate::shortest::Growth,
}

/// The three elements of a routed pattern and its selector kind.
pub(super) struct Shape<'p> {
    pub start: &'p NodePattern,
    pub rel: &'p RelPattern,
    /// The rel's resolved type filter (LABS-801) — the pattern-level
    /// table's entry for this exact element, found in the same pass that
    /// decoded the shape, never re-derived or re-sniffed.
    pub filter: &'p RelFilter,
    pub end: &'p NodePattern,
    /// Inner node patterns when the routed hop is a general 1-hop QPP with
    /// inner labels, predicates, or group variables (`None` for plain
    /// var-length hops).
    pub qpp_inner: Option<QppInner<'p>>,
    /// The var-length bounds: the rel's own `*m..n` (legacy element shape)
    /// or the quantifier's `{m,n}` (the quantified element every var-length
    /// spelling lowers to, LABS-661) — the inner rel is a plain one-hop.
    pub min: u32,
    pub max: Option<u32>,
    /// What the selector keeps of a partition.
    pub selection: Selection,
    /// The shortest-path spelling this pattern was written with.
    pub spelling: Spelling,
    /// The match mode the guard admitted — always
    /// [`MatchMode::DifferentRelationships`] (the guard declines every
    /// other), carried so the route's unbounded cap reads the admitted
    /// mode instead of restating the admission.
    pub match_mode: MatchMode,
}

impl Shape<'_> {
    /// Expansion-direction policy for this routed shape: `Growth::BothWays`
    /// unless a 1-hop QPP inner predicate requires strictly forward growth.
    pub(super) fn growth(&self) -> crate::shortest::Growth {
        self.qpp_inner
            .as_ref()
            .map_or(crate::shortest::Growth::BothWays, |inner| inner.growth)
    }
}

/// The one guard: the selectors, match and path modes, and pattern shape of
/// ADR-0186's Decision, an empty incoming used-relationship set, and row
/// bindings the search can honor. `None` keeps the pattern on GPM.
///
/// A path-level `WHERE` does not send the pattern to GPM: an inline one, and
/// a clause-level one of the function spellings, rides the search (see
/// [`super::filters::PathFilter`]); a keyword selector's clause-level one
/// is a post-filter of the selected paths.
pub(super) fn route_shape<'p>(
    path: &'p PathPattern,
    filters: &'p GpmFilters,
    match_mode: MatchMode,
    used: &UsedSet,
    row: &Row,
    ctx: ExecCtx<'_>,
    spelling: Spelling,
) -> Option<Shape<'p>> {
    // The route takes the `None`, `WALK` and `TRAIL` path modes only — the
    // vocabulary decoded once, here. An explicit `WALK` (whose longer
    // answers may reuse a relationship) stays on GPM: the length-class
    // walk enumerates trails, so a count selector declines it (ADR-0607).
    // A group predicate over a later-declared name is decided per
    // iteration against its final binding: only the GPM walk holds that
    // (ADR-0754).
    if relate_ir::path_defers_qpp_predicates(path) {
        return None;
    }
    let explicit_walk = match path.mode {
        Some(PathMode::Walk) => true,
        None | Some(PathMode::Trail) => false,
        Some(_) => return None,
    };
    if match_mode != MatchMode::DifferentRelationships || !used.is_empty() {
        return None;
    }
    let selection = match path.selector.as_ref()? {
        PathSelector::AnyShortest => Selection::Single,
        PathSelector::AllShortest => Selection::AllShortest,
        // The count may arrive as a parameter or be omitted (defaulting to 1,
        // matching `exec/gpm/selector.rs`): a count that does not resolve or
        // is zero stays on GPM, which owns the selector's count errors.
        PathSelector::Shortest { count, group } => {
            let n = resolve_gpm_count(count.as_ref(), 1, ctx.params).ok()?;
            counted(n, *group)?
        }
        // `ANY` / `ANY k` keeps the `k` shortest with the engine's tie-break
        // (ADR-0203), matching `exec/gpm/selector.rs`. Bare `ANY` routes
        // through `Keep::Paths(1)` so equal-length ties keep deterministic
        // tie-break parity with GPM.
        PathSelector::Any(None) => Selection::Count(Keep::Paths(1)),
        PathSelector::Any(Some(count)) => {
            let n = resolve_gpm_count(Some(count), 1, ctx.params).ok()?;
            counted(n, false)?
        }
        PathSelector::All => return None,
    };
    let hop = routed_hop(
        path,
        filters,
        selection,
        spelling,
        match_mode,
        row,
        ctx.value_scope(),
    )?;
    if explicit_walk && hop.selection.counted().is_some() {
        return None;
    }
    if hop.min > 1
        || !followable(hop.start, hop.rel, hop.end)
        // ADR-0776: a rel property map or inline `WHERE` rides the
        // search's per-relationship admission when it is decidable per
        // relationship; anything else (a later pattern's variable, the
        // path variable, an unbound name) keeps the walk, which defers
        // to its completion check.
        || !rel_predicates_admissible(hop.rel, row)
        || hop
            .rel
            .variable
            .as_ref()
            .is_some_and(|v| v.with_str(row_bound(row)))
    {
        return None;
    }
    // GPM checks the end node with the relationship and QPP group variables
    // already bound; an endpoint map that reads them (or the path variable)
    // stays on GPM.
    // Text render: the late-binding list compares against the String
    // variable sets of the filter walk.
    let qpp_group_vars = hop.qpp_inner.as_ref().into_iter().flat_map(|inner| {
        [
            inner.head.pattern.variable.as_ref(),
            inner.tail.pattern.variable.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|v| v.to_string())
    });
    let late: Vec<String> = hop
        .rel
        .variable
        .as_ref()
        .map(|v| v.to_string())
        .into_iter()
        .chain(qpp_group_vars)
        .chain(path.path_names().map(|name| name.to_string()))
        .collect();
    let endpoint_ok = |np: &NodePattern| {
        let mut vars = HashSet::new();
        if let Some(props) = &np.properties {
            expr_vars(props, &mut vars);
        }
        np.variable
            .as_ref()
            .is_none_or(|v| matches!(row.get_name(v), None | Some(Value::Node(_))))
            && !late.iter().any(|v| vars.contains(v.as_str()))
    };
    // The start's inline WHERE keeps GPM: GPM checks it once at the start
    // binding, before the relationship variable exists, and the route binds
    // no start predicate of its own.
    // The end's inline WHERE rides the route's path filter instead
    // ([`super::filters::PathFilter`]): GPM checks it at every arrival with
    // the relationship variable bound but no path name bound yet, and the
    // route answers the same predicate against each bound trail — so a
    // WHERE that names a path variable keeps GPM's spelling of the check.
    // A predicate whose reading cannot complete against a bound trail (a
    // later pattern's variable) declines in `Route::try_new`.
    let end_where_ok = hop.end.where_clause.as_ref().is_none_or(|predicate| {
        let mut vars = HashSet::new();
        expr_vars(predicate, &mut vars);
        path.path_names()
            .all(|name| name.with_str(|text| !vars.contains(text)))
    });
    (endpoint_ok(hop.start)
        && hop.start.where_clause.is_none()
        && endpoint_ok(hop.end)
        && end_where_ok)
        .then_some(hop)
}

/// The routed var-length hop of a three-element pattern decoded into the
/// route's one [`Shape`] (F-1-10): the outer nodes, the traversed rel, its
/// resolved filter (LABS-801), and the effective bounds — one decoded
/// unit, never a positional tuple the caller reassembles field-for-field.
/// The selector's `all` fact arrives decided — the one fact the element
/// decode cannot read off the pattern. Every var-length spelling lowers to
/// the quantified element (LABS-661) — `-[r:T*m..n]-` arrives as
/// `[Node, Quantified([anon, one-hop rel, anon]), Node]` with the bounds on
/// the quantifier — so that shape decodes first (the shared
/// `implicit_var_length_rel` decoder); the plain var-length `Relationship`
/// element (hand-built or planner-IR-diagnostic plans) remains the legacy
/// arm.
fn routed_hop<'p>(
    path: &'p PathPattern,
    filters: &'p GpmFilters,
    selection: Selection,
    spelling: Spelling,
    match_mode: MatchMode,
    row: &Row,
    value_scope: crate::eval::ValueScope<'_>,
) -> Option<Shape<'p>> {
    let [PatternElement::Node(start), _, PatternElement::Node(end)] = path.elements.as_slice()
    else {
        return None;
    };
    // The rel element arrives fused with its resolved filter — the
    // pattern's second slot, one vocabulary with the shape decode (the
    // element and its filter are one fact, LABS-801's one resolve walk).
    // The arms differ only in where the rel, its filter, inner QPP nodes
    // and bounds come from.
    let (rel, filter, qpp_inner, min, max) = match &filters.slots[1] {
        Slot::Group(qpp, _, body) => {
            // The implicit var-length body's rel filter — the body's
            // second slot (head, rel, tail).
            let Slot::Rel(_, filter) = &filters.bodies[*body][1] else {
                return None;
            };
            if let Some(rel) = qpp.implicit_var_length_rel() {
                (rel, filter, None, qpp.min, qpp.max)
            } else {
                let (rel, inner) = qpp_hop(path, start, end, qpp, row, value_scope)?;
                (rel, filter, Some(inner), qpp.min, qpp.max)
            }
        }
        Slot::Rel(rel, filter) => {
            let (min, max) = rel.quantification.bounds()?;
            (*rel, filter, None, min, max)
        }
        Slot::Node(_) => return None,
    };
    // 1-hop QPP single-path selectors (`ANY SHORTEST`, `SHORTEST 1`, `ANY 1`)
    // route through `Keep::Paths(1)` so equal-length ties keep deterministic
    // ADR-0203 tie-break parity with GPM (matching bare `ANY`). Normalizing
    // here ensures the guard below inspects the final selection.
    let mut selection = selection;
    if let Some(inner) = &qpp_inner {
        if selection == Selection::Single {
            selection = Selection::Count(Keep::Paths(1));
        }
        if !inner.growth.allows_backward() && selection.counts_more_than_one() {
            return None;
        }
    }
    Some(Shape {
        start,
        rel,
        filter,
        end,
        qpp_inner,
        min,
        max: max.or(spelling.unbounded_ceiling()),
        selection,
        spelling,
        match_mode,
    })
}

/// Match and validate a general 1-hop QPP element `((head)-[rel]-(tail)){m,n}`
/// eligible for shortest-route search with interior pruning and optional
/// QPP-level `WHERE` admission.
fn qpp_hop<'p>(
    path: &'p PathPattern,
    start: &'p NodePattern,
    end: &'p NodePattern,
    qpp: &'p QuantifiedPathPattern,
    row: &Row,
    value_scope: crate::eval::ValueScope<'_>,
) -> Option<(&'p RelPattern, QppInner<'p>)> {
    if qpp.subpath_variable.is_some() {
        return None;
    }
    let [PatternElement::Node(head), PatternElement::Relationship(rel), PatternElement::Node(tail)] =
        qpp.elements.as_slice()
    else {
        return None;
    };
    if rel.quantification.is_var_length()
        // ADR-0776: the same per-relationship decidability the outer hop
        // gate applies — an inner rel `WHERE`/property map rides the
        // admission when decidable, the walk otherwise.
        || !rel_predicates_admissible(rel, row)
        || !qpp_inner_compatible(path, start, rel, end, head, tail, row)
    {
        return None;
    }
    let (buckets, growth) = match &qpp.where_clause {
        Some(where_expr) => qpp_where_buckets(where_expr, (head, rel, tail), row, value_scope)?,
        None => (WhereBuckets::default(), crate::shortest::Growth::BothWays),
    };
    let WhereBuckets {
        head: head_extra,
        tail: tail_extra,
        edge: edge_where,
    } = buckets;
    let head = InnerNode::new(head, head_extra, value_scope);
    let tail = InnerNode::new(tail, tail_extra, value_scope);
    Some((
        rel,
        QppInner {
            head,
            tail,
            edge_where,
            growth,
        },
    ))
}

/// Whether a name is one of the QPP element's own variables.
fn qpp_own_vars<'a>(
    head: &'a NodePattern,
    rel: &'a RelPattern,
    tail: &'a NodePattern,
) -> impl Fn(&str) -> bool + 'a {
    move |name| {
        [&head.variable, &rel.variable, &tail.variable]
            .iter()
            .any(|v| v.as_ref().is_some_and(|v| v == name))
    }
}

/// Whether every inner element predicate — the inline `WHERE`s and the
/// property maps of the head, relationship and tail — cannot raise. GPM
/// checks them at each node accept and the QPP-level `WHERE` only
/// afterwards; the route evaluates a QPP-level conjunct in the hop scan
/// (edge bucket) or in a node filter (promoted), either of which can prune a
/// hop before a raising inner predicate ran, so a QPP-level `WHERE` is routed
/// only over raise-free inner predicates.
fn inner_predicates_cannot_raise(head: &NodePattern, rel: &RelPattern, tail: &NodePattern) -> bool {
    let own = qpp_own_vars(head, rel, tail);
    relate_ir::element_constraints_cannot_raise(
        head.label_expr.as_ref(),
        head.properties.as_ref(),
        head.where_clause.as_ref(),
        &own,
    ) && relate_ir::element_constraints_cannot_raise(
        rel.type_expr.as_ref(),
        rel.properties.as_ref(),
        rel.where_clause.as_ref(),
        &own,
    ) && relate_ir::element_constraints_cannot_raise(
        tail.label_expr.as_ref(),
        tail.properties.as_ref(),
        tail.where_clause.as_ref(),
        &own,
    )
}

/// Where the conjuncts of a QPP-level `WHERE` evaluate: in the head or tail
/// node's inner filter (before / after the hop), or per hop in the edge
/// admission.
#[derive(Default)]
struct WhereBuckets<'p> {
    head: Vec<&'p Expr>,
    tail: Vec<&'p Expr>,
    edge: Vec<&'p Expr>,
}

/// Split a QPP-level `WHERE` into its [`WhereBuckets`] and required search
/// [`Growth`](crate::shortest::Growth); `None` when it reads a name that is
/// neither a QPP element variable nor row-bound (the walker's completion
/// check owns that). Promotion into a node filter reorders conjuncts relative
/// to GPM's in-order, short-circuiting evaluation, so it happens only when no
/// conjunct of the `WHERE` can raise; otherwise a boolean-property predicate
/// stays unsplit in `edge` with [`Growth::Forward`](crate::shortest::Growth::Forward).
fn qpp_where_buckets<'p>(
    where_expr: &'p Expr,
    (head, rel, tail): (&'p NodePattern, &'p RelPattern, &'p NodePattern),
    row: &Row,
    value_scope: crate::eval::ValueScope<'_>,
) -> Option<(WhereBuckets<'p>, crate::shortest::Growth)> {
    let own = qpp_own_vars(head, rel, tail);
    if !inner_predicates_cannot_raise(head, rel, tail) {
        return None;
    }
    let bound = row_bound(row);
    let mut all_vars = HashSet::new();
    expr_vars(where_expr, &mut all_vars);
    if !all_vars
        .iter()
        .all(|name| own(name.as_str()) || bound(name.as_str()))
    {
        return None;
    }
    let mut conjuncts = Vec::new();
    crate::exec::pushdown::and_conjuncts(where_expr, &mut conjuncts);
    let mut buckets = WhereBuckets::default();
    // The edge bucket evaluates at hop-scan time, before the reached
    // node's accept and the trail's uniqueness; GPM evaluates a QPP-level
    // conjunct only after both. A conjunct that can raise would error on
    // hops GPM drops first (and promotion would reorder it), so it keeps
    // the walker.
    if !conjuncts
        .iter()
        .all(|c| relate_ir::cannot_raise_over(c, &own))
    {
        if matches!(rel.direction, relate_ir::Direction::Both)
            || !relate_ir::is_boolean_prop_predicate(where_expr, &own)
        {
            return None;
        }
        // Keep can-raise boolean-property predicates in `edge` (never promote
        // into `head`/`tail` interior admission, which also inspects terminal
        // target nodes) and restrict search growth strictly forward from start
        // on strictly directed traversals (undirected back-edges could run
        // admission before GPM's relationship-reuse check).
        buckets.edge.push(where_expr);
        return Some((buckets, crate::shortest::Growth::Forward));
    }
    for conjunct in conjuncts {
        let mut vars = HashSet::new();
        expr_vars(conjunct, &mut vars);
        let only_var = |v: Option<&relate_names::SmallName>| {
            v.is_some_and(|v| {
                v.with_str(|name| vars.contains(name))
                    && NodeBytecode::compile_entries_and_exprs_in_scope(
                        Some(v),
                        [],
                        [conjunct],
                        value_scope,
                    )
                    .is_some()
            })
        };
        if only_var(head.variable.as_ref()) {
            buckets.head.push(conjunct);
        } else if only_var(tail.variable.as_ref()) {
            buckets.tail.push(conjunct);
        } else {
            buckets.edge.push(conjunct);
        }
    }
    Some((buckets, crate::shortest::Growth::BothWays))
}

/// Compile a 1-hop QPP inner node pattern (plus any promoted QPP-level
/// `WHERE` conjuncts) into its [`InnerPlan`]: the labels-only case derives
/// from what the entry match found (no inline `WHERE`, no map entries),
/// every other shape is the one admission
/// [`NodeBytecode::compile_entries_and_exprs_in_scope`] performs — a
/// bound the constructor does not admit falls back, never a pre-check
/// re-proving it here.
fn compile_inner_node_plan(
    np: &NodePattern,
    extra_where: &[&Expr],
    value_scope: crate::eval::ValueScope<'_>,
) -> InnerPlan {
    if !np.labels_serve_by_name() {
        return InnerPlan::Fallback;
    }
    let map_entries: Vec<(NamedToken<PropKeyId>, &Expr)> = match &np.properties {
        None => Vec::new(),
        Some(Expr::Map(entries)) => entries
            .iter()
            .map(|(key, value)| (pattern_prop_key(&np.prop_keys, key), value))
            .collect(),
        Some(_) => return InnerPlan::Fallback,
    };
    if np.where_clause.is_none() && extra_where.is_empty() && map_entries.is_empty() {
        return InnerPlan::LabelsOnly;
    }
    match NodeBytecode::compile_entries_and_exprs_in_scope(
        np.variable.as_ref(),
        map_entries,
        np.where_clause.iter().chain(extra_where.iter().copied()),
        value_scope,
    ) {
        Some(code) => InnerPlan::Bytecode(code),
        None => InnerPlan::Fallback,
    }
}

use super::predicate_scope::{reads_only_own_or_bound, rel_predicates_admissible};

/// Whether `head` and `tail` of a 1-hop QPP are self-contained single-node
/// patterns whose group variables do not collide with each other, the outer
/// pattern, or the incoming row.
fn qpp_inner_compatible(
    path: &PathPattern,
    start: &NodePattern,
    rel: &RelPattern,
    end: &NodePattern,
    head: &NodePattern,
    tail: &NodePattern,
    row: &Row,
) -> bool {
    if head.variable.is_some() && head.variable == tail.variable {
        return false;
    }
    let collides = |v: &relate_names::SmallName| {
        start.variable.as_ref() == Some(v)
            || rel.variable.as_ref() == Some(v)
            || end.variable.as_ref() == Some(v)
            || path.path_names().any(|p| p == v)
            || v.with_str(row_bound(row))
    };
    for np in [head, tail] {
        if np.variable.as_ref().is_some_and(collides) || !reads_only_own_or_bound(np, row) {
            return false;
        }
    }
    true
}

/// The route's reading of a resolved selector count and `GROUPS` flag. One
/// answer is the single-path search, one group the all-shortest search, and
/// a larger count the length-class walk; zero stays on GPM.
fn counted(n: usize, group: bool) -> Option<Selection> {
    match (n, group) {
        (0, _) => None,
        (1, false) => Some(Selection::Single),
        (1, true) => Some(Selection::AllShortest),
        (n, true) => Some(Selection::Count(Keep::Groups(n))),
        (n, false) => Some(Selection::Count(Keep::Paths(n))),
    }
}
