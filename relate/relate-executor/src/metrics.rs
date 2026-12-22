//! The PROFILE metric vocabulary (ADR-0344): the sink the dispatch loop
//! reports each statement-level clause operator's metrics to, the record it
//! reports, and the typed facts the record carries (store-read mix, phase
//! times, walk start, kernel rung, frontier counters). The thread-local
//! clocks and counters that feed these live beside the phase they count:
//! the phase clocks and node reads in [`crate::ctx`], the hop,
//! neighbor-walk, zone-skip and frontier tallies in
//! [`crate::exec::profiling`].

use crate::frontier_decline::FrontierDeclineReason;
use relate_model::wire::CombineSourceKind;

/// Declares a counter struct of same-typed monotonic fields together with
/// the field-wise delta `since` — a decrease is a broken invariant, so the
/// subtraction is checked and stays loud in release as in debug, never a
/// wrapped or clamped value. One field list generates both, so a new
/// counter can neither miss the delta nor the `since`. A `merge`
/// declaration additionally generates the field-wise merge
/// (`AddAssign`), for the counter whose documented semantic is
/// accumulation across runs. The family is the *monotone* counters;
/// `exec::profile_tick`'s `ExpressionBytes` stays outside it because its
/// meter falls when an arm releases memory, so its delta saturates.
macro_rules! delta_counters {
    // The accumulating counter: the declaration plus the merge.
    (merge $($rest:tt)*) => {
        delta_counters!(@declare [merge] $($rest)*);
    };
    // The one parse of the declaration grammar: the struct, its `since`,
    // and — when declared `merge` — the field-wise merge.
    (@declare [$($mode:ident)?]
        $(#[$meta:meta])*
        pub struct $name:ident: $ty:ty {
            $($(#[$fmeta:meta])* $field:ident,)+
        }
    ) => {
        $(#[$meta])*
        pub struct $name {
            $($(#[$fmeta])* pub $field: $ty,)+
        }

        impl $name {
            /// The field-wise delta from `earlier` — the one spelling every
            /// reader uses. The counters only ever increase, so a decrease
            /// is a broken invariant: the subtraction is checked, never a
            /// wrapped or clamped value.
            pub fn since(self, earlier: $name) -> $name {
                $name {
                    $(
                        $field: self.$field
                            .checked_sub(earlier.$field)
                            .expect("the counters only ever increase"),
                    )+
                }
            }
        }

        delta_counters!(@maybe_merge $($mode)? $name { $($field,)+ });
    };
    // The merge: the per-run accumulation in
    // `exec::profiling::count_frontier`, the delta's checked spelling.
    (@maybe_merge merge $name:ident { $($field:ident,)+ }) => {
        impl std::ops::AddAssign for $name {
            fn add_assign(&mut self, run: $name) {
                $(
                    self.$field = self.$field
                        .checked_add(run.$field)
                        .expect("the counters only ever accumulate");
                )+
            }
        }
    };
    (@maybe_merge $name:ident { $($field:ident,)+ }) => {};
    // The plain counter: the declaration only.
    ($($rest:tt)*) => {
        delta_counters!(@declare [] $($rest)*);
    };
}

/// The statement's PROFILE site (ADR-0344 phase 2): the metrics sink and
/// the `(stage, part)` position its keys ride — one fact, built by the
/// statement-level walkers when they call the clause loop, so the sink
/// never travels without the position it keys.
#[derive(Clone, Copy)]
pub(crate) struct PlanMetricsSite<'a> {
    /// The sink the facade's PROFILE path attached.
    pub(crate) sink: &'a dyn PlanMetricsSink,
    /// The NEXT-chain stage (1-based, matching the tree's stage
    /// numbering): each NEXT stage restarts its part indices at 0, so the
    /// stage keeps the keys disjoint.
    pub(crate) stage: usize,
    /// The part index within the stage.
    pub(crate) part: usize,
}

impl<'a> PlanMetricsSite<'a> {
    /// The one pairing of a sink with the clause loop's `(stage, part)`
    /// key — the statement-level walkers' single construction, so a sink
    /// never travels without the position it keys.
    pub(crate) fn at(sink: &'a dyn PlanMetricsSink, stage: usize, part: usize) -> Self {
        PlanMetricsSite { sink, stage, part }
    }
}

delta_counters! {
    merge
    /// The store-read mix a clause's arm performed (LABS-369): the kinds the
    /// single `Db Hits` total blends. A `Rows=103` operator that spent 300k
    /// relationship hops and 0 node reads is a different animal from one that
    /// read 103 nodes — the one-glance diagnosis for the scan-turned-traversal
    /// family. Merged across one streamed stage's PROFILE windows
    /// (`profile_chain.rs`): the stage's record is the checked sum over
    /// its batches, minus the immediate downstream stage's sum.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct StoreReads: u64 {
        /// Relationship hops taken.
        hops,
        /// Neighbors the walk traversed (counted at the adjacency walk).
        neighbor_walks,
        /// Node-store reads: one per candidate a node match examined (the
        /// all-nodes scan, the label scan, the index seek).
        node_reads,
    }
}

delta_counters! {
    merge
    /// The clause's inclusive phase times (LABS-448): the elapsed time spent
    /// resolving node candidates (the seek — the store work behind the
    /// `Nodes` kind) and following relationships (the walk — the store work
    /// behind the `Rels`/`Degree` kinds); the per-candidate admission checks
    /// and the arm's binding/cloning stay unattributed. Inclusive of the nesting
    /// a compound operator performs: a walk that triggers nested seeks counts
    /// both, like the table's `Total` column. Merged across one streamed
    /// stage's PROFILE windows (`profile_chain.rs`), the store-read mix's
    /// shape.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct PhaseTimes: u128 {
        /// The seek phase's elapsed nanoseconds.
        seek_ns,
        /// The walk phase's elapsed nanoseconds.
        walk_ns,
    }
}

/// The re-arrival rule's shared expansion budget across one frontier run
/// (the ADR-0395 fixed-constant family, like the runner's
/// `FRONTIER_WALK_BUDGET`): a fixed constant, no ambient knob — the
/// remedy for legitimate work that needs more is a new ADR. Every
/// trail-existence search of the run draws from this one pool, so the
/// rule's total cost is bounded by it however many re-arrivals a run
/// sees; sized an order under the runner's own edge-visit budget. The
/// denominator of [`FrontierCounters::budget_fraction`], so it lives
/// beside the counter it calibrates.
pub const REARRIVAL_WORK_BUDGET: u64 = 1_000_000;

delta_counters! {
    merge
    /// The frontier family's run counters (ADR-0478), one clause's sum over
    /// its per-seed BFS runs: the edge visits (the work the walk budget
    /// caps), the completed levels, the accepted endpoints, and the NFA
    /// rung's own PROFILE facts — the (node, state) cells the runs created,
    /// the re-arrival work spent, the rule memo's hits and misses, and the
    /// admission asks by verdict. Zero on every clause the frontier
    /// declined — `levels > 0` is the engagement marker (a run always
    /// completes its level 0).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FrontierCounters: u64 {
        /// Incident-edge visits across the clause's frontier runs — the
        /// budget's own work counter.
        edge_visits,
        /// BFS levels completed (level 0 included).
        levels,
        /// Endpoints the runs accepted, in arrival order.
        endpoints,
        /// (node, state) cells the runs created — the pairs that occupied
        /// the span×states tables, the BFS's own memory shape.
        cells,
        /// Re-arrival rule work spent, summed over the runs — the numerator
        /// of [`Self::budget_fraction`].
        rearrival_work,
        /// Rule-memo hits: asks the run's verdict table answered without a
        /// search.
        memo_hits,
        /// Rule-memo misses: asks that ran the bounded search.
        memo_misses,
        /// Admission asks the representative-chain proof settled — no
        /// search.
        representative_proofs,
        /// Admission asks the bounded search proved (an in-bounds path
        /// found).
        search_proven,
        /// Admission asks the bounded search disproved within its bounds.
        search_disproven,
        /// Admission asks the shared work budget cut — the run-time decline's
        /// verdict class (ADR-0516).
        declined_exhausted,
    }
}

delta_counters! {
    merge
    /// The ExpandInto walk counters of one clause (probes and reversed probes).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ExpandIntoCounters: u64 {
        /// Bound-both-ends ExpandInto probe attempts.
        probes,
        /// ExpandInto probes that scanned the reversed direction (to_deg < from_deg).
        reversed,
    }
}

delta_counters! {
    merge
    /// The vector-similarity scans one clause ran, by the path that served
    /// each (ADR-0424): the binary companion, or the exact `Value` sweep it
    /// declined to. A clause that searched once reports one nonzero count; a
    /// clause that searched per input row can report both.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct VectorScanCounters: u64 {
        /// Scans the exact `Value` sweep answered (the companion declined or
        /// is off) — filter-first engagements included: the pre-filter is an
        /// arm of the exact sweep, not a third path.
        value_scan,
        /// Scans the binary companion pruned and an exact rerank answered
        /// (ADR-0424).
        companion,
        /// Sweeps the filter-first pre-filter served (ADR-0892, ADR-0894):
        /// the exact sweep's fused pre-filter arm, or the companion's
        /// survivor-mask arm (ADR-0893). The engagement fact the static
        /// EXPLAIN marker cannot state — `0` beside a nonzero `value_scan`
        /// or `companion` is the score-first decline, whatever its runtime
        /// reason.
        filter_first,
    }
}

