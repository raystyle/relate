//! The per-store plan cache (ADR-0503): at most [`PLAN_CACHE_CAPACITY`]
//! template-keyed entries, most-recent-first, shared by every connection
//! of one store through `Shared`.
//!
//! Each entry is one auto-parameterized template: the lowered AST of the
//! rewritten statement (literals as `$__AUTO_*__` parameters), the plan
//! compiled from it, the plan's **token footprint** — the store tokens it
//! reads and the counts it was priced at (ADR-0687) — the **stats
//! generation** and **full-invalidation epoch** it was planned at, the
//! **per-key statistics epoch** whose statistics its planning read
//! (ADR-0700, `None` when it read none), and its **plan grade**, the
//! measured store reads per execution ([`crate::plan_grade`]).
//! The entry is reused while no commit touched a footprint token, the
//! epoch stands, and the statistics it read stand (ADR-0687, ADR-0700;
//! the check runs under the publication read guard, the same guard that
//! stamped it): a token changed with cardinality drift inside
//! `DRIFT_FACTOR` re-stamps the entry at the current generation and serves
//! clean, drift at or past the factor marks it dirty and it keeps serving
//! until its grade says the plan degraded — a dirty entry whose average
//! reaches `GRADE_FACTOR` times its baseline re-plans on that hit — while
//! an epoch mismatch, a statistics publication past the entry's
//! statistics stamp, or an absent-name resolution re-plans from the cached
//! AST with fresh stats. A re-plan refreshes the entry's plan, footprint,
//! generation, epoch and statistics stamp together and starts its grade
//! over.
//!
//! The cache keys the plan, never the metadata: namespace, query type,
//! write route, notifications and the compile-time gates all still derive
//! per statement, from the cached or the fresh plan.
//!
//! The raw-string fast path rides the entry: each entry remembers the
//! last raw statement text that hit it plus that text's extracted values,
//! so an exact retry resolves without the normalizer pass.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, MutexGuard};

use relate_ir::Query;
use relate_parser::parser::ResolvedHopParam;
use relate_parser::NormalizedValue;
use relate_planner::LogicalPlan;

use crate::plan_bytes::entry_bytes;
use crate::plan_coherence::EntryStamp;
use crate::plan_footprint::PlanFootprint;
use crate::plan_grade::PlanGrade;
use crate::shared::Shared;
use crate::token_budget::PlanHold;
use crate::Value;

/// The store's stats generation (ADR-0503): the monotonic counter the
/// per-token change table stamps and the cache records a plan at.
///
/// Every applied commit — data or schema, the follower's batch apply, and
/// a graph replacement (a follow reload installs a different data state)
/// — advances the generation under the publication write boundary. An
/// entry carries the generation its plan was compiled at, and admission
/// reads the current one under the publication read guard (the same guard
/// that reads the planner's live cardinalities and the change table).
/// ADR-0687 replaced the any-commit check with the footprint check: the
/// generation itself only orders a token's last change against a plan.
///
/// `commit_ts` is deliberately NOT this counter: a follower's
/// checkpoint+reload replays fewer records than the prior graph instance
/// had commits, so equal timestamps can describe different data states.
/// This counter moves only forward. The type lives in this crate (not
/// `relate-core`) because every advance site and every reader is a
/// facade path — the lowest general-purpose crate carries no plan-cache
/// concept it cannot observe.
#[derive(Debug, Default)]
pub(crate) struct StatsGeneration {
    current: AtomicU64,
}

impl StatsGeneration {
    /// The generation a plan compiled now must carry: the value every
    /// commit since has moved past.
    pub(crate) fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    /// Open the next generation: called at each applied commit, follower
    /// batch apply, and graph replacement under the publication write
    /// boundary (and under the `token_changes` lock during plan invalidation).
    /// The publication read guard pairs a stamp with its check so a reader
    /// holding one never observes a mid-mutation pair.
    pub(crate) fn advance(&self) {
        self.current.fetch_add(1, Ordering::Release);
    }
}

/// How many templates a store keeps — "last-N ≤ 16, not single-element":
/// agents interleave a couple of shapes (introspection + data reads), and
/// exact-retry hits on the raw string are the rare case.
pub(crate) const PLAN_CACHE_CAPACITY: usize = 16;

