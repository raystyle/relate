//! CIP-224/225/278 SEARCH MATCH execution: the per-row source
//! specification machinery -- one index search's candidate window, or a
//! COMBINE's weighted reciprocal rank fusion over two or more (possibly
//! nested) sources -- and the `search_match_clause` entry the executor's
//! dispatch calls. The vector-similarity kernels live in
//! [`crate::vector_similarity`], the vector and fulltext scans'
//! orchestration in [`super::vector`] and [`super::fulltext`], and the
//! shared scan contract — index resolution, entity enumeration, survivor
//! materialization, ranked ordering, bounded top-k window — in
//! [`crate::exec::candidates`]; this module owns the SEARCH clause
//! semantics layered over them.

use std::collections::{BTreeMap, HashSet};

use relate_core::{Error, Result, Value};
use relate_ir::{
    Expr, PathPattern, PatternPayload, SearchClause, SearchIndexSpec, SearchKind, SearchSpec,
};
use relate_model::EntityKind;
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::{eval, eval_row_invariant, filter_rows_where_clause};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::fulltext;
use super::ladder_facts::MatchClauseInputs;
use super::match_clause::bind_pattern_nulls;
use super::pattern_policies::{fold_rows, RowFold};
use super::vector::{self, vector_operand};

mod combine;
mod deferred;
mod direct;
mod growth;
mod source_scores;

use combine::combine_candidates;
use deferred::deferred_search_rows;
use direct::{direct_search_rows, pre_bound_search_rows};
use source_scores::SourceScores;

/// The SEARCH clause's legacy `InvalidValueType` detail channel: the class
/// token is spelled once for the helper's users here, the call site owns
/// only the detail. `candidate_entity_id` raises the same token through the
/// `Error::execution` channel, a different error class, and deliberately
/// spells it inline rather than routing through this helper.
fn invalid_value_type(detail: impl Into<String>) -> Error {
    Error::ty(format!("InvalidValueType: {}", detail.into()))
}

/// The SEARCH binding's entity kind must agree with the index the source
/// queries. The two failures stay distinct: an unbound name (the pattern
/// binds no node/relationship of that spelling — the front admits path
/// names) is not the same mistake as a node binding against a relationship
/// index.
fn check_binding_kind(binding: Option<EntityKind>, index: EntityKind) -> Result<()> {
    match binding {
        Some(kind) if kind == index => Ok(()),
        Some(_) => Err(invalid_value_type(
            "SEARCH binding entity does not match index",
        )),
        None => Err(invalid_value_type(
            "SEARCH binding variable must be bound as a node or relationship",
        )),
    }
}

/// Attach a SEARCH score to `row` under the clause's `SCORE AS` variable.
/// `None` (no score variable) leaves the row untouched; a `Value::Null`
/// score is the OPTIONAL null-row case.
fn attach_score(row: &mut Row, score_var: Option<&SmallName>, score: Value) {
    if let Some(score_var) = score_var {
        row.insert(score_var.to_string(), score);
    }
}

/// Evaluate a SEARCH window expression (`LIMIT` or `SKIP`/`OFFSET`),
/// requiring a non-negative INTEGER within `i32` range.
fn eval_window_int(
    graph: &ExecGraph<'_>,
    input: &Row,
    expr: &Expr,
    params: &BTreeMap<String, Value>,
    clause: &str,
) -> Result<usize> {
    match eval(graph, input, expr, params)? {
        Value::Int(value) if (0..=i32::MAX as i64).contains(&value) => Ok(value as usize),
        _ => Err(Error::syntax(format!(
            "NumberOutOfRange: SEARCH {clause} must be an INTEGER NOT NULL"
        ))),
    }
}

/// What one SEARCH clause's scans share: the execution context, the
/// fulltext corpora (built on the first scan of an index and reused by every
/// later row and growth round of the clause) and the clause's declared
/// COMBINE source aliases, resolved once before the row loop.
pub(super) struct SearchEnv<'a> {
    ctx: ExecCtx<'a>,
    corpora: fulltext::CorpusMemo,
    /// The clause's `SCORE AS` aliases on COMBINE sources, in query order
    /// (ADR-0953): every row of the clause carries exactly these columns,
    /// null where the source did not rank the entity.
    source_aliases: Vec<&'a SmallName>,
}