impl VectorScanCounters {
    /// Whether any vector scan ran — the group's one presence rule: the
    /// wire emits its keys only when it holds, and the thread-local merge
    /// skips an empty delta by it. `filter_first` never leads (an
    /// engagement is an exact sweep or a companion serve, so one of the
    /// two holds whenever it does), so the rule stays the two serving
    /// paths'.
    pub fn ran(&self) -> bool {
        self.value_scan + self.companion > 0
    }

    /// The group's three counts in `plan_keys::VECTOR_SCAN_GROUP_KEYS`'
    /// order (value scan, companion, filter-first) — the one list the
    /// node-level group and a COMBINE source entry both emit through.
    pub fn counters(&self) -> [u64; 3] {
        [self.value_scan, self.companion, self.filter_first]
    }
}

mod fulltext_scan;
mod in_tx;
pub use fulltext_scan::FulltextScanCounters;
pub use in_tx::InTxBatches;
pub(crate) use in_tx::{InTxBatchEnd, InTxStats, ParkedRecord};

/// The kind-typed scan facts of one COMBINE source record (ADR-0897 §9):
/// the vector paths that served an index source of that kind, the fulltext
/// work facts of a fulltext source, or nothing for a nested combine (its
/// inner sources carry the scans, so no scan counts twice). One sum type,
/// so a record cannot pair a kind with the other kind's counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombineSourceScan {
    Vector(VectorScanCounters),
    Fulltext(FulltextScanCounters),
    Combine,
}