/// The largest statement text the cache remembers or builds from — its
/// memory bound (ADR-0503): the count cap alone would let a few maximal
/// statements pin disproportionate derived memory (a lowered `Query`, a
/// `LogicalPlan`, and a remembered raw text per entry) outside every
/// budget, and this path runs before any of them. Real repeated shapes —
/// the workload the cache exists for — are orders of magnitude below it;
/// a statement past it simply stays uncached. The no-size-threshold
/// constraint governs the *lookup*, which this never touches: every
/// lookup still normalizes. Both the insert and the raw memory's
/// re-record enforce it.
pub(crate) const MAX_CACHED_STATEMENT_BYTES: usize = 64 * 1024;

/// One cached template.
pub(crate) struct PlanCacheEntry {
    /// The entry's shared handles (ADR-0503) — its template (the real
    /// key; the raw string is only the fast path), the lowered AST the
    /// re-plan rebuilds from (the replan clones the AST itself, once, on
    /// the re-plan path only), the plan compiled from that AST, the
    /// plan's token footprint, the stamps it was compiled at and its plan
    /// grade (ADR-0687) — stored as one bundle so a lookup hit hands them
    /// out as one clone, the `Arc`s pointer clones, never per-field copies.
    pub(crate) handles: EntryHandles,
    /// The last raw statement text within the 64 KiB insert bound that
    /// resolved to this entry, with that text's extracted values — the
    /// raw fast path's memory. Always present: the insert that creates
    /// an entry records its statement's text and values, and every later
    /// hit re-records them. Only the latest such raw text is kept (the
    /// fast path is the bonus, the template is the key); a larger hit
    /// text is served by the template and deliberately not remembered
    /// (`note_raw`'s size policy).
    pub(crate) raw: RawStatement,
    /// Workspace-pool reservation for this entry. `None` when admission
    /// is off. Dropping the entry — count eviction, template replacement,
    /// or [`PlanCache::clear`] — releases it.
    pub(crate) hold: Option<PlanHold>,
}

/// One literal the normalizer extracted from a statement: the engine
/// value it parameterizes and its authored spelling (ADR-0718 — the
/// placeholder the compiled plan names it by, and the source text the
/// naming path substitutes back). One record per literal on every cache
/// channel, so the value and its spelling cannot drift apart; the
/// effective-parameter map, the substitution lookup and the byte charge
/// are all derived from it at their consumers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Extracted {
    pub(crate) value: Value,
    pub(crate) spelling: relate_parser::AuthoredSpelling,
}

impl Extracted {
    /// The placeholder name (`__AUTO_INT_0__`) the plan carries it as.
    pub(crate) fn placeholder(&self) -> &str {
        &self.spelling.placeholder
    }
}

/// The raw-string fast path's memory: one exact statement text and the
/// literals it extracted (ADR-0718 — recorded once so a raw hit never
/// normalizes). The same text always extracts the same literals, so the
/// pair stays valid for as long as the entry does.
pub(crate) struct RawStatement {
    pub(crate) text: Box<str>,
    /// Shared so a raw hit hands the literals out as a pointer clone: the
    /// hit path's only copy is the one it must make anyway, into the
    /// statement's effective parameter map.
    pub(crate) extracted: Arc<[Extracted]>,
}