impl SearchEnv<'_> {
    /// Bind every declared source alias on `row` to the score its source
    /// ranked the entity `id` with, null where it did not — the standalone
    /// SEARCH's rule. The declared list is the one set of columns a row
    /// carries.
    fn attach_source_scores(&self, row: &mut Row, scores: &SourceScores, id: i64) {
        for alias in &self.source_aliases {
            let score = scores.score(alias, id).map_or(Value::Null, Value::Float);
            alias.with_str(|name| row.insert_name(name, score));
        }
    }

    /// The OPTIONAL null row's half: every declared alias null.
    fn bind_source_nulls(&self, row: &mut Row) {
        for alias in &self.source_aliases {
            alias.with_str(|name| row.insert_name(name, Value::Null));
        }
    }
}

/// What an un-deferred row source reads about its MATCH clause: the clause's
/// own inputs (the one bundle the match ladder takes), the binding's kind
/// resolved once, and the SEARCH clause itself.
struct RowSourceCtx<'a> {
    clause: MatchClauseInputs<'a>,
    binding_kind: Option<EntityKind>,
    search: &'a SearchClause,
}

/// What one fetch answers, from either producer — an index scan's ranked
/// candidate list or a fused rank list: the entity kind the source
/// served, the `(entity, score)` rows best-first, and whether a wider
/// fetched window could reach a candidate the current one cannot. The
/// caller's window is deliberately absent — every caller holds the
/// [`SearchWindow`] it stated for the row, so a fetch result never
/// echoes it back.
pub(super) struct SpecCandidates {
    kind: EntityKind,
    candidates: Vec<(Value, f64)>,
    /// The `SCORE AS` evidence of a COMBINE fetch's emitted candidates
    /// (ADR-0953); empty for an index fetch and for an unaliased COMBINE.
    source_scores: SourceScores,
    /// For an index fetch: `true` when the fetch filled its depth, so a
    /// wider fetch may reach deeper candidates and the growth loop
    /// continues; `false` when the scan is exhausted or the source
    /// cannot widen, and the loop stops. A fused rank list is a fixed
    /// window, so the fusion always answers `false`.
    may_widen: bool,
}

/// The OPTIONAL rule's null row for one input row: the pattern's bound
/// variables nulled, the score column (if named) nulled -- the one shape
/// `search_match_clause` emits for an input row its sources left unmatched.
fn optional_null_row(
    env: &SearchEnv<'_>,
    mut row: Row,
    patterns: &[PathPattern],
    score_var: Option<&SmallName>,
) -> Row {
    bind_pattern_nulls(&mut row, patterns);
    attach_score(&mut row, score_var, Value::Null);
    env.bind_source_nulls(&mut row);
    row
}

/// The growth demand one fetch carries: the growth loops widen an index
/// source's fetched depth by the widening so far ([`Growth::Widen`]) so a
/// value the pattern filtered out can be replaced by the next-ranked one;
/// the fusion's source fetches are fixed-window ([`Growth::Fixed`]) — a
/// fused list never widens, so the growth demand lives on the index arm
/// alone, never dropped by the combine arm.
#[derive(Clone, Copy, Debug)]
pub(super) enum Growth {
    /// A fixed-window fetch: no widening (the fusion's source fetches).
    Fixed,
    /// A growth loop's first fetch: the window's own depth, nothing widened
    /// yet.
    First,
    /// A growth loop's later round: widen the index fetch by this many
    /// (non-zero) entries past the window.
    Widen(usize),
}

impl Growth {
    /// The demand of a growth loop's round with `extra` entries of widening:
    /// the first fetch at none, a later round otherwise.
    fn round(extra: usize) -> Self {
        if extra == 0 {
            Growth::First
        } else {
            Growth::Widen(extra)
        }
    }

    /// The extra-candidate budget this demand adds to an index fetch.
    fn extra_candidates(self) -> usize {
        match self {
            Growth::Fixed | Growth::First => 0,
            Growth::Widen(extra) => extra,
        }
    }

    /// Whether this fetch starts its query: every fetch but a growth loop's
    /// widening re-run of one already issued.
    fn is_first_fetch(self) -> bool {
        match self {
            Growth::Fixed | Growth::First => true,
            Growth::Widen(_) => false,
        }
    }
}

