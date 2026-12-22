//! The companion scan's exact-rerank policy: the stage-1 rerank width and the
//! [`Reranker`] that rescores the overfetch window into the exact window.
//! Split from the scan orchestration in `exec::vector` so the policy has one
//! home. The default scan is the standard design — overfetch by estimated
//! score, rerank the survivors exactly, nothing after (ADR-0801).

use relate_core::Result;

use crate::exec::candidates::{enumerated_node_prop, TopWindow};
use crate::exec::search_filters::PreparedSearchFilter;
use crate::overlay::ExecGraph;
use crate::vector_config::StorableMetric;
use crate::vector_rabitq::{CompanionQuery, Estimate, RowScalars};
use crate::vector_similarity::{value_coords, PreparedQuery};

use super::node_filters_pass;

/// The stride at which both O(rows) exact-rerank loops charge the engine's
/// cancellation window: one [`ExecGraph::cancel_ticks_n`] per chunk routes
/// the sampling policy through the engine's one window (ADR-0111) without a
/// token poll per row.
const CANCEL_CHARGE_ROWS: usize = 1024;

/// Charge the engine's cancellation window when `row` starts a new chunk: the
/// one spelling of the stage-1 and exact-rerank loops' cancellation policy.
pub(super) fn charge_cancel_ticks(graph: &ExecGraph<'_>, row: usize) -> Result<()> {
    if row.is_multiple_of(CANCEL_CHARGE_ROWS) {
        graph.cancel_ticks_n(CANCEL_CHARGE_ROWS)?;
    }
    Ok(())
}

#[cfg(feature = "test-hooks")]
use crate::graph::build_counter::SharedCounter;

/// The process-wide count of rows the exact rerank scored, for the seam that
/// proves the scan stops after the overfetch window (ADR-0801). The crate's
/// `SharedCounter` is the process-wide kit (the scan runs on the facade's
/// worker thread), and the counter lives beside its one writer below. Never
/// compiled into a shipped build.
#[cfg(feature = "test-hooks")]
static RERANKED_ROWS: SharedCounter = SharedCounter::new();

/// The one key the seam counts under: a scan's count is a single reader's
/// concern, and the seam's test binary owns the process, so no per-index key
/// is needed.
#[cfg(feature = "test-hooks")]
const RERANKED_KEY: &str = "companion-reranked";

/// Take the number of rows the companion's exact rerank scored, in this
/// process, resetting it. Read in a test binary that runs this seam's test
/// alone, so no sibling search can bump it between the reset and the read.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn take_vector_companion_reranked_rows() -> u64 {
    RERANKED_ROWS.take(RERANKED_KEY)
}

/// Count one exactly scored row.
#[cfg(feature = "test-hooks")]
fn note_reranked_row() {
    RERANKED_ROWS.bump(RERANKED_KEY);
}

/// Production: the counter does not exist, and the call site keeps no gate
/// of its own (the `note_served` twin's shape).
#[cfg(not(feature = "test-hooks"))]
fn note_reranked_row() {}

/// One companion scan's two stages: [`Self::estimate_window`] keeps the best
/// `expansion x limit` coded rows by estimate, and [`Self::rescore_all`]
/// rescores exactly the ids it is handed (the survivors, then the uncodable
/// carriers) — nothing else scores a row (ADR-0801). Both loops charge the
/// engine's one cancellation window per [`CANCEL_CHARGE_ROWS`]-row chunk
/// (ADR-0111).
pub(super) struct Reranker<'a, 'g, 'f> {
    graph: &'g ExecGraph<'f>,
    property: &'a str,
    metric: StorableMetric,
    query: &'a CompanionQuery,
    prepared: &'a PreparedQuery<'a>,
    filters: &'a [PreparedSearchFilter<'a>],
    limit: usize,
    top: TopWindow,
}

impl<'a, 'g, 'f> Reranker<'a, 'g, 'f> {
    pub(super) fn new(
        graph: &'g ExecGraph<'f>,
        property: &'a str,
        metric: StorableMetric,
        query: &'a CompanionQuery,
        prepared: &'a PreparedQuery<'a>,
        filters: &'a [PreparedSearchFilter<'a>],
        limit: usize,
    ) -> Self {
        Self {
            graph,
            property,
            metric,
            query,
            prepared,
            filters,
            limit,
            top: TopWindow::vector_window(limit),
        }
    }

    /// Stage 1: the estimated window — the best `width` by estimate rank,
    /// `width = expansion x limit` bounded by the coded population. It builds
    /// its own window and mutates none of the reranker's state.
    ///
    /// Under a filter-first survivor mask (ADR-0893) a row's popcount runs
    /// only when the mask holds its id — a non-survivor costs one bit test
    /// — and the lazy filter gate is dropped: the mask is the exact
    /// survivor set, so the window is bit-identical to the score-first
    /// window (top-`width` survivors by estimate under the same total
    /// order), and stage 2's prepared-filter gate stays the admission
    /// authority.
    pub(super) fn estimate_window(
        &self,
        companion: &crate::graph::VectorCompanion,
        expansion: f64,
        mask: Option<&crate::exec::join::semi_mask::SemiMask>,
    ) -> Result<TopWindow> {
        let width = companion_width(expansion, self.limit, companion.len());
        let graph = self.graph;
        let filters = self.filters;
        let (metric, query) = (self.metric, self.query);
        match mask {
            // The mask test runs BEFORE the popcount: a non-survivor row
            // is never estimated. The cancellation charge counts surviving
            // rows; a sparse mask stretches the poll interval over visited
            // rows, but a visited non-survivor costs ~1 ns (one bit test),
            // so the interval stays sub-millisecond at any selectivity.
            Some(mask) => overfetch_fold(
                estimate_rows(
                    companion.rows().filter(|(id, _, _)| mask.contains(*id)),
                    metric,
                    query,
                ),
                width,
                |row| charge_cancel_ticks(graph, row),
                |_| Ok(true),
            ),
            None => overfetch_fold(
                estimate_rows(companion.rows(), metric, query),
                width,
                |row| charge_cancel_ticks(graph, row),
                |id| node_filters_pass(graph, id, filters),
            ),
        }
    }

    /// Stage 2: the exact scores of one id stream — the overfetch survivors
    /// and then the carriers the companion could not code. The engine's
    /// cancellation window is charged once per [`CANCEL_CHARGE_ROWS`]-row
    /// chunk, so a configured width up to the admitted ceiling stays
    /// interruptible without a per-row token poll.
    pub(super) fn rescore_all(&mut self, ids: impl Iterator<Item = i64>) -> Result<()> {
        let graph = self.graph;
        let filters = self.filters;
        let (property, metric, prepared) = (self.property, self.metric, self.prepared);
        let top = &mut self.top;
        exact_fold(
            ids,
            top,
            |row| charge_cancel_ticks(graph, row),
            |id| {
                let score = exact_score(graph, property, metric, prepared, id);
                if score.is_some() {
                    note_reranked_row();
                }
                score
            },
            |id| node_filters_pass(graph, id, filters),
        )
    }

    /// Stage 2 over the estimated window's survivors.
    pub(super) fn rerank_window(&mut self, survivors: TopWindow) -> Result<()> {
        self.rescore_all(survivors.into_sorted_rows().into_iter().map(|(id, _)| id))
    }

    pub(super) fn into_top(self) -> TopWindow {
        self.top
    }
}