impl CombineSourceScan {
    /// The source kind this scan variant records.
    pub fn kind(&self) -> CombineSourceKind {
        match self {
            Self::Vector(_) => CombineSourceKind::Vector,
            Self::Fulltext(_) => CombineSourceKind::Fulltext,
            Self::Combine => CombineSourceKind::Combine,
        }
    }

    /// Fold a later fetch of the same source in. A path names one source
    /// spec for the whole clause, so a kind mismatch is a broken invariant.
    fn merge(&mut self, later: Self) {
        match (self, later) {
            (Self::Vector(sum), Self::Vector(run)) => *sum += run,
            (Self::Fulltext(sum), Self::Fulltext(run)) => *sum += run,
            (Self::Combine, Self::Combine) => {}
            (kept, other) => panic!(
                "a COMBINE source path keeps one kind: {:?} then {:?}",
                kept.kind(),
                other.kind()
            ),
        }
    }
}

/// One COMBINE source's PROFILE record (ADR-0897 §9): the source's path
/// (its ordinal within its own COMBINE, prefixed by every enclosing
/// source's ordinal, so a nested COMBINE's sources read `1.0`, `1.1`
/// beside the outer `0`, `1`), its index, the candidates its fetched list
/// held (summed over the clause's input rows), and the kind-typed scan
/// facts the fetch attributed to it. A nested-combine record carries its
/// fused list's length and no scan counters.
#[derive(Clone, Debug, PartialEq)]
pub struct CombineSourceRecord {
    /// The source's ordinal path from the outermost COMBINE.
    pub path: Vec<usize>,
    /// The source index's name — `None` on a nested-combine record (its
    /// sources name their own indexes).
    pub index: Option<String>,
    /// Candidates the source's fetched lists held, summed over rows.
    pub candidates: u64,
    /// The kind and the scan facts of that kind.
    pub scan: CombineSourceScan,
}

