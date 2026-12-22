//! The `<combined specification clause>`'s WRRF fusion: weighted
//! reciprocal rank fusion over the ranked lists of a COMBINE's weighted
//! sources (which may themselves be nested combined specifications),
//! split from the SEARCH driver the way its sibling concerns are
//! (`mod deferred; mod direct; mod growth;`).

use relate_core::tokens::WorkspaceCharge;
use relate_core::{expected_type_detail, value_type_name, Error, Result, Value};
use relate_ir::{Expr, SearchCombineSpec, SearchKind, SearchSpec};
use relate_model::EntityKind;
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::eval;
use crate::exec::candidates::ranked_candidates;
use crate::hash_seed::{IdMap, IdSet};
use crate::memory::{id_map_heap, ID_SCORE_BUCKET_BYTES};
use crate::metrics::{
    CombineSourceRecord, CombineSourceScan, FulltextScanCounters, VectorScanCounters,
};
use crate::row::Row;

use super::source_scores::SourceScores;
use super::{
    candidate_entity_id, invalid_value_type, search_spec_candidates, spec_window, Growth,
    SearchEnv, SearchWindow, SpecCandidates,
};

/// One `<combined specification clause>`'s fused candidates for
/// one incoming row: weighted reciprocal rank fusion (WRRF) over the
/// ranked lists of its weighted sources (which may themselves be nested
/// combined specifications, Example P3). Each source's own list is ranked
/// after its own SKIP/OFFSET/LIMIT window; a source's rank-`i` entry
/// (0-based) contributes `weight / (constant + i + 1)` (the CIP's
/// `weight / (rrfConstant + rankIndex + 1)`), and an entity missing from a
/// source contributes nothing from that source. The fused list is ordered
/// by the fused score (the CIP's documented tie-breaker was removed --
/// implementation-dependent; this engine ties on the entity id,
/// ascending, via [`crate::exec::candidates::ranked_better_cmp`]) and
/// windowed by the combined specification's own optional LIMIT (the n
/// best fused results) through the shared [`TopWindow`].
/// `None`: every source's query evaluated absent.
pub(super) fn combine_candidates(
    env: &SearchEnv<'_>,
    input: &Row,
    combine: &SearchCombineSpec,
    window: SearchWindow,
    binding_var: &relate_names::SmallName,
) -> Result<Option<SpecCandidates>> {
    // Rules 3/4: the dampening constant, default 60.
    let constant = eval_wrrf_number(
        env.ctx,
        input,
        combine.constant_expr.as_deref(),
        60.0,
        "CONSTANT",
    )?;
    let mut kind: Option<EntityKind> = None;
    // The fused scores keyed by entity id, so a later source adds its
    // contribution to the same entity instead of duplicating it —
    // scores only; the entities materialize from the windowed ids at
    // the end, never carried per source.
    let mut fused: IdMap<i64, f64> = IdMap::default();
    // The fused map is retained state sized by its entries, so it is
    // charged like every other retained structure (ADR-0463): exact
    // entries at the map's own bucket stride, resized after each source.
    // A sources-times-fetch-depth prediction is not a bound — a nested
    // combined source without its own LIMIT answers its whole fused set —
    // so the charge follows the live map; the overshoot on a refusal is
    // at most one source's contribution, the fulltext resolve loop's own
    // incremental shape.
    let mut fused_charge = WorkspaceCharge::empty();
    // The `SCORE AS` evidence (ADR-0953): a read-only by-product of the
    // accumulation below, never an input to it — empty and free when no
    // source of this combined specification carries an alias.
    let mut evidence = SourceScores::empty();
    for (ordinal, source) in combine.sources.iter().enumerate() {
        // The PROFILE attribution scope of this source's fetch (ADR-0897
        // §9): armed only under a PROFILE arm, so a plain statement pays
        // one flag read per source.
        let probe = SourceProbe::start(ordinal);
        // An absent source query contributes no ranks -- the CIP's
        // "missing from a source" rule (zero contribution).
        // Each source's own window, stated once for this row (see
        // [`spec_window`]): the fusion fetches with each source's own
        // SKIP and LIMIT, so the clause-level statement does not reach
        // inside.
        let source_window = spec_window(env, input, &source.spec)?;
        let fetched = search_spec_candidates(
            env,
            input,
            &source.spec,
            source_window,
            Growth::Fixed,
            None,
            binding_var,
        )?;
        if let Some(probe) = probe {
            probe.finish(
                &source.spec,
                fetched.as_ref().map_or(0, |f| f.candidates.len()),
            );
        }
        let Some(fetched) = fetched else {
            continue;
        };
        // "Compatibility of indexes": the first source's kind becomes the
        // fused kind; every later source must index that same kind.
        let fused_kind = *kind.get_or_insert(fetched.kind);
        if fused_kind != fetched.kind {
            return Err(invalid_value_type(expected_type_detail(
                fused_kind.display_name(),
                fetched.kind.display_name(),
            )));
        }
        // Rules 1/2: the source weight, default 1 (not normalized).
        let weight =
            eval_wrrf_number(env.ctx, input, source.weight_expr.as_deref(), 1.0, "WEIGHT")?;
        // A source's SKIP pages its own ranked list before the fusion
        // sees it: each source's ranks fix its contributions, so the
        // skipped prefix contributes no ranks. The fetch spans
        // skip+limit (see `search_index_candidates`), so the page keeps
        // the `limit` entries ranked after the SKIP — the same ranks the
        // scan-side offset once selected (ADR-0678). The fused window is
        // the combined specification's own LIMIT below.
        // The aliased source's own scores (a nested source's is its fused
        // score, before this combination's WEIGHT), over the same page.
        let mut own = source
            .score_var
            .clone()
            .map(|alias| (alias, IdMap::default()));
        let mut child_evidence = fetched.source_scores;
        accumulate_source(
            &mut fused,
            &mut own,
            fetched.candidates,
            source_window.skip(),
            (weight, constant),
        )?;
        fused_charge.resize_with(|| id_map_heap(fused.len(), ID_SCORE_BUCKET_BYTES))?;
        evidence.adopt(&mut child_evidence, own)?;
    }
    // The fused stage's PROFILE facts (ADR-0897 §9): the set's size and the
    // bytes the workspace charge holds (zero when no ledger is installed).
    crate::exec::note_combine_fused(fused.len() as u64, fused_charge.bytes());
    let Some(kind) = kind else {
        return Ok(None);
    };
    // The accumulate phase ends and the rank/window phase begins —
    // the binding name says so. The canonical bounded collector keeps
    // the n best fused results ([`TopWindow`]'s own contract: score
    // descending, id ascending on ties) without ever holding the whole
    // fused set sorted — the window is the caller's once-stated fused
    // window (see [`spec_window`]).
    let mut top = window.top_window(0, fused.len());
    for (id, score) in &fused {
        top.push(*score, *id);
    }
    // The windowed survivors materialize through the one ranked
    // composition (exec::candidates) with the fused kind.
    let ranked = top.into_sorted_rows();
    // This fetch's emitted entities bound its evidence: the fused LIMIT
    // cuts an entity's aliases to null, a nested combination's included.
    if !evidence.is_empty() && ranked.len() < fused.len() {
        let emitted: IdSet<i64> = ranked.iter().map(|(id, _)| *id).collect();
        evidence.retain_emitted(&emitted)?;
    }
    let candidates = ranked_candidates(env.ctx.graph, kind, ranked);
    Ok(Some(SpecCandidates {
        kind,
        candidates,
        source_scores: evidence,
        // The fused window is a user constraint (keep the n best
        // fused results), not a fetched slice, so it never widens.
        may_widen: false,
    }))
}