/// The one row-to-estimate spelling stage 1's arms share (lazy — the
/// estimate streams into the fold, never collected): [`estimate_row`]
/// mapped over a coded-row stream.
fn estimate_rows<'a>(
    rows: impl Iterator<Item = (i64, &'a [u64], &'a RowScalars)> + 'a,
    metric: StorableMetric,
    query: &'a CompanionQuery,
) -> impl Iterator<Item = (i64, Estimate)> + 'a {
    rows.map(move |(id, bits, scalars)| (id, estimate_row(metric, query, bits, scalars)))
}

/// The metric's estimate of one coded row (the stage-1 rank): the one
/// spelling the scan and the measurement sweep share.
pub(super) fn estimate_row(
    metric: StorableMetric,
    query: &CompanionQuery,
    bits: &[u64],
    scalars: &RowScalars,
) -> Estimate {
    match metric {
        StorableMetric::Cosine => query.cosine(bits, scalars),
        StorableMetric::Euclidean => query.neg_squared_distance(bits, scalars),
    }
}

/// The exact user score of `id`'s stored vector, if the carrier has one.
fn exact_score(
    graph: &ExecGraph<'_>,
    property: &str,
    metric: StorableMetric,
    prepared: &PreparedQuery<'_>,
    id: i64,
) -> Option<f64> {
    let value = enumerated_node_prop(graph, id, property);
    value
        .as_ref()
        .and_then(value_coords)
        .and_then(|coords| coords.score_exact(metric, prepared))
}

/// Stage 1's one fold: the best `width` rows by estimate into a
/// [`TopWindow`], gated by `keep` (the scan's filters; the measurement sweep
/// passes an always-true gate), charging the cancellation window per chunk
/// through `before_row`.
pub(super) fn overfetch_fold(
    rows: impl Iterator<Item = (i64, Estimate)>,
    width: usize,
    mut before_row: impl FnMut(usize) -> Result<()>,
    mut keep: impl FnMut(i64) -> Result<bool>,
) -> Result<TopWindow> {
    let mut survivors = TopWindow::vector_window(width);
    for (row, (id, estimate)) in rows.enumerate() {
        before_row(row)?;
        survivors.push_if_passes(estimate.rank, id, || keep(id))?;
    }
    Ok(survivors)
}

/// Admit one already-scored candidate into `top` under `keep`: the one
/// exact-scan admission rule shared by `exact_fold` (node / companion arms)
/// and `relationship_window`.
pub(super) fn admit_scored(
    top: &mut TopWindow,
    id: i64,
    score: Option<f64>,
    keep: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if let Some(score) = score {
        top.push_if_passes(score, id, keep)?;
    }
    Ok(())
}

/// Stage 2's one fold: score each id exactly into `top`, gated by `keep`,
/// charging the cancellation window per chunk through `before_row`.
pub(super) fn exact_fold(
    ids: impl Iterator<Item = i64>,
    top: &mut TopWindow,
    mut before_row: impl FnMut(usize) -> Result<()>,
    mut score: impl FnMut(i64) -> Option<f64>,
    mut keep: impl FnMut(i64) -> Result<bool>,
) -> Result<()> {
    for (row, id) in ids.enumerate() {
        before_row(row)?;
        admit_scored(top, id, score(id), || keep(id))?;
    }
    Ok(())
}

/// The stage-1 rerank width: `expansion x limit`, at least `limit`, and
/// bounded by `max(population, limit)` — so it never exceeds the coded
/// population when the population can fill the window. The expansion is a
/// validated finite positive value
/// ([`crate::vector_config::COMPANION_MAX_EXPANSION`]); [`TopWindow`] caps
/// its reserved capacity and its heap only ever grows to the population, so
/// an outsized product cannot allocate past the rows.
pub(super) fn companion_width(expansion: f64, limit: usize, population: usize) -> usize {
    let scaled = (expansion * limit as f64).ceil() as usize;
    scaled.max(limit).min(population.max(limit))
}
