//! Head-hop and both-end degree-count plans for `k >= 2` chains (ADR-0739).
//!
//! Both plans fold `hops[0]` into an `O(1)` per-node weight on slot 1 via one
//! shared [`prove_head_hop`] helper, avoiding duplicate prologue checks and
//! double rel-type lookups.

use relate_ir::Direction;
use relate_names::RelTypeId;

use crate::ctx::ExecCtx;
use crate::overlay::ExecGraph;

use super::super::kernels::matcher::Chain;
use super::{intersect_type_ids, ProvenHop, TerminalHopCount};

/// Typed overlap between `hops[0]`'s relationship types and `hops[1..]`:
/// `Shared` always holds a non-empty sorted vector.
enum TailOverlap {
    Disjoint,
    Shared(Vec<RelTypeId>),
}

/// Result of proving that `hops[0]` of a chain can be folded into an `O(1)`
/// degree weight on slot 1, paired with its typed [`TailOverlap`].
struct HeadHopProof {
    head: ProvenHop,
    overlap: TailOverlap,
}

fn prove_head_hop(ctx: ExecCtx<'_>, chain: &Chain<'_>) -> Option<HeadHopProof> {
    if chain.hops[0].expand_into.is_some()
        || chain.hops[1..].iter().any(|h| h.expand_into == Some(0))
        || chain.cross_filters.iter().any(|f| f.slots().contains(&0))
    {
        return None;
    }
    let head = ProvenHop::prove(
        ctx,
        chain.hops[0].rel,
        chain.hops[0].traverse.flip(),
        &chain.start,
    )?;
    let mut shared = Vec::new();
    for hop in &chain.hops[1..] {
        let other = ctx.graph.rel_types_of(hop.rel);
        let ids: Vec<RelTypeId> = other.ids()?.collect();
        for tid in intersect_type_ids(&head.type_ids, &ids) {
            if !shared.contains(&tid) {
                shared.push(tid);
            }
        }
    }
    shared.sort_unstable();
    let overlap = if shared.is_empty() {
        TailOverlap::Disjoint
    } else {
        TailOverlap::Shared(shared)
    };
    Some(HeadHopProof { head, overlap })
}

/// Both-end degree-count plan for `k >= 3` chains: folds `hops[0]` into an
/// `O(1)` per-node head weight on slot 1 and `hops[k - 1]` into an `O(1)`
/// [`TerminalHopCount`] on slot `k - 1`, traversing only the `k - 2` middle
/// hops in `MorselPipeline`.
pub(in crate::exec) struct BothEndDegreePlan {
    pub(in crate::exec) head: ProvenHop,
    pub(in crate::exec) terminal: TerminalHopCount,
}

impl BothEndDegreePlan {
    /// Prove that both `hops[0]` and `hops[k - 1]` can be folded into `O(1)`
    /// degrees while `hops[1..(k - 1)]` run in `MorselPipeline`.
    pub(in crate::exec) fn prove(ctx: ExecCtx<'_>, chain: &Chain<'_>) -> Option<Self> {
        if chain.hops.len() < 3 {
            return None;
        }
        let terminal = TerminalHopCount::prove(ctx, chain)?;
        let HeadHopProof { head, overlap } = prove_head_hop(ctx, chain)?;
        if head.write_epoch != terminal.write_epoch() || !matches!(overlap, TailOverlap::Disjoint) {
            return None;
        }
        Some(Self { head, terminal })
    }

    #[inline]
    pub(in crate::exec) fn is_still_valid(&self, graph: &ExecGraph<'_>) -> bool {
        debug_assert_eq!(self.head.write_epoch, self.terminal.write_epoch());
        self.terminal.is_still_valid(graph)
    }
}

/// Head-hop degree-count plan for `k >= 2` chains: folds `hops[0]` into an
/// `O(1)` per-node head weight on slot 1 and runs `hops[1..]` in
/// `MorselPipeline` (batched `NodeBytecode` + parallel work-stealing).
///
/// Exact under `DifferentRelationships` either when `hops[0]`'s relationship
/// types are disjoint from `hops[1..]` (`self_loop_overlap == None`), or when
/// `k == 2` and both hops walk the same directed orientation (where `r1 == r2`
/// can occur only on a self-loop `b == c` whose type is in `self_loop_overlap`).
pub(in crate::exec) struct HeadHopDegreePlan {
    pub(in crate::exec) head: ProvenHop,
    /// Non-empty sorted type IDs shared between `hops[0]` and `hops[1]` when
    /// `k == 2` same-directed and `head.has_self_loops` is true; `None` when no
    /// self-loop overlap is possible.
    pub(in crate::exec) self_loop_overlap: Option<Vec<RelTypeId>>,
}

impl HeadHopDegreePlan {
    pub(in crate::exec) fn prove(ctx: ExecCtx<'_>, chain: &Chain<'_>) -> Option<Self> {
        if chain.hops.len() < 2 {
            return None;
        }
        let HeadHopProof { head, overlap } = prove_head_hop(ctx, chain)?;
        let self_loop_overlap = match overlap {
            TailOverlap::Disjoint => None,
            TailOverlap::Shared(shared)
                if chain.hops.len() == 2
                    && chain.hops[0].traverse == chain.hops[1].traverse
                    && !matches!(chain.hops[0].traverse, Direction::Both) =>
            {
                head.has_self_loops.then_some(shared)
            }
            TailOverlap::Shared(_) => return None,
        };
        Some(Self {
            head,
            self_loop_overlap,
        })
    }

    #[inline]
    pub(in crate::exec) fn is_still_valid(&self, graph: &ExecGraph<'_>) -> bool {
        self.head.is_still_valid(graph)
    }
}