/// Adds one source's ranked page to the fused map: the rank-`i` entry after
/// `skip` contributes `weight / (constant + i + 1)`, and an aliased source
/// (`own`) records the score it ranked each entity with — evidence only,
/// never read by the fusion.
fn accumulate_source(
    fused: &mut IdMap<i64, f64>,
    own: &mut Option<(SmallName, IdMap<i64, f64>)>,
    candidates: Vec<(Value, f64)>,
    skip: usize,
    (weight, constant): (f64, f64),
) -> Result<()> {
    for (rank, (candidate, score)) in candidates.into_iter().skip(skip).enumerate() {
        let id = candidate_entity_id(&candidate)?;
        let contribution = weight / (constant + rank as f64 + 1.0);
        fused
            .entry(id)
            .and_modify(|score| *score += contribution)
            .or_insert(contribution);
        if let Some((_, column)) = own.as_mut() {
            column.insert(id, score);
        }
    }
    Ok(())
}

/// One COMBINE source fetch's PROFILE attribution scope (ADR-0897 §9): the
/// path guard that prefixes a nested COMBINE's records with their enclosing
/// ordinals, and the scan-counter snapshots the fetch's delta is read
/// against. Built only while a PROFILE arm is armed (`start` answers `None`
/// otherwise), and read on the coordinator thread after the source's own
/// pool joins, so a scan's counts attribute to exactly the source that ran
/// it. No allocation happens per candidate: the record is one per source
/// fetch.
struct SourceProbe {
    _path: crate::exec::CombinePathGuard,
    vector: VectorScanCounters,
    fulltext: FulltextScanCounters,
}

