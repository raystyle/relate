//! The prepared half of the morsel pipeline's cross-slot filters: the
//! raw→prepared compilation ([`PreparedCrossFilter::prepare`], the
//! type-slot interning it owns) — one variant-switching constructor
//! that touches no runtime state, split from the evaluation half
//! (`morsel_cross_filter.rs`: the stage partition, the CSR
//! `EdgeExists`/`HopExists` probes) so a reader judges each half
//! without scanning the other.

use relate_core::Result;
use relate_ir::{Direction, NodePattern};

use crate::ctx::ExecCtx;
use crate::eval::slot_pred::SlotPred;
use crate::exec::kernels::matcher::CrossSlotFilter;
use crate::exec::kernels::program::InternedLabels;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::store::RelTypes;

/// One cross-slot filter prepared with resolved labels, relationship types,
/// and a deduplicated [`CsrCache`] type slot.
pub(super) enum PreparedCrossFilter<'a> {
    SlotPred(SlotPred),
    EdgeExists {
        slot_a: usize,
        slot_b: usize,
        dir: Direction,
        type_slot: u16,
        types: RelTypes,
        labels_a: InternedLabels<'a>,
        labels_b: InternedLabels<'a>,
        negated: bool,
    },
    HopExists {
        slot_a: usize,
        dir: Direction,
        type_slot: u16,
        types: RelTypes,
        labels_a: InternedLabels<'a>,
        target_filter: Box<PreparedNodeFilter<'a>>,
        negated: bool,
    },
}

impl<'a> PreparedCrossFilter<'a> {
    /// Ordering priority inside a stage: pure node-id comparisons run first
    /// (zero store reads), then property-reading `SlotPred`s, then CSR probes.
    #[inline]
    pub(super) fn eval_priority(&self) -> u8 {
        match self {
            Self::SlotPred(pred) if pred.is_id_only() => 0,
            Self::SlotPred(_) => 1,
            Self::EdgeExists { .. } | Self::HopExists { .. } => 2,
        }
    }

    /// Prepare one raw cross-slot filter for the pipeline window whose
    /// node slots `shift` translates (an original slot below the window
    /// errors), interning an `EdgeExists`/`HopExists` probe's
    /// relationship types into a deduplicated [`CsrCache`] slot of
    /// `unique_types`. The variant invariants and error gates live
    /// here, beside the type they build — the endpoint label resolves
    /// ride [`InternedLabels::resolve_servable`], whose decline names
    /// the upstream servable gate a regression broke. The stage
    /// classification is the raw filter's own `max_slot` — `shift` is
    /// monotone, so the caller shifts that one value; the prepared
    /// form never re-derives it.
    pub(super) fn prepare(
        raw: &'a CrossSlotFilter<'a>,
        ctx: ExecCtx<'_>,
        shift: &impl Fn(usize) -> Result<usize>,
        unique_types: &mut Vec<RelTypes>,
    ) -> Result<Self> {
        // Each arm shifts only the slots its variant has — `HopExists`
        // carries one, so no phantom second slot is computed or validated.
        // The one endpoint resolve spelling both edge-shaped arms read.
        let endpoint = |np: &'a NodePattern| InternedLabels::resolve_servable(ctx, np);
        let mut alloc_type_slot = |types: &RelTypes| -> Result<u16> {
            let pos = unique_types
                .iter()
                .position(|t| t == types)
                .unwrap_or_else(|| {
                    let pos = unique_types.len();
                    unique_types.push(types.clone());
                    pos
                });
            u16::try_from(pos).map_err(|_| {
                relate_core::Error::semantic("cross-slot filter type slots exceed u16")
            })
        };
        match raw {
            CrossSlotFilter::SlotPred(pred) => Ok(Self::SlotPred(pred.shift_slots(shift)?)),
            CrossSlotFilter::EdgeExists {
                slot_a,
                slot_b,
                rel,
                dir,
                node_a,
                node_b,
                negated,
            } => {
                let types = ctx.graph.rel_types_of(rel);
                let type_slot = alloc_type_slot(&types)?;
                Ok(Self::EdgeExists {
                    slot_a: shift(*slot_a)?,
                    slot_b: shift(*slot_b)?,
                    dir: *dir,
                    type_slot,
                    types,
                    labels_a: endpoint(node_a)?,
                    labels_b: endpoint(node_b)?,
                    negated: *negated,
                })
            }
            CrossSlotFilter::HopExists {
                slot_a,
                rel,
                dir,
                node_a,
                target,
                negated,
            } => {
                let types = ctx.graph.rel_types_of(rel);
                let type_slot = alloc_type_slot(&types)?;
                let target_filter = Box::new(PreparedNodeFilter::prepare(ctx, target)?);
                Ok(Self::HopExists {
                    slot_a: shift(*slot_a)?,
                    dir: *dir,
                    type_slot,
                    types,
                    labels_a: endpoint(node_a)?,
                    target_filter,
                    negated: *negated,
                })
            }
        }
    }
}
