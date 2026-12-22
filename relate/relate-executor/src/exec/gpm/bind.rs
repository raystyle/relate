//! The GPM family's rebinding and accept policies — the pinned-or-fresh
//! classification, the node and rel bindings, the slice-entry policy, and
//! the node-accept pipeline with its clone-free early reject. Their
//! former home was `gpm/mod.rs`; the machine's arrival (ADR-0758) made
//! every one of them sibling-shared (the rel and quantified arms, the
//! start-point selection, the shortest route's row builder all read
//! them), so they took the family's lowest shared tier as their own
//! module — `mod.rs` re-exports them whole (`use bind::*;`), so every
//! child's `use super::*` reaches them unchanged.

use relate_core::{NodeId, RelId, Value};
use relate_ir::{NodePattern, RelPattern};
use std::collections::BTreeMap;

use crate::exec::candidates::{node_ok, node_ok_before_bind};
use crate::overlay::ExecGraph;
use crate::pattern_walk::{bind_node_stub, bind_rel_stub, bind_rel_stub_list};
use crate::row::Row;

use super::{Completion, GpmCtx, GpmState};

/// The meaning of an existing binding when a pattern element rebinds its
/// name — the pinned-or-fresh policy every GPM rebinding site reads:
/// absent, or `null`, is [`Prebound::Fresh`] (the variable rebinds); any
/// other value is [`Prebound::Pinned`] (the site reconciles its new
/// binding against it). The `null` here is the engine's own mid-walk
/// placeholder, never a binding a clause made: a CIP-28 non-local
/// singleton is pre-bound to null on the walk's base row and rebound at
/// its own site (ADR-0335) — `Value::eq_non_null` is false for any null
/// operand, so a site that compared its new binding against the
/// placeholder would silently reject the row instead of rebinding (the
/// node binding, the walk's rel-variable binding, and the quantified
/// group's exact-trail pins all read this one spelling; the frontier
/// start selection spells the same classification at
/// exec/kernels/frontier_run.rs — this home becomes the family's when a
/// second family reads the classification instead of spelling its own).
/// A null a *clause* bound (a failed OPTIONAL MATCH, `WITH null AS x`)
/// never reaches a walk: the per-path row rule answers that row empty
/// ahead of the engine (`binds_a_null`, REL8-2023 issue 34).
pub(super) enum Prebound<'a> {
    /// Absent or engine-placeholder null — the name is unbound as far as
    /// this rebinding is concerned; the site binds it.
    Fresh,
    /// A value the site must reconcile its new binding against (a node
    /// or rel by identity, a var-length trail as the same list).
    Pinned(&'a Value),
}

/// Classify an existing binding for a pattern rebinding — see
/// [`Prebound`].
pub(super) fn prebound<'a>(existing: Option<&'a Value>) -> Prebound<'a> {
    match existing {
        None | Some(Value::Null) => Prebound::Fresh,
        Some(value) => Prebound::Pinned(value),
    }
}

/// Bind (or reconcile) the node pattern's variable against `id`: a fresh
/// name binds the node's stub (null when the stub is gone — a deleted
/// node's tombstone reads from the row binding, never the store); a
/// pinned node binding must name the same node; a pinned value of any
/// other kind refuses the binding. The one spelling every GPM node
/// binding site reads — the walk's node and target accepts
/// (`gpm/walk.rs`), the start-point selection (`gpm/mod.rs`), the
/// quantified iteration's boundary node (`gpm/qpp.rs`), and the
/// shortest-route row builder (`gpm/shortest_route/route.rs`).
pub(super) fn gpm_bind_node(
    graph: &ExecGraph<'_>,
    node: &NodePattern,
    id: NodeId,
    row: &mut Row,
) -> bool {
    let Some(name) = &node.variable else {
        return true;
    };
    match prebound(row.get_name(name)) {
        Prebound::Fresh => {
            // Text render: the row schema's names are String.
            row.insert(name.to_string(), bind_node_stub(graph, id));
            true
        }
        Prebound::Pinned(Value::Node(existing)) => existing.id == id,
        Prebound::Pinned(_) => false,
    }
}

/// The rel variable's binding, the twin of [`gpm_bind_node`] — the
/// pinned-or-fresh policy over the walked segment: a fresh name (absent,
/// or the walk's own null placeholder) binds here, exactly as
/// `gpm_bind_node` rebinds a null-placeholder node; a pinned value must
/// name the same binding (a single rel by identity, a var-length trail as
/// the same list — the LABS-661 exact-trail pin). The row carries stubs
/// (`bind_rel_stub` / `bind_rel_stub_list`), inflated where a value leaves
/// the engine.
pub(super) fn gpm_bind_rel(
    graph: &ExecGraph<'_>,
    row: &mut Row,
    rel: &RelPattern,
    segment: &[RelId],
) -> bool {
    let Some(name) = &rel.variable else {
        return true;
    };
    let value = if rel.quantification.is_var_length() {
        bind_rel_stub_list(graph, segment)
    } else {
        bind_rel_stub(
            graph,
            *segment
                .last()
                .expect("a non-var-length walk always parks one relationship"),
        )
    };
    match prebound(row.get_name(name)) {
        Prebound::Fresh => {
            row.insert(name.to_string(), value);
            true
        }
        Prebound::Pinned(pinned) => pinned.eq_non_null(&value),
    }
}