/// The entry's shared handles a lookup hit carries (ADR-0503): its
/// template, lowered AST, compiled plan, the plan's token footprint, and
/// the per-plan state that plan was left in — the stamps it was compiled
/// at, the per-key statistics epoch it was priced at (ADR-0700), its
/// dirty mark and its plan grade (ADR-0687). The `Arc`s are
/// pointer clones of the entry's own storage; the numbers are its current
/// snapshot, which is what the admission check decides on. Stage 3 never
/// re-finds the entry: an eviction after the lookup cannot invalidate the
/// plan (the `Arc`s keep it alive, and freshness is decided by the
/// footprint, epoch and grade checks under the publication guard, not by
/// the entry's presence).
#[derive(Clone, Debug)]
pub(crate) struct EntryHandles {
    pub(crate) template: Arc<str>,
    /// Variable-length hop bounds resolved from caller parameters during parse
    /// (ADR-0869, REL8-3435), canonicalized (sorted/deduplicated by name).
    /// Empty for statements without parameterized hop bounds.
    pub(crate) hop_bounds: Arc<[ResolvedHopParam]>,
    pub(crate) query: Arc<Query>,
    pub(crate) plan: Arc<LogicalPlan>,
    /// ADR-0914: the opt-in cached physical execution plan, compiled
    /// when `PreviewFeature::PhysicalPlan` is enabled and lowering succeeds.
    pub(crate) physical: Option<Arc<relate_executor::PhysicalPlan>>,
    /// The tokens the plan reads and the counts it was planned against
    /// (ADR-0687) — the fact a later commit is checked against.
    pub(crate) footprint: Arc<PlanFootprint>,
    /// The generation and epoch this plan was compiled at (ADR-0687) and
    /// the per-key statistics epoch it was priced at (ADR-0700), one value.
    pub(crate) stamp: EntryStamp,
    /// Whether a footprint number changed with drift at or past
    /// [`crate::plan_footprint::DRIFT_FACTOR`] since this plan was
    /// compiled (ADR-0687 decisions 5-6): the entry still serves, and its
    /// plan grade decides a later re-plan. A re-plan or an insert clears
    /// it; a within-threshold re-stamp leaves it as it stands.
    pub(crate) dirty: bool,
    /// The measured store reads over this plan's graded executions
    /// (ADR-0687 decision 6), against the baseline its first one recorded:
    /// the gate a dirty entry re-plans on. A re-plan clears it — the new
    /// plan starts over — while a re-stamp or a dirty mark leaves it.
    pub(crate) grade: PlanGrade,
    /// How often this template re-planned because a value moved its
    /// priced buckets, and whether that settled it as value-volatile
    /// (ADR-0712 decision 5).
    pub(crate) churn: ValueChurn,
    /// Precomputed plan-intrinsic gate facts captured when the plan was
    /// compiled/replanned (REL8-3477).
    pub(crate) gate_facts: crate::gate::CachedGateFacts,
    /// Plan-intrinsic facts derived once at compile/re-plan time from
    /// `(plan, query)` so cache hits never re-walk the plan.
    pub(crate) plan_facts: PlanFacts,
}

/// Precomputed post-EXPLAIN gates (ADR-0308 parameter completeness and the
/// `SHOW DATABASES + NEXT` restriction) derived once per plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PostExplainFacts {
    pub(crate) required_params: Arc<[Box<str>]>,
    pub(crate) is_show_databases_with_next: bool,
}

impl PostExplainFacts {
    pub(crate) fn from_plan(plan: &LogicalPlan) -> Self {
        let required_params: Arc<[Box<str>]> = relate_planner::plan_parameter_names(plan)
            .into_iter()
            .map(|s| s.to_string().into_boxed_str())
            .collect::<Vec<_>>()
            .into();
        let is_show_databases_with_next = relate_planner::is_show_databases_with_next(plan);
        Self {
            required_params,
            is_show_databases_with_next,
        }
    }

    pub(crate) fn check(
        &self,
        params: &std::collections::BTreeMap<String, Value>,
    ) -> crate::Result<()> {
        let mut missing: Vec<&str> = Vec::new();
        for p in self.required_params.iter() {
            if !params.contains_key(p.as_ref()) {
                missing.push(p.as_ref());
            }
        }
        if !missing.is_empty() {
            return Err(crate::Error::parameters_missing(missing));
        }
        if self.is_show_databases_with_next {
            return Err(crate::Error::execution(
                "SystemDatabaseRequired: SHOW DATABASES cannot be combined with NEXT",
            ));
        }
        Ok(())
    }
}

/// Plan-intrinsic facts derived once at compile/re-plan time from `(plan, query)`.
#[derive(Clone, Debug)]
pub(crate) struct PlanFacts {
    /// Whether this plan and query are shallow and bounded work so raw
    /// cache hits can run inline without worker handoff (ADR-0663, widened
    /// with ADR-0718).
    pub(crate) inline_safe: bool,
    /// Structural hit-veto site summary so cache hits skip irrelevant veto walks.
    pub(crate) hit_veto_sites: relate_planner::HitVetoSites,
    /// Required parameter names and `SHOW DATABASES + NEXT` check for post-explain gates.
    pub(crate) post_explain: PostExplainFacts,
}

impl PlanFacts {
    pub(crate) fn derive(plan: &LogicalPlan, query: &Query) -> Self {
        Self {
            inline_safe: relate_planner::hit_is_inline_safe(plan, query),
            hit_veto_sites: relate_planner::HitVetoSites::scan(plan),
            post_explain: PostExplainFacts::from_plan(plan),
        }
    }
}

/// The value-driven re-plan budget of one template (ADR-0712 decision 5).
/// A template whose recorded buckets keep moving re-plans at most
/// [`VALUE_REPLAN_LIMIT`] times; past it the entry is value-volatile — it
/// plans from the key's distribution, records no buckets, and is never
/// re-planned for a value again — so a workload sweeping one parameter
/// across the whole range converges on one plan instead of one per hit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ValueChurn {
    replans: u8,
}