/// The candidates one `<source specification clause>` yields for
/// one incoming row of the driving table, ranked best-first
/// ([`crate::exec::candidates::ranked_better_cmp`]'s order: score
/// descending, entity id ascending). `None`: the source's query
/// evaluated absent (a NULL or non-list VECTOR query), so the source
/// contributes no rows -- the caller applies the OPTIONAL rule, exactly
/// as the pre-CIP-278 top-level index path did.
///
/// `bound` restricts a standalone fulltext source to one pre-bound entity
/// ([`crate::exec::fulltext::pre_bound_id`] owns when and how); every other
/// caller passes `None`.
fn search_spec_candidates(
    env: &SearchEnv<'_>,
    input: &Row,
    spec: &SearchSpec,
    window: SearchWindow,
    growth: Growth,
    bound: Option<i64>,
    binding_var: &SmallName,
) -> Result<Option<SpecCandidates>> {
    match spec {
        SearchSpec::Index(index) => {
            search_index_candidates(env, input, index, window, growth, bound, binding_var)
        }
        // A combined specification's fused list is a fixed window: its
        // sources' LIMITs are fusion inputs that fix each source's ranks,
        // and its fused results never widen — no growth reaches it.
        SearchSpec::Combine(combine) => {
            combine_candidates(env, input, combine, window, binding_var)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchWindow {
    Paged { skip: usize, limit: usize },
    Unbounded,
}

impl SearchWindow {
    pub(super) fn skip(self) -> usize {
        match self {
            Self::Paged { skip, .. } => skip,
            Self::Unbounded => 0,
        }
    }

    pub(super) fn limit(self) -> Option<usize> {
        match self {
            Self::Paged { limit, .. } => Some(limit),
            Self::Unbounded => None,
        }
    }

    pub(super) fn satisfied(self, survivors: usize) -> bool {
        self.limit().is_some_and(|limit| survivors >= limit)
    }

    pub(super) fn empty_for_one_entity(self) -> bool {
        self.skip() > 0 || self.satisfied(0)
    }

    pub(super) fn has_enough_survivors(self, survivors: usize) -> bool {
        self.limit()
            .is_some_and(|limit| survivors >= self.skip().saturating_add(limit))
    }

    pub(super) fn widen_base(self) -> usize {
        self.limit().unwrap_or(1)
    }

    pub(super) fn widen_base_with_skip(self) -> usize {
        self.limit()
            .map_or(1, |limit| self.skip().saturating_add(limit))
    }

    pub(super) fn top_window(self, skip: usize, total: usize) -> super::candidates::TopWindow {
        super::candidates::TopWindow::new(skip, self.limit().unwrap_or(total))
    }
}

fn spec_window(env: &SearchEnv<'_>, input: &Row, spec: &SearchSpec) -> Result<SearchWindow> {
    let ExecCtx { graph, params, .. } = env.ctx;
    match spec {
        SearchSpec::Index(index) => {
            let limit = eval_window_int(graph, input, &index.limit_expr, params, "LIMIT")?;
            let skip = match &index.offset_expr {
                Some(expr) => eval_window_int(graph, input, expr.as_ref(), params, "SKIP/OFFSET")?,
                None => 0,
            };
            Ok(SearchWindow::Paged { skip, limit })
        }
        SearchSpec::Combine(combine) => {
            let limit = match &combine.limit_expr {
                Some(expr) => eval_window_int(graph, input, expr, params, "LIMIT")?,
                None => return Ok(SearchWindow::Unbounded),
            };
            Ok(SearchWindow::Paged { skip: 0, limit })
        }
    }
}

fn search_index_candidates(
    env: &SearchEnv<'_>,
    input: &Row,
    index: &SearchIndexSpec,
    window: SearchWindow,
    growth: Growth,
    bound: Option<i64>,
    binding_var: &SmallName,
) -> Result<Option<SpecCandidates>> {
    let ExecCtx { graph, params, .. } = env.ctx;
    let SearchWindow::Paged { skip, limit } = window else {
        return Err(Error::internal(
            "index search source requires a bounded window",
        ));
    };
    let fetch_depth = skip
        .saturating_add(limit)
        .saturating_add(growth.extra_candidates());
    // The FOR expression is the query for both kinds — evaluated once,
    // each arm only interprets the resulting value.
    let query = eval(graph, input, &index.for_expr, params)?;
    let (kind, candidates, widenable) = match index.kind {
        SearchKind::Vector => {
            let Some(query) = vector_operand(&query)? else {
                return Ok(None);
            };
            // The scan orchestration (index resolution, per-row filter
            // preparation, the similarity scan, survivor materialization)
            // lives in `exec/vector.rs` — the fulltext arm's twin; this
            // arm states only the growth-loop depth it asks for. The
            // binding variable rides along for the filter-first pre-filter's
            // synthesized conjuncts.
            let (kind, candidates) =
                vector::index_candidates(env.ctx, index, binding_var, input, &query, fetch_depth)?;
            (kind, candidates, true)
        }
        SearchKind::Fulltext => {
            // CIP-225: the fulltext query is a STRING (the per-index
            // analyzer decides its tokenization); the operand read is
            // `fulltext::operand`, the vector arm's `vector_operand` twin.
            let Some(query) = fulltext::operand(&query)? else {
                return Ok(None);
            };
            // The fulltext scan orchestration (index resolution,
            // analyzers, live BM25, the inner WHERE's single-stage gate)
            // lives beside `fulltext::search` in `exec/fulltext.rs`;
            // this arm states only the growth-loop depth it asks for.
            let (kind, candidates) = fulltext::index_candidates(
                env.ctx,
                &env.corpora,
                input,
                index,
                query,
                fetch_depth,
                bound,
            )?;
            // One read of the declared index (ADR-0957) per query, not per
            // fetch: a growth round re-runs the same query at a wider depth,
            // so only the first fetch counts. A query that failed to resolve
            // or parse returned above and counts nothing.
            if growth.is_first_fetch() {
                env.ctx.graph.record_fulltext_read(&index.index_name);
            }
            // A fetch restricted to one pre-bound entity cannot widen: its
            // candidate set is that entity, which the first round holds.
            (kind, candidates, bound.is_none())
        }
    };
    // `true` when the fetch filled its depth, so a wider fetch may reach
    // deeper candidates and the growth loop continues; `false` when the
    // scan is exhausted (fewer passing candidates than the depth) or the
    // source cannot widen, and the loop stops.
    let may_widen = widenable && candidates.len() == fetch_depth;
    Ok(Some(SpecCandidates {
        kind,
        candidates,
        source_scores: SourceScores::empty(),
        may_widen,
    }))
}

/// The entity id of one search candidate -- the WRRF fusion key. A
/// non-entity candidate is the same catalog-drift contract the candidate
/// seek already carries, not a silently skipped entry.
fn candidate_entity_id(candidate: &Value) -> Result<i64> {
    match candidate {
        Value::Node(node) => Ok(node.id),
        Value::Relationship(rel) => Ok(rel.id),
        _ => Err(Error::execution(
            "InvalidValueType: SEARCH candidate is not a node or relationship",
        )),
    }
}

/// Whether the SEARCH source specification reads a variable this MATCH's
/// own pattern binds (a sibling component, `(seed:Person), (p:Person)
/// SEARCH p IN (… FOR seed.bio …)`). Such a source cannot be evaluated
/// against the incoming row; the clause then matches the pattern first and
/// filters the bound binding variable against the per-row candidate list.
fn search_reads_pattern(search: &SearchClause, patterns: &[PathPattern]) -> bool {
    let mut pattern_names = HashSet::new();
    for pattern in patterns {
        relate_ir::path_pattern_mentions(pattern, &mut pattern_names);
    }
    let mut spec_vars = HashSet::new();
    for expr in search.spec.exprs() {
        relate_ir::expr_vars(expr, &mut spec_vars);
    }
    spec_vars.iter().any(|name| pattern_names.contains(name))
}

/// Which entity kind this MATCH's pattern binds `name` as, if any. The IR's
/// canonical [`relate_ir::walk_pattern_payloads`] dispatch owns the
/// compact-view-vs-elements precedence, so the answer cannot drift from
/// every other pattern reader. `None`: no node or relationship payload
/// carries that binding — a path name, or a name the pattern never binds.
fn path_pattern_binding_kind(patterns: &[PathPattern], name: &str) -> Option<EntityKind> {
    patterns.iter().find_map(|pattern| {
        let mut kind = None;
        relate_ir::walk_pattern_payloads(pattern, &mut |payload| match payload {
            PatternPayload::Node(node) if node.variable.as_ref().is_some_and(|v| v == name) => {
                kind = kind.or(Some(EntityKind::Node));
            }
            PatternPayload::Relationship(rel)
                if rel.variable.as_ref().is_some_and(|v| v == name) =>
            {
                kind = kind.or(Some(EntityKind::Relationship));
            }
            PatternPayload::Node(_)
            | PatternPayload::Relationship(_)
            | PatternPayload::Quantified(_) => {}
        });
        kind
    })
}

/// The eager half of vector-search validation (REL8-3176): a row-invariant
/// `FOR` expression evaluates to the same query vector for every input row, so
/// its operand shape, index lookup, configured dimensionality, and metric
/// domain are validated once before the driving-row loop. An empty upstream
/// input (e.g. `WITH 1 AS x WHERE false`), a `LIMIT 0` window, or a pre-bound
/// `null` row therefore raises the same dimension-mismatch
/// (and operand/metric/index) rejection as a non-empty input, while
/// row-dependent or row-unstable `FOR` expressions (`eval_row_invariant`
/// returning `Ok(None)`) and `null` query vectors (`vector_operand` returning
/// `Ok(None)`) stay untouched. Entity-kind mismatches remain with the candidate
/// fetch so `LIMIT 0` keeps its pre-fetch answer (REL8-2128).
fn validate_row_invariant_vector_specs(ctx: ExecCtx<'_>, spec: &SearchSpec) -> Result<()> {
    for index in spec.indexes() {
        if index.kind != SearchKind::Vector {
            continue;
        }
        let Some(query) = eval_row_invariant(&index.for_expr, ctx.graph, ctx.params)? else {
            continue;
        };
        let Some(query) = vector_operand(&query)? else {
            continue;
        };
        vector::resolve_vector_index(ctx.graph, &index.index_name, &query)?;
    }
    Ok(())
}

pub(crate) fn search_match_clause(
    ctx: ExecCtx<'_>,
    rows: Vec<Row>,
    clause: MatchClauseInputs<'_>,
    search: &SearchClause,
    fold: Option<&dyn RowFold>,
) -> Result<Vec<Row>> {
    validate_row_invariant_vector_specs(ctx, &search.spec)?;
    let MatchClauseInputs {
        optional,
        match_mode,
        patterns,
        where_clause,
    } = clause;
    // The binding's own typed kind (stellar round 2, std-2): compare the
    // enum directly, no bool projection of either side. A pure function of
    // the pattern and the binding name -- loop-invariant, so it is resolved
    // once, not per input row, through the IR's canonical pattern walk.
    let binding_kind = search
        .binding_var
        .with_str(|text| path_pattern_binding_kind(patterns, text));
    // The row source follows the clause facts resolved once beside
    // `binding_kind`: the source reads a variable this MATCH's own
    // pattern binds (`deferred` — the pattern matches first and each
    // row's binding is filtered against its own candidate list); else the
    // input row already binds the SEARCH variable (`pre-bound` — a
    // single-entity membership question); else each candidate seeds the
    // binding and the pattern matches per candidate (`direct`).
    let reads_pattern = search_reads_pattern(search, patterns);
    let corpora = fulltext::CorpusMemo::new(ctx.graph);
    let env = SearchEnv {
        ctx,
        corpora,
        source_aliases: search.spec.source_score_vars(),
    };
    let mut out = Vec::new();
    for input in rows {
        if fold.is_some_and(RowFold::page_full) {
            break;
        }
        let mut matched = if reads_pattern {
            deferred_search_rows(
                &env,
                &input,
                binding_kind,
                match_mode,
                patterns,
                where_clause,
                search,
            )?
        } else {
            let source = RowSourceCtx {
                clause,
                binding_kind,
                search,
            };
            if input.get_name(&search.binding_var).is_some() {
                pre_bound_search_rows(&env, &input, &source)?
            } else {
                direct_search_rows(&env, &input, &source)?
            }
        };
        // The outer WHERE's score-referencing half post-filters the kept
        // rows (ADR-0678's window split): it rides the SEARCH clause, the
        // score is on each row the paths attached, and the entity-side
        // conjuncts already ran inside them as the window's candidate
        // restriction. The canonical optional-WHERE row filter owns the
        // whole policy (a non-boolean predicate is the typed rejection,
        // never a silent drop; the empty half passes through).
        matched =
            filter_rows_where_clause(ctx.graph, ctx.params, search.post_where.as_ref(), matched)?;
        // The OPTIONAL null-row rule, stated once (stellar round 3): no
        // source match and no produced row both mean the input row rides
        // through with the score null.
        let matched = if matched.is_empty() && optional {
            vec![optional_null_row(
                &env,
                input,
                patterns,
                search.score_var.as_ref(),
            )]
        } else {
            matched
        };
        // A consumer that folds rows as they are produced (the following
        // aggregation, a run of stages) takes each matched row as its
        // input row's walk yields it: the clause's output is never held
        // (ADR-0555, ADR-0660's `expand` disposition).
        match fold {
            Some(fold) => fold_rows(fold, env.ctx.graph, matched)?,
            None => out.extend(matched),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