impl SourceProbe {
    fn start(ordinal: usize) -> Option<Self> {
        let path = crate::exec::combine_path_guard(ordinal)?;
        Some(Self {
            _path: path,
            vector: crate::exec::vector_scan_counters(),
            fulltext: crate::exec::fulltext_scan_counters(),
        })
    }

    /// Fold this source's record into the clause's COMBINE profile. An
    /// index source attributes the delta of its own kind's counters; a
    /// nested COMBINE carries the fused list's length alone — its inner
    /// sources' records carry the scans, so no scan counts twice.
    fn finish(self, spec: &SearchSpec, candidates: usize) {
        let (index, scan) = match spec {
            SearchSpec::Index(index) => {
                let scan = match index.kind {
                    SearchKind::Vector => CombineSourceScan::Vector(
                        crate::exec::vector_scan_counters().since(self.vector),
                    ),
                    SearchKind::Fulltext => CombineSourceScan::Fulltext(
                        crate::exec::fulltext_scan_counters().since(self.fulltext),
                    ),
                };
                (Some(index.index_name.clone()), scan)
            }
            SearchSpec::Combine(_) => (None, CombineSourceScan::Combine),
        };
        crate::exec::note_combine_source(CombineSourceRecord {
            path: crate::exec::combine_path(),
            index,
            candidates: candidates as u64,
            scan,
        });
    }
}

/// Evaluates a combined specification's control expression (a WEIGHT or
/// the WRRF WITH CONSTANT) with its absent-expression default: the one
/// stated policy for "an absent control expression takes this default" —
/// present, the value is INTEGER NOT NULL or FLOAT NOT NULL, at least 0
/// and at most Java's `Integer.MAX_VALUE` (2147483647); any other value
/// (NULL included) is the authored invalid-type error.
fn eval_wrrf_number(
    ctx: ExecCtx<'_>,
    input: &Row,
    expr: Option<&Expr>,
    default: f64,
    clause: &str,
) -> Result<f64> {
    let Some(expr) = expr else {
        return Ok(default);
    };
    let ExecCtx { graph, params, .. } = ctx;
    let value = eval(graph, input, expr, params)?;
    let number = match &value {
        Value::Int(number) => *number as f64,
        Value::Float(number) => *number,
        _ => {
            return Err(invalid_value_type(format!(
                "{} (SEARCH {clause})",
                expected_type_detail(
                    "INTEGER NOT NULL or FLOAT NOT NULL",
                    &value_type_name(&value),
                )
            )))
        }
    };
    if !(0.0..=f64::from(i32::MAX)).contains(&number) {
        return Err(Error::syntax(format!(
            "NumberOutOfRange: SEARCH {clause} must be between 0 and 2147483647"
        )));
    }
    Ok(number)
}