/// Re-plans a template may spend on moved value buckets before it settles
/// as value-volatile. A tunable of the cost model, not a contract: the
/// contract is that a recorded bucket is re-checked and a mismatch
/// re-plans.
pub(crate) const VALUE_REPLAN_LIMIT: u8 = 8;

impl ValueChurn {
    /// The budget after one more value-driven re-plan.
    pub(crate) fn spent_one(self) -> ValueChurn {
        ValueChurn {
            replans: self.replans.saturating_add(1),
        }
    }

    /// Whether the budget is spent: the template plans from the
    /// distribution and is never re-planned for a value again.
    pub(crate) fn volatile(self) -> bool {
        self.replans >= VALUE_REPLAN_LIMIT
    }
}

impl EntryHandles {
    /// The canonical constructor for entry handles: computes `inline_safe`
    /// from the plan and query, setting `dirty: false` and default grade.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compiled(
        template: Arc<str>,
        hop_bounds: Arc<[ResolvedHopParam]>,
        query: Arc<Query>,
        plan: Arc<LogicalPlan>,
        physical: Option<Arc<relate_executor::PhysicalPlan>>,
        footprint: Arc<PlanFootprint>,
        stamp: EntryStamp,
        churn: ValueChurn,
        gate_facts: crate::gate::CachedGateFacts,
    ) -> Self {
        let plan_facts = PlanFacts::derive(&plan, &query);
        Self {
            template,
            hop_bounds,
            query,
            plan,
            physical,
            footprint,
            stamp,
            dirty: false,
            grade: PlanGrade::default(),
            churn,
            gate_facts,
            plan_facts,
        }
    }

    /// Update the entry's plan and coherence facts on re-plan: recomputes
    /// [`PlanFacts`] against the carried query, sets the fresh plan, footprint,
    /// stamps, statistics epoch, churn and gate facts, clears `dirty`, and
    /// resets `grade`. Returns the newly derived [`PlanFacts`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn install_plan(
        &mut self,
        plan: Arc<LogicalPlan>,
        physical: Option<Arc<relate_executor::PhysicalPlan>>,
        footprint: Arc<PlanFootprint>,
        stamp: EntryStamp,
        churn: ValueChurn,
        gate_facts: crate::gate::CachedGateFacts,
    ) -> PlanFacts {
        self.plan_facts = PlanFacts::derive(&plan, &self.query);
        self.plan = plan;
        self.physical = physical;
        self.footprint = footprint;
        self.stamp = stamp;
        self.churn = churn;
        self.dirty = false;
        self.grade = PlanGrade::default();
        self.gate_facts = gate_facts;
        self.plan_facts.clone()
    }

    /// Whether this plan and query can run inline without worker handoff.
    pub(crate) fn inline_safe(&self) -> bool {
        self.plan_facts.inline_safe
    }
}

impl PlanCacheEntry {
    /// Pointer clones of this entry's handles — the one construction
    /// `lookup_raw` and `find_template` share.
    fn handles(&self) -> EntryHandles {
        self.handles.clone()
    }
}

/// The one hit payload (ADR-0503): the entry's shared handles (stage
/// 3's inputs) and this statement's extracted literal values — pointer
/// clones of the entry's own storage, so a raw hit allocates nothing.
/// Carried directly by the cache lookup's hit variant; a template hit
/// builds the same shape with the entry's handles and the normalizer's
/// fresh values. `stage` names which lookup stage produced it (LABS-1120)
/// — the plan-cache outcome's hit flavor, read by the admission path.
#[derive(Debug)]
pub(crate) struct HitPayload {
    pub(crate) handles: EntryHandles,
    /// The statement's extracted literals (ADR-0718): stage 1's come from
    /// the entry's recorded raw statement, stage 2's from the
    /// normalization that just ran — either way, one pointer clone.
    pub(crate) extracted: Arc<[Extracted]>,
    /// Which lookup stage produced the hit (LABS-1120), typed as the
    /// outcome it becomes when admission serves it as carried — the hit
    /// flavor itself, never a second vocabulary it converts into.
    pub(crate) stage: PlanCacheOutcome,
}