/// The slice-entry policy every GpmState builder rides (one spelling):
/// a visible node's id joins the walk's node slice; an invisible
/// (overlay-deleted) endpoint contributes no slice entry — the family's
/// established spelling (the eval engine's path builder omits it the
/// same way, `bind_eval_path`'s `if let Some(n) = graph.node(…)`),
/// read as an existence check, never the full record. Returns whether
/// the id joined — the walk's push/pop pairing and the start-node
/// selection gate their state on it; the QPP iteration's start discards
/// it on purpose (an invisible start walks on an empty slice, the
/// binding's tombstone policy).
pub(super) fn push_visible_node(
    graph: &ExecGraph<'_>,
    id: NodeId,
    nodes: &mut Vec<NodeId>,
) -> bool {
    let visible = graph.node_exists(id);
    if visible {
        nodes.push(id);
    }
    visible
}

/// The four-stage node-accept pipeline — label/property admission plus
/// the node's own bindings (the body-boundary accept's two-stage policy,
/// the one spelling of that conjunction), the node's inline `WHERE`,
/// and the early conjuncts whose reading completed at this binding —
/// the one spelling both accept sites read: the walk's node element (a
/// failed stage drops the state before the following elements enumerate
/// for it) and every expansion's target (a failed stage rejects the
/// hop).
pub(super) fn gpm_accept_node(
    gctx: &GpmCtx<'_>,
    node: &NodePattern,
    state: &mut GpmState,
    completion: Completion,
) -> Result<bool, relate_core::Error> {
    let GpmCtx { graph, params, .. } = *gctx;
    // The admission and binding stages, one spelling: the boundary
    // policy this file's own doc names as the pipeline's prefix.
    if !gpm_bind_boundary_node(graph, params, node, state.current, &mut state.row)? {
        return Ok(false);
    }
    // Before the path completes, a raising inline `WHERE` defers to the
    // completion pass (`GpmState::deferred`).
    if !state.deferred.admit_inline_where(
        graph,
        &state.row,
        node.where_clause.as_ref(),
        params,
        completion,
    )? {
        return Ok(false);
    }
    // The early conjuncts whose reading completed at this binding
    // (`WalkState::early`): a failed one drops the accept — the prefix
    // behind it enumerates no further hops.
    gctx.walk
        .early
        .holds_at(graph, &state.row, node.variable.as_ref(), params)
}

/// The body-boundary accept — the iteration walk's first-node bind, the
/// admission-then-bind conjunction as its own named policy, narrowed to
/// the two inputs it reads: the boundary rebinding runs before the body
/// walk binds anything else, so the accept pipeline's later stages (the
/// node's inline `WHERE`, the early conjuncts) have nothing to read yet
/// and run at their own sites — the element walk's node arm for the
/// `WHERE`, the descent for the early conjuncts. The one spelling of the
/// conjunction: the accept pipeline reads it as its prefix, the
/// quantified arm's body build as its boundary bind, and the start loop
/// as its candidate admission.
pub(super) fn gpm_bind_boundary_node(
    graph: &ExecGraph<'_>,
    params: &BTreeMap<String, Value>,
    node: &NodePattern,
    id: NodeId,
    row: &mut Row,
) -> Result<bool, relate_core::Error> {
    Ok(node_ok(graph, id, node, row, params)? && gpm_bind_node(graph, node, id, row))
}

/// The target-side spelling of [`gpm_accept_node`]: every expansion's
/// target accept reads this one pipeline over the stop's current node.
pub(super) fn gpm_accept_target(
    gctx: &GpmCtx<'_>,
    state: &mut GpmState,
    target: Option<&NodePattern>,
    completion: Completion,
) -> Result<bool, relate_core::Error> {
    let Some(node) = target else {
        return Ok(true);
    };
    gpm_accept_node(gctx, node, state, completion)
}

/// The clone-free early reject the var-length stops take before copying
/// the state: the decidable half of the node accept
/// ([`node_ok_before_bind`], defined beside `node_ok` — one
/// classification of which part of the accept is sound before the stop's
/// own bindings write anything), answered without the clone the full
/// accept pays. An undecidable pattern (inline properties, a dynamic
/// label expression) answers `false` — the full accept on the cloned
/// state is the only sound check there, and its check can read a name
/// the accepted copy binds first.
pub(super) fn target_rejects_before_clone(
    gctx: &GpmCtx<'_>,
    state: &GpmState,
    target: Option<&NodePattern>,
) -> Result<bool, relate_core::Error> {
    let Some(node) = target else {
        return Ok(false);
    };
    let GpmCtx { graph, params, .. } = *gctx;
    // The three states stay explicit: the decidable half answers the
    // reject (a passing verdict admits, a failing one rejects), an
    // undecidable pattern falls to the full accept on the cloned state —
    // no reject.
    let rejects = match node_ok_before_bind(graph, state.current, node, &state.row, params)? {
        Some(verdict) => !verdict,
        None => false,
    };
    Ok(rejects)
}