/// One COMBINE clause's PROFILE facts (ADR-0897 §9): the per-source
/// records beside the fused stage's own figures — the fused set's size
/// and the bytes the fused maps charged to the workspace (ADR-0463), both
/// summed over the clause's input rows, so a refused or heavy COMBINE is
/// diagnosable from the plan. Accumulated in a thread-local over the
/// clause's arm and drained into the clause's record, so a non-PROFILEd
/// statement pays one flag read per source fetch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CombineProfile {
    /// The per-source records, one per distinct source path, in first-seen
    /// order (the source order of the outermost COMBINE).
    pub sources: Vec<CombineSourceRecord>,
    /// Fused-set entries, summed over input rows.
    pub fused_entries: u64,
    /// Bytes the fused maps charged to the workspace, summed over rows.
    pub fused_bytes: u64,
}

impl CombineProfile {
    /// Whether a COMBINE ran on the clause — the emission's one presence
    /// rule: the wire carries the keys only when a combine fused.
    pub fn ran(&self) -> bool {
        !self.sources.is_empty()
    }

    /// Fold one source fetch's record in, merging by path: a multi-row
    /// clause fetches each source once per row, and the record is the
    /// source's sum, never one entry per row.
    pub(crate) fn note_source(&mut self, record: CombineSourceRecord) {
        match self.sources.iter_mut().find(|r| r.path == record.path) {
            Some(existing) => {
                existing.candidates += record.candidates;
                existing.scan.merge(record.scan);
            }
            None => self.sources.push(record),
        }
    }

    /// Fold one row's fused facts in: the fused set's size and the charge
    /// its map held.
    pub(crate) fn note_fused(&mut self, entries: u64, bytes: u64) {
        self.fused_entries += entries;
        self.fused_bytes += bytes;
    }
}

delta_counters! {
    merge
    /// The HashJoin walk counters of one clause.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct HashJoinCounters: u64 {
        /// Hash-join build table rows.
        build_rows,
        /// Hash-join probe stream rows examined.
        probe_rows,
        /// Candidates rejected by the semi-masker SIP bitset/set.
        semi_mask_rejected,
    }
}

delta_counters! {
    merge
    /// The expression-memo counters of one operator or statement (ADR-0654,
    /// ADR-0640): the per-memo facts summed over the memos the unit ran,
    /// read once when each memo finishes — a memo's increments are the
    /// ones already on its path, so collecting them adds none. Zero on
    /// every unit that probed no memo.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct MemoCounters: u64 {
        /// Inputs looked up in a memo table (warm-up inputs are not probes).
        probes,
        /// Probes a table answered.
        hits,
        /// Answers stored.
        inserts,
        /// Answers not stored because the meter or the ceiling refused.
        refused,
        /// The tables' allocation when read, bytes — never part of
        /// `memory_bytes` (ADR-0654 §2).
        bytes,
        /// How many memos gave up at their hit-rate review.
        disabled_count,
    }
}