/// The statement's plan-cache outcome (LABS-1120): which ADR-0503 stage
/// served the plan — one fact the admission path already knows, surfaced
/// beside the phase timings so "is the plan cache active for this
/// workload?" is answered from the result, never from the source. The
/// wire spelling ([`Self::as_str`], kebab-case) is the one every surface
/// renders; the enum is the engine's single vocabulary. ADR-0687 renamed
/// the re-plan variant: it owns the timing story (no parse, a fresh
/// plan), not the cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanCacheOutcome {
    /// Stage 2 served the cached plan: the auto-parameterized template
    /// matched and no footprint token changed since the plan.
    HitTemplate,
    /// Stage 1 served the cached plan: the raw statement text matched an
    /// entry's last raw hit, no normalizer pass.
    HitRawFastPath,
    /// A hit whose entry re-planned before serving (ADR-0687, ADR-0700):
    /// the full-invalidation epoch moved (schema DDL or graph
    /// replacement), the per-key value statistics the plan read changed
    /// (ADR-0700 — only a plan that consulted them is compared), an
    /// absent-name resolution saw a commit, or a dirty entry's plan grade
    /// degraded. The carried AST rebuilt the plan under fresh stats — no
    /// parse, a fresh plan. Drift alone never re-plans here: it re-stamps
    /// the entry or marks it dirty and serves.
    Replan,
    /// No entry matched — or a hit whose cached plan was rejected for
    /// literal-shape safety, so the statement ran an original compile:
    /// either way, no cached plan served the statement (a cacheable miss
    /// may insert the parameterized plan for later statements).
    Miss,
    /// The cache was not consulted: the plan-tree path's bypass, a caller
    /// parameter map carrying the reserved prefix, or a statement the
    /// normalizer refuses as non-cacheable.
    Bypassed,
}

/// The one variant→wire-spelling declaration (LABS-1120): the macro expands
/// both [`PlanCacheOutcome::as_str`]'s exhaustive match and the test's
/// iteration from one list, so a new variant must be spelled here to compile
/// and cannot be spelled for the match while the test's list forgets it.
macro_rules! plan_cache_outcomes {
    ($($variant:ident => $spelling:literal),+ $(,)?) => {
        impl PlanCacheOutcome {
            /// The outcome's wire spelling (LABS-1120), rendered by every
            /// surface that carries the signal — the one table, never
            /// re-spelled per surface.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $spelling),+
                }
            }

            /// Every variant beside its wire spelling — the one list the
            /// vocabulary test iterates, produced by the same declaration as
            /// [`Self::as_str`], so the two cannot diverge.
            #[cfg(test)]
            pub(crate) const SPELLINGS: &'static [(PlanCacheOutcome, &'static str)] =
                &[$( (PlanCacheOutcome::$variant, $spelling) ),+];
        }
    };
}

plan_cache_outcomes! {
    HitTemplate => "hit-template",
    HitRawFastPath => "hit-raw-fastpath",
    Replan => "replan",
    Miss => "miss",
    Bypassed => "bypassed",
}

impl PlanCacheOutcome {
    /// Whether this outcome served a cached artifact (REL8-1120): the
    /// template hit, the raw-string fast path, and the re-plan alike —
    /// the three flavors that skipped the front's value-dependent
    /// validation, and so the retry eligibility of the statement that
    /// reported it. Exhaustive by construction: a future variant must
    /// classify here to compile.
    pub(crate) fn served_from_cache(self) -> bool {
        match self {
            Self::HitTemplate | Self::HitRawFastPath | Self::Replan => true,
            Self::Miss | Self::Bypassed => false,
        }
    }
}

/// Whether a caller parameter map satisfies every resolved variable-length hop
/// bound recorded on a cache entry (REL8-3435). Always `true` when `bounds` is
/// empty (zero overhead on normal queries); when non-empty, every bound must be
/// present as a non-negative `u32`-range integer equal to the entry's value so
/// missing/typed/out-of-range values miss and keep their original parser error.
pub(crate) fn hop_bounds_match(
    bounds: &[ResolvedHopParam],
    params: &BTreeMap<String, Value>,
) -> bool {
    bounds.iter().all(|bound| {
        matches!(
            params.get(bound.name.as_str()),
            Some(Value::Int(value)) if u32::try_from(*value) == Ok(bound.value)
        )
    })
}

/// The per-store cache: entries most-recent-first, at most
/// [`PLAN_CACHE_CAPACITY`].
#[derive(Default)]
pub(crate) struct PlanCache {
    entries: Vec<PlanCacheEntry>,
}

