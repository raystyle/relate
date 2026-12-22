//! The per-source score evidence of one COMBINE fetch (ADR-0953): the
//! scores the `SCORE AS` aliases on a COMBINE's weighted sources report,
//! one id-keyed column per aliased source occurrence.
//!
//! Evidence is a read-only by-product of the fusion's own accumulation loop:
//! it never feeds the fused map, the ranks or the window, so a query with
//! aliases fuses to the same ids and score bits as the same query without.
//! A fetch with no aliased source holds no column and charges nothing.

use relate_core::tokens::WorkspaceCharge;
use relate_core::Result;
use relate_names::SmallName;

use crate::hash_seed::{IdMap, IdSet};
use crate::memory::{id_map_heap, ID_SCORE_BUCKET_BYTES};

/// One aliased source's scores: the entity id to the score the source
/// ranked it with (its own SKIP/LIMIT window applied).
type Column = IdMap<i64, f64>;

/// The evidence a COMBINE fetch retains: columns keyed by alias, charged
/// to the workspace pool (ADR-0463) at the live maps' own stride.
pub(super) struct SourceScores {
    columns: Vec<(SmallName, Column)>,
    charge: WorkspaceCharge,
}

impl SourceScores {
    pub(super) fn empty() -> Self {
        Self {
            columns: Vec::new(),
            charge: WorkspaceCharge::empty(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    /// Take a nested COMBINE's already-cut columns over, without copying
    /// an entry, and (when it is aliased) add the nested source's own
    /// `column`. The charge follows the live columns once, after both.
    pub(super) fn adopt(
        &mut self,
        child: &mut Self,
        own: Option<(SmallName, Column)>,
    ) -> Result<()> {
        if child.columns.is_empty() && own.is_none() {
            return Ok(());
        }
        self.columns.append(&mut child.columns);
        self.columns.extend(own);
        // The columns now belong to this fetch: release the child's claim on
        // them before this one is raised, so no column is charged twice.
        child.charge.resize(0)?;
        self.recharge()
    }

    /// Keep only the entities this fetch emits: a nested COMBINE's alias
    /// answers null for an entity its own LIMIT cut, however a sibling
    /// ranks it. Shrinks what the cut freed so the charge settles.
    pub(super) fn retain_emitted(&mut self, emitted: &IdSet<i64>) -> Result<()> {
        for (_, column) in &mut self.columns {
            column.retain(|id, _| emitted.contains(id));
            column.shrink_to_fit();
        }
        self.recharge()
    }

    /// The score the source behind `alias` ranked `id` with, if it did.
    pub(super) fn score(&self, alias: &SmallName, id: i64) -> Option<f64> {
        self.columns
            .iter()
            .find(|(name, _)| name == alias)
            .and_then(|(_, column)| column.get(&id).copied())
    }

    fn recharge(&mut self) -> Result<()> {
        self.charge.resize_with(|| {
            self.columns
                .iter()
                .map(|(_, column)| id_map_heap(column.len(), ID_SCORE_BUCKET_BYTES))
                .sum()
        })
    }
}
