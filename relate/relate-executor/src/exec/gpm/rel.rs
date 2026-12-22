//! Relationship pattern element expansion (the machine's rel arm, ADR-0758):
//! one hop level's dispatch (`rel_entry`: the stop-offer, the bounds gate,
//! the neighbor loop), hop admission (`rel_admission_ok`), and level finish
//! (`rel_finish_level`).

use relate_core::{RelId, Result};
use relate_ir::RelPattern;

use crate::exec::completion::Completion;
use crate::graph::PeerHop;
use crate::pattern_walk::{RelFilter, RelHop};

use super::walk::{ChargeKind, Frame, FrameStack, RelExpansion, RelLevel, RelPhase, StepFrame};
use super::{
    gpm_accept_target, gpm_bind_rel, rel_edge_ok, target_rejects_before_clone, GpmCtx, GpmState,
    HopFrame,
};

pub(super) fn rel_entry<'a>(
    gctx: &'a GpmCtx<'a>,
    stack: &mut FrameStack<'a>,
    budget: &mut crate::pattern_walk::TrailWalkBudget,
) -> Result<()> {
    let Some(Frame::Rel(level)) = stack.pop() else {
        unreachable!("the rel arm runs with a rel level on top");
    };
    let (prefix, phase) = level.split();
    match phase {
        RelPhase::Entry(state) => {
            let continuation = rel_accepted_stop(gctx, &prefix.exp, prefix.hops, &state)?;
            stack.push(Frame::Rel(prefix.with_phase(RelPhase::Armed(state))));
            if let Some(step) = continuation {
                stack.push(Frame::Step(step));
            }
            Ok(())
        }
        RelPhase::Armed(state) => {
            if prefix.hops >= prefix.exp.bounds.1 {
                if let Some(hop) = prefix.opened_by {
                    rel_finish_level(stack, hop, state);
                }
                return Ok(());
            }
            let cursor = gctx.graph.hop_cursor(
                state.current,
                prefix.exp.rel.direction,
                &prefix.exp.filter.types,
            );
            stack.add_charge(ChargeKind::Neighbors, cursor.retained_bytes());
            stack.push(Frame::Rel(
                prefix.with_phase(RelPhase::Loop { state, cursor }),
            ));
            Ok(())
        }
        RelPhase::Loop {
            mut state,
            mut cursor,
        } => {
            let old_bytes = cursor.retained_bytes();
            let hop = cursor.next_hop(gctx.graph)?;
            let new_bytes = cursor.retained_bytes();
            stack.replace_charge(ChargeKind::Neighbors, old_bytes, new_bytes);
            let Some(PeerHop { peer, rid }) = hop else {
                stack.sub_charge(ChargeKind::Neighbors, cursor.retained_bytes());
                if let Some(hop) = prefix.opened_by {
                    rel_finish_level(stack, hop, state);
                }
                return Ok(());
            };
            let completion = prefix.exp.admission_completion(gctx);
            gctx.graph.cancel_tick()?;
            budget.charge()?;
            let admitted = !(gctx.walk.enforce_unique && state.used.contains(&rid))
                && rel_admission_ok(
                    gctx,
                    &mut state,
                    prefix.exp.rel,
                    prefix.exp.filter,
                    completion,
                    rid,
                )?;
            if !admitted {
                stack.push(Frame::Rel(
                    prefix.with_phase(RelPhase::Loop { state, cursor }),
                ));
                return Ok(());
            }
            gctx.walk.tallies.walk();
            let hop = state.push_hop(gctx.graph, rid, peer);
            let child = RelLevel::descended(prefix.exp, prefix.hops + 1, Some(hop), state);
            stack.push(Frame::Rel(
                prefix.with_phase(RelPhase::WaitingChild { cursor }),
            ));
            stack.push(Frame::Rel(child));
            Ok(())
        }
        RelPhase::WaitingChild { .. } => {
            unreachable!("a WaitingChild rel level never runs while its child holds the state")
        }
    }
}

pub(super) fn rel_finish_level<'a>(stack: &mut FrameStack<'a>, hop: HopFrame, mut state: GpmState) {
    hop.pop(&mut state);
    match stack.pop() {
        Some(Frame::Rel(parent)) => {
            let (parent_prefix, RelPhase::WaitingChild { cursor }) = parent.split() else {
                unreachable!("a hop-opened rel level finishes on a WaitingChild parent");
            };
            stack.push(Frame::Rel(
                parent_prefix.with_phase(RelPhase::Loop { state, cursor }),
            ));
        }
        _ => unreachable!("a hop-opened rel level finishes on a WaitingChild parent"),
    }
}

/// The per-neighbor rel admission pipeline — the type-expression label
/// match and the property-map comparison (the classic walker's own
/// spelling of the pair, `rel_edge_ok`: the type through the rel's stub,
/// the wanted property entries read key by key — never the full record,
/// LABS-853), then the inline `WHERE` (with the rel variable bound to
/// its stub for the predicate's read — property reads go through the
/// graph, `prop`'s graph-first policy) — the one spelling the walk's
/// per-neighbor loop reads; the classic walker reads the same
/// `rel_edge_ok` beside `static_rel_type_ok` (`hop_candidate`). Both
/// engines enumerate by the element's static `types` (interned ids,
/// LABS-801): the resolved `filter` is the walk's once-computed verdict,
/// and `rel_edge_ok` reads it through the `RelHop` carrier.
pub(super) fn rel_admission_ok(
    gctx: &GpmCtx<'_>,
    state: &mut GpmState,
    rel: &RelPattern,
    filter: &RelFilter,
    completion: Completion,
    rid: RelId,
) -> Result<bool> {
    let GpmCtx { graph, params, .. } = *gctx;
    if !rel_edge_ok(
        graph,
        rid,
        RelHop {
            pattern: rel,
            filter,
        },
        &state.row,
        params,
    )? {
        return Ok(false);
    }
    // The rel's optional inline `WHERE`, the one per-edge spelling
    // (`rel_inline_where_ok`): the absent gate and the stub row live
    // there; this site's delta is the readiness fold, deferring an
    // unready predicate — or, before the path completes, a raising one —
    // to the completion check.
    let deferred = &mut state.deferred;
    crate::pattern_walk::rel_inline_where_ok(
        graph,
        &state.row,
        rel,
        rid,
        |predicate_row, predicate| {
            deferred.admit_inline_where(graph, predicate_row, Some(predicate), params, completion)
        },
    )
}

fn rel_accepted_stop(
    gctx: &GpmCtx<'_>,
    exp: &RelExpansion<'_>,
    hops: u32,
    state: &GpmState,
) -> Result<Option<StepFrame>> {
    if hops < exp.bounds.0 || target_rejects_before_clone(gctx, state, exp.target)? {
        return Ok(None);
    }
    let GpmCtx { graph, params, .. } = *gctx;
    let mut accepted = state.clone();
    let bound = gpm_bind_rel(graph, &mut accepted.row, exp.rel, &state.rels[exp.base..]);
    if bound
        && gctx
            .walk
            .early
            .holds_at(graph, &accepted.row, exp.rel.variable.as_ref(), params)?
        && gpm_accept_target(gctx, &mut accepted, exp.target, exp.stop_completion(gctx))?
    {
        Ok(Some(StepFrame::new(exp.seq, exp.continue_at, accepted)))
    } else {
        Ok(None)
    }
}