impl PlanCache {
    /// The entry position a `(template, hop_bounds)` key occupies, or `None` —
    /// the one spelling of the entry-key lookup every method below consults.
    fn position_of(&self, template: &str, hop_bounds: &[ResolvedHopParam]) -> Option<usize> {
        self.entries.iter().position(|e| {
            e.handles.template.as_ref() == template && e.handles.hop_bounds.as_ref() == hop_bounds
        })
    }

    /// Move the entry at `index` to the front — the one LRU touch.
    fn touch_at(&mut self, index: usize) {
        if index == 0 {
            return;
        }
        let entry = self.entries.remove(index);
        self.entries.insert(0, entry);
    }

    /// The raw-string fast path: the entry whose last raw text is exactly
    /// `cypher` and whose resolved hop bounds match `params`, moved to the
    /// front. No normalizer pass runs.
    pub(crate) fn lookup_raw(
        &mut self,
        cypher: &str,
        params: &BTreeMap<String, Value>,
    ) -> Option<HitPayload> {
        let index = self.entries.iter().position(|entry| {
            entry.raw.text.as_ref() == cypher && hop_bounds_match(&entry.handles.hop_bounds, params)
        })?;
        let handles = self.entries[index].handles();
        let extracted = Arc::clone(&self.entries[index].raw.extracted);
        let hit = HitPayload {
            handles,
            extracted,
            stage: PlanCacheOutcome::HitRawFastPath,
        };
        self.touch_at(index);
        Some(hit)
    }

    /// The template's entry handles matching `params`'s resolved hop bounds,
    /// moved to the front: a stage-2 hit hands the entry's own shared template
    /// (with its plan, AST, footprint and stamps) out as pointer clones — the
    /// freshly normalized template string is dropped, never copied into the hit.
    pub(crate) fn find_template(
        &mut self,
        template: &str,
        params: &BTreeMap<String, Value>,
    ) -> Option<EntryHandles> {
        let index = self.entries.iter().position(|entry| {
            entry.handles.template.as_ref() == template
                && hop_bounds_match(&entry.handles.hop_bounds, params)
        })?;
        let handles = self.entries[index].handles();
        self.touch_at(index);
        Some(handles)
    }