impl MemoCounters {
    /// The group's six counts in `plan_keys::MEMO_GROUP_KEYS`' order
    /// (probes, hits, inserts, refused, bytes, disabled count) — the
    /// values the wire emitter pairs with that one key table.
    pub fn counters(&self) -> [u64; 6] {
        [
            self.probes,
            self.hits,
            self.inserts,
            self.refused,
            self.bytes,
            self.disabled_count,
        ]
    }

    /// The memo types behind an operator's sums (ADR-0654 §3): every
    /// operator-level memo is a guarded-state node-label memo (the
    /// constructor memos report at statement level through
    /// [`StatementMemoRecord`]), so a probed operator names that one kind.
    /// The rule lives here, beside the sums it describes — the plan builder
    /// asks, never decides which memo produced a count.
    pub fn operator_kinds(&self) -> relate_model::wire::MemoKindsWire {
        use relate_model::wire::{MemoKindWire, MemoKindsWire};
        if self.probes > 0 {
            MemoKindsWire::default().with(MemoKindWire::NodeLabel)
        } else {
            MemoKindsWire::default()
        }
    }
}

/// The statement-level memo facts (ADR-0654 §3): the constructor memos
/// live in the query overlay and serve any expression, so they report once
/// for the whole statement, attached at the plan root — the counters
/// summed over them and the memo types that were probed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatementMemoRecord {
    pub counters: MemoCounters,
    pub kinds: relate_model::wire::MemoKindsWire,
}

impl FrontierCounters {
    /// The group's ten counts in `plan_keys::FRONTIER_GROUP_KEYS`' order
    /// (edges, levels, endpoints, cells, memo hits, memo misses,
    /// representative proofs, search proven, search disproven, declined
    /// exhausted) — the values the wire emitter pairs with that one key
    /// table.
    pub fn counters(&self) -> [u64; 10] {
        [
            self.edge_visits,
            self.levels,
            self.endpoints,
            self.cells,
            self.memo_hits,
            self.memo_misses,
            self.representative_proofs,
            self.search_proven,
            self.search_disproven,
            self.declined_exhausted,
        ]
    }

    /// The fraction of one run's re-arrival work budget the clause's
    /// runs spent: summed [`Self::rearrival_work`] over
    /// [`REARRIVAL_WORK_BUDGET`] — `1.0` on a run the budget cut
    /// mid-search (the work guard drains the budget to exactly zero
    /// before declaring the cut), `0.0` on runs that never asked the
    /// rule. A multi-seed clause sums every run's spend over the
    /// one-run budget, so the fraction reads as run-equivalents.
    pub fn budget_fraction(&self) -> f64 {
        self.rearrival_work as f64 / REARRIVAL_WORK_BUDGET as f64
    }
}

impl StoreReads {
    /// The kinds' sum — the one `Db Hits` total, derived rather than
    /// snapshotted a second time.
    pub fn total(self) -> u64 {
        self.hops + self.neighbor_walks + self.node_reads
    }
}

/// How a `MATCH` walk chose its start element (LABS-369): the fact the
/// opaque `Expand` hid. A displaced start — a cheap index seek that became
/// a 135k-relationship backward traversal — is named here instead of
/// showing up only as a large `Db Hits` total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkStart {
    /// The pattern element index the walk started from.
    pub element: usize,
    /// Whether the walk ran the pivot's prefix backwards from it.
    pub backward: bool,
    /// Why that start won.
    pub reason: StartReason,
}

impl WalkStart {
    /// The un-optimised default start: the pattern's first element — the
    /// seed side — walked forward, the `index-0` reason. The one spelling
    /// every kernel and batch arm that ignores the start ladder records.
    pub(crate) fn seed_side_forward() -> WalkStart {
        WalkStart {
            element: 0,
            backward: false,
            reason: StartReason::IndexZero,
        }
    }
}

