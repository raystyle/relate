//! Per-stage hoisted state shared across streaming batches of a read-only
//! `MATCH` stage (`MatchStageCache`) and schema-keyed `match_scope` caching
//! (`ScopeCache`).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::rc::Rc;

use relate_ir::{Expr, MatchMode, PathPattern};

use crate::frontier_decline::FrontierDeclineReason;
use crate::overlay::ExecGraph;
use crate::recency::RecencySlots;
use crate::row::{Row, SchemaKey};

use super::one_path::ResolvedPatterns;
use super::pushdown::{flatten_and_owned, match_scope};

const SCOPE_CACHE_CAP: NonZeroUsize = NonZeroUsize::new(4).expect("4 is non-zero");

struct ScopeEntry {
    schema: SchemaKey,
    scope: Rc<HashSet<String>>,
}

/// Per-schema cache of `match_scope(graph, row, patterns)` so entering rows
/// sharing an interned `Arc<RowSchema>` borrow the cached scope instead of
/// allocating a fresh `HashSet<String>` per row.
pub(crate) struct ScopeCache(RefCell<RecencySlots<ScopeEntry>>);

impl Default for ScopeCache {
    fn default() -> Self {
        Self(RefCell::new(RecencySlots::new(SCOPE_CACHE_CAP)))
    }
}

impl ScopeCache {
    pub(crate) fn get_or_insert(
        &self,
        graph: &ExecGraph<'_>,
        row: &Row,
        patterns: &[PathPattern],
    ) -> Rc<HashSet<String>> {
        let mut slots = self.0.borrow_mut();
        if let Some(hit) = slots.hit(|e| e.schema.is(row)) {
            return Rc::clone(&hit.scope);
        }
        let scope = Rc::new(match_scope(graph, row, patterns));
        slots.insert(ScopeEntry {
            schema: row.schema_key(),
            scope: Rc::clone(&scope),
        });
        scope
    }
}

/// Single sticky structural-decline slot: `Some(reason)` once a rung has
/// structurally declined for this stage, `None` otherwise. Reads and writes
/// are gated on `!stood_down` so test stand-down hooks never poison or
/// bypass the slot.
pub(crate) struct DeclineSlot<R: Copy = ()>(Cell<Option<R>>);

impl<R: Copy> Default for DeclineSlot<R> {
    fn default() -> Self {
        Self(Cell::new(None))
    }
}

impl<R: Copy> DeclineSlot<R> {
    /// Returns the cached decline payload when `stood_down` is false and
    /// this slot has recorded a structural decline.
    pub(crate) fn declined(&self, stood_down: bool) -> Option<R> {
        (!stood_down).then(|| self.0.get()).flatten()
    }

    /// Whether this slot has recorded a structural decline (and is not stood down).
    pub(crate) fn is_declined(&self, stood_down: bool) -> bool {
        self.declined(stood_down).is_some()
    }

    /// Record a structural decline payload when neither `stood_down` nor
    /// row-dependent (`structural == true`).
    pub(crate) fn record(&self, stood_down: bool, structural: bool, reason: R) {
        if structural && !stood_down {
            self.0.set(Some(reason));
        }
    }
}

/// Sticky structural decline slots shared across batches of one streaming
/// `MATCH` stage — one uniform slot type for every rung.
#[derive(Default)]
pub(crate) struct StageDeclines {
    pub(crate) frontier: DeclineSlot<Option<FrontierDeclineReason>>,
    pub(crate) ms_bfs_match: DeclineSlot,
    pub(crate) batch_exists: DeclineSlot,
}

/// Per-stage hoisted state shared across all streaming batches of one
/// read-only `Transform::Match` stage (never across write clauses or
/// statements): flattened `WHERE` conjuncts, resolved patterns (carrying
/// `WalkPlans` and `RouteCaches`), schema-keyed scopes, and sticky structural
/// decline slots for operators that cannot apply to the clause's shape.
pub(crate) struct MatchStageCache<'a> {
    pub(crate) conjuncts: Vec<Expr>,
    pub(crate) resolved: ResolvedPatterns<'a>,
    pub(crate) scopes: ScopeCache,
    pub(crate) declines: StageDeclines,
}

impl<'a> MatchStageCache<'a> {
    pub(crate) fn new(
        graph: &ExecGraph<'_>,
        patterns: &'a [PathPattern],
        match_mode: MatchMode,
        where_clause: Option<&Expr>,
    ) -> Self {
        Self {
            conjuncts: where_clause.map(flatten_and_owned).unwrap_or_default(),
            resolved: ResolvedPatterns::resolve(graph, patterns, match_mode),
            scopes: ScopeCache::default(),
            declines: StageDeclines::default(),
        }
    }
}