    /// Record the re-plan admission produced (ADR-0687, ADR-0700): the
    /// fresh plan, the token footprint and counts it was planned against,
    /// the generation and epoch it was planned at — one [`EntryStamp`]
    /// value with the per-key statistics epoch it read, so a re-plan cannot
    /// land a plan with mismatched stamps (`None` when the re-plan
    /// consulted no statistics — ADR-0700 decision 2). The entry is clean
    /// again and its grade starts over — a re-plan is a fresh plan, graded
    /// from its own first execution. A no-op when the template was evicted
    /// in between (the next miss re-inserts it).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_plan(
        &mut self,
        template: &str,
        hop_bounds: &[ResolvedHopParam],
        plan: Arc<LogicalPlan>,
        physical: Option<Arc<relate_executor::PhysicalPlan>>,
        footprint: Arc<PlanFootprint>,
        stamp: EntryStamp,
        churn: ValueChurn,
        gate_facts: crate::gate::CachedGateFacts,
    ) -> Option<PlanFacts> {
        let index = self.position_of(template, hop_bounds)?;
        let entry = &mut self.entries[index];
        let logical = entry_bytes(
            &entry.handles.template,
            &entry.handles.hop_bounds,
            &entry.handles.query,
            &plan,
            physical.as_deref(),
            &entry.raw.text,
            &entry.raw.extracted,
            &footprint,
        );
        // A re-plan must land even when the pool cannot grow the hold:
        // the entry would otherwise keep serving a plan for the
        // previous stamps. The previous reservation stays.
        if let Some(hold) = entry.hold.as_mut() {
            hold.grow_best_effort(logical);
        }
        Some(
            entry
                .handles
                .install_plan(plan, physical, footprint, stamp, churn, gate_facts),
        )
    }

    /// Re-stamp a footprint-touched entry whose drift stayed inside the
    /// threshold (ADR-0687 decision 5): it serves at the current
    /// generation, and its dirty mark stands as it was. A no-op when the
    /// template was evicted in between.
    pub(crate) fn restamp(
        &mut self,
        template: &str,
        hop_bounds: &[ResolvedHopParam],
        generation: u64,
    ) {
        if let Some(index) = self.position_of(template, hop_bounds) {
            self.entries[index].handles.stamp.plan.generation = generation;
        }
    }

    /// Mark a footprint-touched entry whose drift reached the threshold
    /// (ADR-0687 decisions 5-6), re-stamping it at the current generation:
    /// the plan keeps serving, and the plan grade decides the later
    /// re-plan. A no-op when the template was evicted in between.
    pub(crate) fn mark_dirty(
        &mut self,
        template: &str,
        hop_bounds: &[ResolvedHopParam],
        generation: u64,
    ) {
        if let Some(index) = self.position_of(template, hop_bounds) {
            let entry = &mut self.entries[index];
            entry.handles.stamp.plan.generation = generation;
            entry.handles.dirty = true;
        }
    }

    /// Fold one graded execution's reading — the store reads it performed —
    /// into the plan's entry (ADR-0687 decision 6): the hit path's one cache
    /// write after the driver returned, so no cache lock is held across an
    /// execution. The write is keyed on the plan the run served (`plan`, the
    /// entry's own `Arc` identity), never the template alone: a no-op when
    /// the template was evicted in between, and a *dropped* reading when a
    /// re-plan landed — the fresh entry starts over, and the superseded
    /// plan's measurement is not its work.
    pub(crate) fn record_grade(
        &mut self,
        template: &str,
        hop_bounds: &[ResolvedHopParam],
        plan: &Arc<LogicalPlan>,
        reads: f64,
    ) {
        let Some(index) = self.position_of(template, hop_bounds) else {
            return;
        };
        let entry = &mut self.entries[index];
        if Arc::ptr_eq(&entry.handles.plan, plan) {
            entry.handles.grade.record(reads);
        }
    }

    /// Remember this statement text and its extracted values on the
    /// template's entry — the raw fast path's memory. Idempotent: a
    /// stage-1 hit found the entry *by* exactly this text, so its
    /// re-record compares equal and skips with no allocation — the values
    /// a raw hit carries are, by construction, the ones the entry already
    /// remembers. The record arm shares the caller's `Arc`, copying nothing.
    pub(crate) fn note_raw(
        &mut self,
        template: &str,
        hop_bounds: &[ResolvedHopParam],
        text: &str,
        extracted: &Arc<[Extracted]>,
    ) {
        // The same memory bound the insert enforces: a template hit can
        // carry a text far larger than the one the entry was built from
        // (whitespace and comments normalize away), and the raw memory
        // must not become the amplification channel around the insert
        // bound. An oversized text is simply not remembered — the
        // template still serves it.
        if text.len() > MAX_CACHED_STATEMENT_BYTES {
            return;
        }
        if let Some(index) = self.position_of(template, hop_bounds) {
            let entry = &mut self.entries[index];
            if entry.raw.text.as_ref() == text && entry.raw.extracted == *extracted {
                return;
            }
            let logical = entry_bytes(
                &entry.handles.template,
                &entry.handles.hop_bounds,
                &entry.handles.query,
                &entry.handles.plan,
                entry.handles.physical.as_deref(),
                text,
                extracted,
                &entry.handles.footprint,
            );
            // A larger raw text is remembered only when the cache hold can
            // grow to it. The template still serves the statement.
            if let Some(hold) = entry.hold.as_mut() {
                if !hold.grow_or_skip(logical) {
                    return;
                }
            }
            entry.raw = RawStatement {
                text: text.into(),
                extracted: Arc::clone(extracted),
            };
        }
    }

    /// Insert an entry: replace the same `(template, hop_bounds)` entry if
    /// present, otherwise push the front and evict the least-recently-used
    /// beyond [`PLAN_CACHE_CAPACITY`].
    pub(crate) fn insert(&mut self, entry: PlanCacheEntry) {
        self.entries.retain(|e| {
            e.handles.template.as_ref() != entry.handles.template.as_ref()
                || e.handles.hop_bounds.as_ref() != entry.handles.hop_bounds.as_ref()
        });
        self.entries.insert(0, entry);
        while self.entries.len() > PLAN_CACHE_CAPACITY {
            self.entries.pop();
        }
    }

    /// How many templates are cached (tests and diagnostics).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The most recently used entry's token footprint (tests): the plan's
    /// resolved tokens and the counts it was planned against.
    #[cfg(test)]
    pub(crate) fn front_footprint(&self) -> Option<Arc<PlanFootprint>> {
        self.entries
            .first()
            .map(|entry| Arc::clone(&entry.handles.footprint))
    }

    /// The most recently used entry's dirty mark (tests): whether a
    /// footprint commit at or past the drift threshold marked the plan
    /// (ADR-0687).
    #[cfg(test)]
    pub(crate) fn front_dirty(&self) -> Option<bool> {
        self.entries.first().map(|entry| entry.handles.dirty)
    }

    /// The most recently used entry's plan epoch (tests): the
    /// full-invalidation epoch its plan was compiled at (ADR-0687).
    #[cfg(test)]
    pub(crate) fn front_epoch(&self) -> Option<u64> {
        self.entries
            .first()
            .map(|entry| entry.handles.stamp.plan.epoch)
    }

    /// The most recently used entry's generation stamp (tests): the plan
    /// generation, moved by a within-threshold re-stamp (ADR-0687).
    #[cfg(test)]
    pub(crate) fn front_generation(&self) -> Option<u64> {
        self.entries
            .first()
            .map(|entry| entry.handles.stamp.plan.generation)
    }

    /// The most recently used entry's template (tests): one half of the
    /// grade seam's (`record_grade`) address.
    #[cfg(test)]
    pub(crate) fn front_template(&self) -> Option<Arc<str>> {
        self.entries
            .first()
            .map(|entry| Arc::clone(&entry.handles.template))
    }

    /// The most recently used entry's plan, as the `Arc` identity the grade
    /// seam checks (tests): the other half of `record_grade`'s address.
    #[cfg(test)]
    pub(crate) fn front_plan(&self) -> Option<Arc<LogicalPlan>> {
        self.entries
            .first()
            .map(|entry| Arc::clone(&entry.handles.plan))
    }

    /// The most recently used entry's plan grade (tests): the baseline its
    /// first graded execution recorded and the EWMA over the rest
    /// (ADR-0687 decision 6).
    #[cfg(test)]
    pub(crate) fn front_grade(&self) -> Option<PlanGrade> {
        self.entries.first().map(|entry| entry.handles.grade)
    }

    /// Drop everything (the poison recovery path — a panic mid-critical-
    /// section may leave a half-updated entry, and a cache is derived
    /// state that rebuilds itself).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Lock the store's plan cache (ADR-0503), recovering from a poisoned