/// The start-selection reason classes (ADR-0350's bound pivot, ADR-0351's
/// cheapest-start estimate, the LABS-161 relationship seek, the default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartReason {
    /// A row-bound element anchored the walk (ADR-0350).
    BoundPivot,
    /// The cheapest-start estimate chose the element (ADR-0351).
    Cheapest,
    /// A LABS-161 relationship seek anchored the walk.
    SeekAnchored,
    /// The pattern's first element: the un-optimised default.
    IndexZero,
}

impl StartReason {
    /// Every reason, in declaration order: the iteration source the
    /// plan-wire parity pin walks against the wire vocabulary table.
    pub const ALL: [StartReason; 4] = [
        StartReason::BoundPivot,
        StartReason::Cheapest,
        StartReason::SeekAnchored,
        StartReason::IndexZero,
    ];

    /// The reason's stable wire name (LABS-369): the vocabulary the plan
    /// args and the renderers spell, read from its single source
    /// ([`plan_keys`](relate_model::wire::plan_keys)), as the rung names are.
    pub fn as_str(self) -> &'static str {
        match self {
            StartReason::BoundPivot => relate_model::wire::plan_keys::START_REASON_BOUND_PIVOT,
            StartReason::Cheapest => relate_model::wire::plan_keys::START_REASON_CHEAPEST,
            StartReason::SeekAnchored => relate_model::wire::plan_keys::START_REASON_SEEK_ANCHORED,
            StartReason::IndexZero => relate_model::wire::plan_keys::START_REASON_INDEX_ZERO,
        }
    }
}

/// Which rung served one `MATCH` clause (LABS-1117): the fact EXPLAIN
/// could not show, because the rungs are runtime choices inside an
/// operator, not plan nodes. The ladder records it per clause; the
/// PROFILE record carries it. [`Walker`](Self::Walker) is the per-row
/// walker, the rung every decline's home — the batch scan/filter chain
/// is its own fact (`BatchFacts::ran`), never a rung here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelRung {
    /// The unrolled fixed-k chain kernel, `hops` hops (ADR-0473).
    Chain { hops: usize },
    /// The frontier-NFA rung over the BFS (ADR-0478).
    FrontierNfa,
    /// The shortest-path route (ADR-0186, ADR-0776): the clause's `SHORTEST`
    /// patterns ran as layered breadth-first searches, not as per-row walks.
    ShortestRoute,
    /// The per-row walker — every gate's decline.
    Walker,
}

impl KernelRung {
    /// Every rung, in declaration order: the iteration source the
    /// plan-wire parity pin walks against the wire vocabulary table.
    /// [`Chain`](Self::Chain) appears once, at a representative depth —
    /// the wire name does not vary with `hops`.
    pub const ALL: [KernelRung; 4] = [
        KernelRung::Chain { hops: 3 },
        KernelRung::FrontierNfa,
        KernelRung::ShortestRoute,
        KernelRung::Walker,
    ];

    /// The rung's stable wire name (the `StartReason::as_str` pattern).
    /// The names live in the wire vocabulary (`KernelRungWire`'s
    /// constants), so the executor and every surface spell them once; the
    /// variant↔name mapping is pinned by `relate`'s
    /// `decline_and_start_reason_names_match_the_wire_tables`.
    pub fn as_str(self) -> &'static str {
        match self {
            KernelRung::Chain { .. } => relate_model::wire::KernelRungWire::CHAIN,
            KernelRung::FrontierNfa => relate_model::wire::KernelRungWire::FRONTIER_NFA,
            KernelRung::ShortestRoute => relate_model::wire::KernelRungWire::SHORTEST_ROUTE,
            KernelRung::Walker => relate_model::wire::KernelRungWire::WALKER,
        }
    }
}

/// The batch scan/filter/project chain's PROFILE facts for one clause (ADR-0468, LABS-645).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BatchFacts {
    #[default]
    Skipped,
    Ran {
        zone_skips: u64,
    },
}

impl BatchFacts {
    pub const fn ran(self) -> bool {
        matches!(self, Self::Ran { .. })
    }

    pub const fn zone_skips(self) -> u64 {
        match self {
            Self::Skipped => 0,
            Self::Ran { zone_skips } => zone_skips,
        }
    }
}

/// One clause operator's PROFILE metrics, reported to the sink (ADR-0344
/// phase 2 + the metric-fields phase): the position key `(stage, part,
/// clause)` — the same walk the plan tree construction uses — beside the
/// operator's actuals. Bundled so the sink signature stays at one
/// argument however many metrics a later phase adds.
pub struct ClauseMetricsRecord {
    /// The NEXT-chain position (1-based, matching the tree's stage
    /// numbering): each NEXT stage restarts its part indices at 0, so the
    /// stage keeps the keys disjoint — without it a chained statement's
    /// later stage overwrites the earlier stage's entries.
    pub stage: usize,
    pub part: usize,
    pub clause: usize,
    /// Rows the operator produced; `None` when the engine did not count
    /// them (a fold that cannot know its matched rows, ADR-0866).
    pub rows: Option<u64>,
    /// Row-materialization bytes: the summed logical size
    /// (`Value::logical_bytes`, ADR-0042, plus each key's string bytes)
    /// of the rows the operator produced. Stateful operators'
    /// non-row state (aggregation tables, sort buffers) is a follow-up.
    pub memory_bytes: u64,
    /// Expression allocation bytes the clause's arm charged against the
    /// ADR-0463 statement budget — the delta of the view's expression
    /// counter across the arm, the same snapshot/delta shape as
    /// [`ClauseMetricsRecord::reads`]. Zero for a clause that builds no
    /// containers or strings.
    pub expression_built_bytes: u64,
    /// Peak working-set logical bytes charged above clause entry baseline
    /// while this operator executed (ADR-0871), derived from ADR-0463
    /// retaining-container charges. Zero when the operator held no charged
    /// workspace.
    pub peak_working_set_bytes: u64,
    /// The operator's elapsed time, nanoseconds.
    pub time_ns: u128,
    /// The store-read mix (LABS-369) behind the operator's `Db Hits`
    /// total: hops vs neighbor walks vs node reads.
    pub reads: StoreReads,
    /// The clause's inclusive phase times (LABS-448): the seek (candidate
    /// resolution and checks) and the walk (relationship traversal),
    /// stamped only while a PROFILE statement's arm runs — a non-PROFILEd
    /// statement's record carries zeros.
    pub phases: PhaseTimes,
    /// How the walk chose its start, when the clause ran a `MATCH` walk
    /// (LABS-369) — `None` for clauses that walk nothing.
    pub start: Option<WalkStart>,
    /// Which rung served the clause's `MATCH` walk (LABS-1117): the
    /// chain kernel, the hub-star kernel, the frontier-NFA rung, the
    /// shortest-path route (ADR-0814), or the per-row walker — the operator the clause's `MATCH` ladder (or, for
    /// a `SEARCH` `MATCH`, its direct walker call) returned. `None`
    /// exactly when no `MATCH` operator ran: a non-`MATCH` clause; a
    /// `MATCH` a fold answered (`try_match_folds`, a boolean or walk
    /// count); a `MATCH` inside a nested evaluation (its own loop); and a
    /// `MATCH` the ADR-0468 batch chain answered — that operator is
    /// [`Self::batched`]'s own fact, never a traversal rung.
    pub kernel: Option<KernelRung>,
    /// What ADR-0468's batch scan/filter/project chain did for the
    /// clause: whether it ran and what its filter skipped.
    pub batch: BatchFacts,
    /// The frontier family's run counters (ADR-0478): the BFS's edge
    /// visits, completed levels, and accepted endpoints, summed over the
    /// clause's per-seed runs. Zero on every clause the frontier's
    /// compile gates declined (it never ran); a run-time decline
    /// ([`FrontierDeclineReason::Run`]) keeps them recorded, since the
    /// rung did run. The plan table's `Details` cell marks the operator
    /// (`[frontier edges=N levels=L endpoints=P]`) when it ran.
    pub frontier: FrontierCounters,
    /// Why the frontier rung did not serve the clause (ADR-0516, extended
    /// by the plan-time half): the first typed reason, `None` on every
    /// clause the rung served and on every clause the rung never
    /// considered (no single quantified pattern, the diagnostic switch's
    /// `walk` stand-down, a nested evaluation's own arm). A plan-time
    /// reason ([`FrontierDeclineReason::Plan`]) is a gate that kept the
    /// clause off the rung — the clause itself ran no frontier (its counters
    /// stay zero unless a nested EXISTS frontier run in the same clause
    /// contributed); a run-time reason
    /// ([`FrontierDeclineReason::Run`]) is the re-arrival budget's
    /// exhaustion or the table ceiling's crossing, the counters recorded
    /// beside it.
    pub frontier_decline: Option<FrontierDeclineReason>,
    /// The expression-memo counters of the guarded-state memos the clause's
    /// stage ran (ADR-0654 §3), summed, with `disabled_count` in place of a
    /// per-memo flag. Zero on every clause that probed no memo; stamped
    /// only while a PROFILE statement's arm runs.
    pub memo: MemoCounters,
    /// The `CALL { … } IN TRANSACTIONS` batch facts (REL8-2047) — the one
    /// clause kind that runs batches. Zeroed by the shared record
    /// constructor; the arm's shared cell stamps its accumulated facts
    /// onto the record at the one site that reports for the arm.
    pub intx: InTxBatches,
    /// Bound-both-ends ExpandInto probes and reversed probes.
    pub expand_into: ExpandIntoCounters,
    /// Composable HashJoin and SemiMasker SIP facts.
    pub hash_join: HashJoinCounters,
    /// Vector scans by serving path (ADR-0705).
    pub vector_scan: VectorScanCounters,
    /// Fulltext scans by their work facts (ADR-0897 §9): postings read,
    /// docs scored, corpus resolves warm vs built.
    pub fulltext_scan: FulltextScanCounters,
    /// The COMBINE clause's per-source records and fused-stage facts
    /// (ADR-0897 §9) — arm-local, drained into the record like the `intx`
    /// facts, never a counter-snapshot delta (the records are a list, not
    /// a monotone counter). Empty on every clause that ran no COMBINE.
    pub combine: CombineProfile,
}