/// mutex by clearing it: the critical sections are pure data operations,
/// so a panic mid-section can at worst leave a half-updated entry, and a
/// cache is derived state that rebuilds itself. The whole cache is cleared,
/// not one entry: a poisoned lock carries no record of which entry was
/// mid-update, so a torn entry cannot be told from a clean poison and no
/// narrower recovery is sound. The guard is never held
/// across a parse, a plan, or another lock.
pub(crate) fn lock(shared: &Shared) -> MutexGuard<'_, PlanCache> {
    match shared.plan_cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.clear();
            // `into_inner` leaves the mutex poisoned, so every later
            // `lock` would clear again and the cache would stay disabled.
            shared.plan_cache.clear_poison();
            guard
        }
    }
}

/// The statement's [`Extracted`] literals: each normalizer literal's value
/// converted to the engine's parameter value, at the one boundary where
/// both vocabularies exist, beside its authored spelling — one entry per
/// replaced literal, in creation order, out of one
/// `Normalized::into_parts`. `None` is the depth refusal (ADR-0462,
/// [`Value::checked_list`]): a literal list nested past the value-depth
/// bound fails here, exactly where the uncached run's evaluation would
/// fail it — the lookup then declines the cache for the statement, whose
/// own compile reports the error (REL8-1120: the one value-dependent
/// literal class the hit path must still catch).
pub(crate) fn extracted(
    literals: Vec<relate_parser::NormalizedLiteral>,
) -> Option<Arc<[Extracted]>> {
    literals
        .into_iter()
        .map(|literal| {
            engine_value(literal.value).map(|value| Extracted {
                value,
                spelling: literal.spelling,
            })
        })
        .collect()
}

fn engine_value(value: NormalizedValue) -> Option<Value> {
    match value {
        NormalizedValue::Int(i) => Some(Value::Int(i)),
        NormalizedValue::Float(f) => Some(Value::Float(f)),
        NormalizedValue::Str(s) => Some(Value::String(s.as_str().into())),
        NormalizedValue::List(elements) => Value::checked_list(
            elements
                .into_iter()
                .map(engine_value)
                .collect::<Option<Vec<_>>>()?,
        )
        .ok(),
    }
}

#[cfg(test)]
#[path = "plan_cache_tests.rs"]
mod tests;