/// Per-clause PROFILE metrics sink (ADR-0344 phase 2): the dispatch loop
/// reports each statement-level clause operator's metrics once it
/// finishes, keyed `(stage, part, clause)` — the same walk the plan tree
/// construction uses, so the collected entries stamp onto the PROFILE
/// result's plan tree without a second mapping.
pub trait PlanMetricsSink {
    /// The record's `stage` is the NEXT-chain position (1-based, matching
    /// the tree's stage numbering): each NEXT stage restarts its part
    /// indices at 0, so the stage keeps the keys disjoint — without it a
    /// chained statement's later stage overwrites the earlier stage's
    /// entries.
    fn record_clause(&self, record: ClauseMetricsRecord);

    /// The statement's constructor-memo facts, reported once when the
    /// statement finished (ADR-0654 §3): they belong to no one operator,
    /// so the consumer attaches them at the plan root.
    fn record_statement_memos(&self, record: StatementMemoRecord);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_facts_enum_reports_ran_and_zone_skips() {
        let skipped = BatchFacts::default();
        assert_eq!(skipped, BatchFacts::Skipped);
        assert!(!skipped.ran());
        assert_eq!(skipped.zone_skips(), 0);

        let ran = BatchFacts::Ran { zone_skips: 3 };
        assert!(ran.ran());
        assert_eq!(ran.zone_skips(), 3);
    }
}
