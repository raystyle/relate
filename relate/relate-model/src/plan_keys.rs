//! The plan wire form's key vocabulary (ADR-0344/0345): the names
//! `PlanNode::to_value` produces and every consumer reads, single-sourced
//! so drift between producer and consumer is a compile error, not a silent
//! mismatch. Its own module (the plan-node types and decoder stay in
//! `plan_wire`); the public path is `wire::plan_keys`.

use crate::wire::KernelRungWire;

pub const OPERATOR_TYPE: &str = "operatorType";
pub const ARGS: &str = "args";
pub const IDENTIFIERS: &str = "identifiers";
pub const CHILDREN: &str = "children";
pub const ID: &str = "Id";
pub const DETAILS: &str = "Details";
pub const ESTIMATED_ROWS: &str = "EstimatedRows";
/// Which planner ladder level produced `EstimatedRows` (ADR-0708): one of
/// [`EstimateProvenance::NAMES`](crate::wire::EstimateProvenance::NAMES). Emitted exactly when `EstimatedRows` is, never
/// alone. The one place the key (and its siblings in ADR-0708) are named.
pub const ESTIMATE_PROVENANCE: &str = "EstimateProvenance";
/// The fused parent operator's `Id` (virtual plan operators) — present
/// exactly on a fused virtual child: a display-only breakdown step of its
/// fused parent operator, never an executed one. The key's presence IS
/// the fused fact (the `Batched` flag's presence-only shape); there is no
/// separate flag. A fused child never carries the PROFILE metric block:
/// rows, time and memory stay the fused parent's clause totals.
pub const FUSED_INTO: &str = "FusedInto";
/// The plan's peak logical workspace bytes (ADR-0463's receipt): the
/// root's one admission figure, emitted when admission is on.
pub const PEAK_LOGICAL_BYTES: &str = "PeakLogicalBytes";
/// Statement-wide peak working-set logical bytes across all operators
/// (ADR-0871): emitted on the root PROFILE node when nonzero.
pub const STATEMENT_PEAK_WORKING_SET_BYTES: &str = "StatementPeakWorkingSetBytes";
/// The batched `CALL { … } IN TRANSACTIONS` body role marker
/// (REL8-2047): the `CallSubquery` parent operator's non-negative id on
/// the root of a body subtree the plan renders as children, so a walk can
/// tell a body operator from the pipeline's data-flow child — the
/// `FusedInto` shape for the display-only steps. Absent on every node of
/// the statement's own pipeline.
pub const BODY_OF: &str = "BodyOf";
/// The walk-side keys a fused virtual child never carries (virtual plan
/// operators): the walk's read kinds and its phase time stay the fused
/// parent's. The fused-child parser rejects these together with
/// [`METRIC_BLOCK_KEYS`] at one site — never a hand-listed subset there.
pub const FUSED_CHILD_NEVER: [&str; 3] = [HOPS, NEIGHBOR_WALKS, WALK_TIME_NS];
/// The block's keys every profiled operator carries: all of
/// [`METRIC_BLOCK_KEYS`] but [`ROWS`], which is absent when the engine did
/// not count the operator's rows (ADR-0866). The one list the block is
/// derived from.
pub const METRIC_BLOCK_REQUIRED: [&str; 4] =
    [TIME_NS, DB_HITS, MEMORY_BYTES, EXPRESSION_BUILT_BYTES];
/// The PROFILE metric block's five scalar keys (ADR-0344 phase 2): [`ROWS`]
/// then [`METRIC_BLOCK_REQUIRED`], derived from it — one table for the
/// accessor's scalar read, the fused-child parser's rejection set and the
/// fixtures, so a sixth scalar metric extends one list instead of every
/// hand-listed copy.
pub const METRIC_BLOCK_KEYS: [&str; 5] = {
    let mut keys = [ROWS; 5];
    let mut at = 0;
    while at < METRIC_BLOCK_REQUIRED.len() {
        keys[at + 1] = METRIC_BLOCK_REQUIRED[at];
        at += 1;
    }
    keys
};
/// PROFILE metrics (ADR-0344 phase 2).
pub const ROWS: &str = "Rows";
pub const TIME_NS: &str = "TimeNs";
/// PROFILE metric fields (ADR-0344 metric fields).
pub const DB_HITS: &str = "DbHits";
pub const MEMORY_BYTES: &str = "MemoryBytes";
/// The expression allocation bytes a profiled clause charged against the
/// ADR-0463 statement budget, emitted with the metric block.
pub const EXPRESSION_BUILT_BYTES: &str = "ExpressionBuiltBytes";
/// Per-operator peak working-set logical bytes charged above clause entry
/// baseline (ADR-0871), emitted on a PROFILE node only when nonzero.
pub const PEAK_WORKING_SET_BYTES: &str = "PeakWorkingSetBytes";
/// The store-read mix behind `DbHits` (LABS-369): the kinds the one
/// total blends — relationship hops, neighbor walks, node-store reads.
pub const HOPS: &str = "Hops";
pub const NEIGHBOR_WALKS: &str = "NeighborWalks";
pub const NODE_READS: &str = "NodeReads";
/// The read-kind keys in canonical wire order.
pub const READ_KIND_KEYS: [&str; 3] = [HOPS, NEIGHBOR_WALKS, NODE_READS];
/// The phase times the read kinds' store work spent (LABS-448): the
/// seek (candidate resolution and admission — the `Nodes` kind's
/// work) and the walk (relationship traversal — the `Rels`/`Degree`
/// kinds' work), inclusive of a multi-element pattern's nested
/// phases. Emitted together with the metric block and the kinds.
pub const SEEK_TIME_NS: &str = "SeekTimeNs";
/// See [`SEEK_TIME_NS`].
pub const WALK_TIME_NS: &str = "WalkTimeNs";
/// The phase-time keys in canonical wire order.
pub const PHASE_KEYS: [&str; 2] = [SEEK_TIME_NS, WALK_TIME_NS];
/// The phase-time and read-kind keys together, derived from [`PHASE_KEYS`] and [`READ_KIND_KEYS`].
pub const PHASES_AND_READS_KEYS: [&str; 5] = [
    PHASE_KEYS[0],
    PHASE_KEYS[1],
    READ_KIND_KEYS[0],
    READ_KIND_KEYS[1],
    READ_KIND_KEYS[2],
];
/// The walk's chosen start (LABS-369): the pattern element index, its
/// direction, and the reason class (`bound-pivot`, `cheapest`,
/// `seek-anchored`, `index-0`) — the fact an opaque `Expand` hid.
pub const START_ELEMENT: &str = "StartElement";
pub const START_BACKWARD: &str = "StartBackward";
pub const START_REASON: &str = "StartReason";
/// Which rung served the clause's `MATCH` walk (LABS-1117), one of the
/// `KERNEL_RUNGS` vocabulary — emitted only when a rung served the
/// clause, with the metric set (a non-`MATCH` clause and a batch-chain
/// `MATCH` emit no key).
pub const KERNEL_RUNG: &str = "KernelRung";
/// The chain rung's hop count (LABS-1117) — emitted with `KernelRung`
/// when the rung is the chain, never for another rung.
pub const KERNEL_HOPS: &str = "KernelHops";
/// The store's active pattern-engine rung (LABS-1117): `auto`, `nfa`,
/// or `walk`, emitted on every `MATCH` operator of an EXPLAIN and
/// PROFILE tree — the one static rung fact the plan can state.
pub const PATTERN_ENGINE: &str = "PatternEngine";
/// The kernel-rung vocabulary (LABS-1117), the typed [`KernelRungWire`]'s
/// name list — one spelling, never a second list and never a fabricated
/// variant value. The executor's `KernelRung::as_str` reads the same name
/// constants, and the mapping is pinned by `relate`'s
/// `decline_and_start_reason_names_match_the_wire_tables`, like the start
/// reasons and the run-time declines.
pub const KERNEL_RUNGS: [&str; 4] = KernelRungWire::NAMES;
/// Whether the clause ran ADR-0468's batch scan/filter/project chain
/// over `Chunk` (LABS-359) — emitted only when true (like the start
/// trio's presence-only-when-walked), with the metric set.
pub const BATCHED: &str = "Batched";
/// The batch filter's zone skips (LABS-645): conjunct-batch
/// evaluations the chunk's derived min/max zone metadata provably
/// replaced with the correct empty survivor set — emitted only when
/// nonzero (a count's presence-only shape), with the metric set.
pub const ZONE_SKIPS: &str = "ZoneSkips";
/// Bound-both-ends ExpandInto probe attempts. Emitted with the ExpandInto
/// group only when nonzero.
pub const EXPAND_INTO_PROBES: &str = "ExpandIntoProbes";
/// ExpandInto probes that scanned from the smaller-degree destination side.
/// Emitted as part of the ExpandInto group whenever `ExpandIntoProbes > 0`
/// (including when 0).
pub const EXPAND_INTO_REVERSED: &str = "ExpandIntoReversed";
/// The ExpandInto group keys, in canonical wire order (probes, reversed).
pub const EXPAND_INTO_GROUP_KEYS: [&str; 2] = [EXPAND_INTO_PROBES, EXPAND_INTO_REVERSED];
/// Hash-join build table rows. Emitted with the HashJoin group only when nonzero.
pub const HASH_JOIN_BUILD_ROWS: &str = "HashJoinBuildRows";
/// Hash-join probe stream rows examined.
pub const HASH_JOIN_PROBE_ROWS: &str = "HashJoinProbeRows";
/// Candidates rejected by the semi-masker SIP bitset/set.
pub const SEMI_MASK_REJECTED: &str = "SemiMaskRejected";
/// The HashJoin group keys, in canonical wire order (build, probe, rejected).
pub const HASH_JOIN_GROUP_KEYS: [&str; 3] = [
    HASH_JOIN_BUILD_ROWS,
    HASH_JOIN_PROBE_ROWS,
    SEMI_MASK_REJECTED,
];
/// Vector scans the exact `Value` sweep answered (the companion declined or
/// is off). Emitted with the group whenever a scan ran (including when 0).
pub const VECTOR_SCAN_VALUE: &str = "VectorScanValue";
/// Vector scans the binary companion pruned and an exact rerank answered
/// (ADR-0424). Emitted with the group whenever a scan ran (including when 0).
pub const VECTOR_SCAN_COMPANION: &str = "VectorScanCompanion";
/// Exact sweeps the filter-first pre-filter served (ADR-0892, ADR-0894) —
/// the runtime engagement fact the EXPLAIN marker's `filter-first:
/// eligible` cannot state. Emitted with the group whenever a scan ran
/// (including when 0: the score-first decline).
pub const VECTOR_SCAN_FILTER_FIRST: &str = "VectorScanFilterFirst";
/// The vector-scan group keys, in canonical wire order (value, companion,
/// filter-first).
pub const VECTOR_SCAN_GROUP_KEYS: [&str; 3] = [
    VECTOR_SCAN_VALUE,
    VECTOR_SCAN_COMPANION,
    VECTOR_SCAN_FILTER_FIRST,
];
/// Posting entries a fulltext scan's resolved clauses carried (ADR-0897 §9).
/// Emitted with the group whenever a fulltext scan ran (including when 0).
pub const FULLTEXT_SCAN_POSTINGS_READ: &str = "FulltextScanPostingsRead";
/// Documents a fulltext scan's boolean combination admitted and scored.
pub const FULLTEXT_SCAN_DOCS_SCORED: &str = "FulltextScanDocsScored";
/// Fulltext corpus resolves a cache or memo hit served (no build ran).
pub const FULLTEXT_SCAN_CORPUS_WARM: &str = "FulltextScanCorpusWarm";
/// Corpus resolves that built, of any kind: the derived sum of
/// `FulltextScanCorpusCold`, `FulltextScanCorpusRebuilt` and
/// `FulltextScanCorpusStatementBuilt` (ADR-0930). Emitted beside them, never
/// stored as a counter and never read back by the decoder.
pub const FULLTEXT_SCAN_CORPUS_BUILT: &str = "FulltextScanCorpusBuilt";
/// Corpus resolves that built the corpus in the shared graph cache from
/// an empty slot (a first build of that index, ADR-0930).
pub const FULLTEXT_SCAN_CORPUS_COLD: &str = "FulltextScanCorpusCold";
/// Corpus resolves that rebuilt a shared-cache corpus a write had
/// outdated (ADR-0930).
pub const FULLTEXT_SCAN_CORPUS_REBUILT: &str = "FulltextScanCorpusRebuilt";
/// Corpus resolves the graph cache did not serve, so the statement built
/// its own corpus (an uncommitted write overlay, an older snapshot, an
/// at-ceiling memo's uncached build; ADR-0930).
pub const FULLTEXT_SCAN_CORPUS_STATEMENT_BUILT: &str = "FulltextScanCorpusStatementBuilt";
/// Corpus resolves a stale cached corpus served with an overlay of the
/// documents edited since it was built, so no build ran (ADR-0973). Counted
/// beside warm and built; the answer is the one a rebuild gives.
pub const FULLTEXT_SCAN_CORPUS_DELTA: &str = "FulltextScanCorpusDelta";
/// Documents the builds of the three build outcomes processed (ADR-0930).
pub const FULLTEXT_SCAN_CORPUS_DOCUMENTS: &str = "FulltextScanCorpusDocuments";
/// Nanoseconds the builds spent enumerating the indexed population
/// (ADR-0930). `0` is "no build ran"; a build that ran never reports `0`.
pub const FULLTEXT_SCAN_BUILD_ENUMERATE_NS: &str = "FulltextScanBuildEnumerateNs";
/// Nanoseconds the builds spent reading the indexed properties and
/// tokenizing them, across the build pool's chunks (ADR-0930).
pub const FULLTEXT_SCAN_BUILD_READ_TOKENIZE_NS: &str = "FulltextScanBuildReadTokenizeNs";
/// Nanoseconds the builds spent assembling the corpus from the chunks
/// (ADR-0930).
pub const FULLTEXT_SCAN_BUILD_ASSEMBLE_NS: &str = "FulltextScanBuildAssembleNs";
/// The fulltext-scan group keys, in canonical wire order (postings read,
/// docs scored, corpus warm / built (derived) / cold / rebuilt /
/// statement-built, delta, documents, the three build phase times).
pub const FULLTEXT_SCAN_GROUP_KEYS: [&str; 12] = [
    FULLTEXT_SCAN_POSTINGS_READ,
    FULLTEXT_SCAN_DOCS_SCORED,
    FULLTEXT_SCAN_CORPUS_WARM,
    FULLTEXT_SCAN_CORPUS_BUILT,
    FULLTEXT_SCAN_CORPUS_COLD,
    FULLTEXT_SCAN_CORPUS_REBUILT,
    FULLTEXT_SCAN_CORPUS_STATEMENT_BUILT,
    FULLTEXT_SCAN_CORPUS_DELTA,
    FULLTEXT_SCAN_CORPUS_DOCUMENTS,
    FULLTEXT_SCAN_BUILD_ENUMERATE_NS,
    FULLTEXT_SCAN_BUILD_READ_TOKENIZE_NS,
    FULLTEXT_SCAN_BUILD_ASSEMBLE_NS,
];
/// The fused stage's set size of a `COMBINE` clause (ADR-0897 §9), summed
/// over the clause's input rows. Emitted with `CombineSources`.
pub const COMBINE_FUSED_ENTRIES: &str = "CombineFusedEntries";
/// The bytes the fused maps charged to the workspace (ADR-0463), summed
/// over the clause's input rows (`0` when no memory ledger is installed).
pub const COMBINE_FUSED_BYTES: &str = "CombineFusedBytes";
/// The fused-stage group keys, in canonical wire order (entries, bytes).
pub const COMBINE_FUSED_GROUP_KEYS: [&str; 2] = [COMBINE_FUSED_ENTRIES, COMBINE_FUSED_BYTES];
/// The per-source records of a `COMBINE` clause (ADR-0897 §9): a list of
/// maps, one per source in first-seen order (the outermost COMBINE's
/// source order, a nested COMBINE's sources following their enclosing
/// source). Each entry carries [`COMBINE_SOURCE_PATH`],
/// [`COMBINE_SOURCE_KIND`], [`COMBINE_SOURCE_CANDIDATES`], an
/// [`COMBINE_SOURCE_INDEX`] on an index source, and the scan group of its
/// kind — `VectorScan*` ([`VECTOR_SCAN_GROUP_KEYS`]) on a vector source,
/// `FulltextScan*` ([`FULLTEXT_SCAN_GROUP_KEYS`]) on a fulltext one,
/// neither on a nested combine — spelled with the node-level keys.
pub const COMBINE_SOURCES: &str = "CombineSources";
/// A source entry's ordinal path from the outermost COMBINE, dot-joined
/// and 0-based (`"1"`, or `"1.0"` for the first source of the COMBINE
/// that is the outer one's second source).
pub const COMBINE_SOURCE_PATH: &str = "Source";
/// A source entry's kind, one of `CombineSourceKind`'s wire names.
pub const COMBINE_SOURCE_KIND: &str = "Kind";
/// A source entry's index name (absent on a nested combine entry).
pub const COMBINE_SOURCE_INDEX: &str = "Index";
/// Candidates a source's fetched lists held, summed over input rows.
pub const COMBINE_SOURCE_CANDIDATES: &str = "Candidates";
/// The frontier family's run counters (ADR-0478): the BFS's edge
/// visits, completed levels, and accepted endpoints — emitted only
/// when the family ran the clause (`levels > 0`), the three together
/// (a half-present trio is a wire-contract break), with the metric
/// set.
pub const FRONTIER_EDGES: &str = "FrontierEdges";
pub const FRONTIER_LEVELS: &str = "FrontierLevels";
pub const FRONTIER_ENDPOINTS: &str = "FrontierEndpoints";
/// The frontier-NFA rung's own PROFILE facts (ADR-0478 §3, ADR-0516),
/// riding the frontier trio's presence-only-when-engaged group: the
/// (node, state) cells the runs created, the re-arrival rule memo's
/// hits and misses, the admission asks by verdict
/// (representative-proof / search-proven / search-disproven /
/// declined-exhausted), and the budget fraction the rule's work
/// spent — the seven integers and the one float emitted together
/// with the trio, a half-present set a wire-contract break.
pub const FRONTIER_CELLS: &str = "FrontierCells";
pub const FRONTIER_MEMO_HITS: &str = "FrontierMemoHits";
pub const FRONTIER_MEMO_MISSES: &str = "FrontierMemoMisses";
pub const FRONTIER_REPRESENTATIVE_PROOFS: &str = "FrontierRepresentativeProofs";
pub const FRONTIER_SEARCH_PROVEN: &str = "FrontierSearchProven";
pub const FRONTIER_SEARCH_DISPROVEN: &str = "FrontierSearchDisproven";
pub const FRONTIER_DECLINED_EXHAUSTED: &str = "FrontierDeclinedExhausted";
pub const FRONTIER_BUDGET_FRACTION: &str = "FrontierBudgetFraction";
/// The group's ten integer keys in the order of `PlanFrontierWire`'s
/// fields (edges, levels, endpoints, cells, memo hits, memo misses,
/// representative proofs, search proven, search disproven, declined
/// exhausted): the one table the decoder, the producer and any consumer
/// iterate.
pub const FRONTIER_GROUP_KEYS: [&str; 10] = [
    FRONTIER_EDGES,
    FRONTIER_LEVELS,
    FRONTIER_ENDPOINTS,
    FRONTIER_CELLS,
    FRONTIER_MEMO_HITS,
    FRONTIER_MEMO_MISSES,
    FRONTIER_REPRESENTATIVE_PROOFS,
    FRONTIER_SEARCH_PROVEN,
    FRONTIER_SEARCH_DISPROVEN,
    FRONTIER_DECLINED_EXHAUSTED,
];
/// The expression-memo group (ADR-0654): the probes, hits, inserts,
/// refused inserts, table bytes and disabled-memo count the operator's
/// memos reported, emitted together only on a PROFILE node whose memos
/// were probed at least once (`MemoProbes > 0`) — absent means no memo
/// was used. `MemoBytes` is never part of `MemoryBytes` (ADR-0654 §2).
pub const MEMO_PROBES: &str = "MemoProbes";
pub const MEMO_HITS: &str = "MemoHits";
pub const MEMO_INSERTS: &str = "MemoInserts";
pub const MEMO_REFUSED: &str = "MemoRefused";
pub const MEMO_BYTES: &str = "MemoBytes";
pub const MEMO_DISABLED_COUNT: &str = "MemoDisabledCount";
/// The group's six integer keys in the order of `PlanMemoWire`'s fields
/// (probes, hits, inserts, refused, bytes, disabled count): the one table
/// the decoder, the producer and any consumer iterate.
pub const MEMO_GROUP_KEYS: [&str; 6] = [
    MEMO_PROBES,
    MEMO_HITS,
    MEMO_INSERTS,
    MEMO_REFUSED,
    MEMO_BYTES,
    MEMO_DISABLED_COUNT,
];
/// The `CALL { … } IN TRANSACTIONS` batch facts (REL8-2047): the batch
/// counters — run, committed, rolled back — and the per-batch maxima (the
/// input batch's and the installed output's retained row bytes, the
/// scratch the batch created, the redo log's reserved bytes at commit —
/// the WAL payload it wrote), emitted together only on a PROFILE node
/// whose arm ran batches (`InTxBatches > 0`), with the metric set — a
/// half-present set is a wire-contract break.
pub const IN_TX_BATCHES: &str = "InTxBatches";
pub const IN_TX_COMMITTED: &str = "InTxCommitted";
pub const IN_TX_ROLLED_BACK: &str = "InTxRolledBack";
pub const IN_TX_PEAK_INPUT_ROWS_BYTES: &str = "InTxPeakInputRowsBytes";
pub const IN_TX_PEAK_OUTPUT_ROWS_BYTES: &str = "InTxPeakOutputRowsBytes";
pub const IN_TX_PEAK_SCRATCH_BYTES: &str = "InTxPeakScratchBytes";
pub const IN_TX_PEAK_WAL_BYTES: &str = "InTxPeakWalBytes";
/// The group's seven integer keys in the order of `PlanInTxWire`'s fields
/// (batches, committed, rolled back, peak input bytes, peak output bytes,
/// peak scratch bytes, peak WAL bytes): the one table the decoder, the
/// producer and any consumer iterate.
pub const IN_TX_GROUP_KEYS: [&str; 7] = [
    IN_TX_BATCHES,
    IN_TX_COMMITTED,
    IN_TX_ROLLED_BACK,
    IN_TX_PEAK_INPUT_ROWS_BYTES,
    IN_TX_PEAK_OUTPUT_ROWS_BYTES,
    IN_TX_PEAK_SCRATCH_BYTES,
    IN_TX_PEAK_WAL_BYTES,
];
/// The memo types behind the group, one name each from
/// [`MemoKindWire::NAMES`](crate::wire::MemoKindWire::NAMES) — emitted
/// only on the plan root, beside the group (ADR-0654 §3).
pub const MEMO_KINDS: &str = "MemoKinds";
/// Why the frontier rung did not serve the clause, one of the
/// `DECLINE_REASONS` vocabulary — emitted with the metric set when the
/// rung declined at plan time (counters absent: it never ran) or engaged,
/// ran, and fell through (ADR-0516, counters beside it).
pub const FRONTIER_DECLINE_REASON: &str = "FrontierDeclineReason";
/// The decline vocabulary: first the run-time declines (ADR-0516), the
/// executor's `FrontierRunDecline::as_str` names, then the plan-time
/// gates' (ADR-0478), `FrontierDecline::as_str` — single-sourced here so
/// a renamed decline fails loudly at the wire boundary, like the start
/// reasons. Each name is its own constant, read by the executor's
/// vocabulary macros and by the table below.
pub const DECLINE_REARRIVAL_BUDGET: &str = "rearrival-budget";
pub const DECLINE_TABLE_BUDGET: &str = "table-budget";
pub const DECLINE_SHORT_CAP: &str = "short-cap";
pub const DECLINE_MULTIPLE_PATTERNS: &str = "multiple-patterns";
pub const DECLINE_CARRYING_ROW: &str = "carrying-row";
pub const DECLINE_MODE: &str = "mode";
pub const DECLINE_NESTED_SPINE: &str = "nested-spine";
pub const DECLINE_ALL_REDUCE_GROUP: &str = "all-reduce-group";
pub const DECLINE_PINNED_BINDING: &str = "pinned-binding";
pub const DECLINE_CONJUNCT: &str = "conjunct";
pub const DECLINE_NFA_SHAPE: &str = "nfa-shape";
pub const DECLINE_GUARDED_GROUP: &str = "guarded-group";
pub const DECLINE_FULL_ENUMERATION: &str = "full-enumeration";
pub const DECLINE_ORDERED_CAP: &str = "ordered-cap";
pub const DECLINE_PATH_COUNT: &str = "path-count";
pub const DECLINE_PATH_CONSUMER: &str = "path-consumer";
pub const DECLINE_COST: &str = "cost";
/// The decline names, in the vocabulary's own order.
pub const DECLINE_REASONS: [&str; 17] = [
    DECLINE_REARRIVAL_BUDGET,
    DECLINE_TABLE_BUDGET,
    DECLINE_SHORT_CAP,
    DECLINE_MULTIPLE_PATTERNS,
    DECLINE_CARRYING_ROW,
    DECLINE_MODE,
    DECLINE_NESTED_SPINE,
    DECLINE_ALL_REDUCE_GROUP,
    DECLINE_PINNED_BINDING,
    DECLINE_CONJUNCT,
    DECLINE_NFA_SHAPE,
    DECLINE_GUARDED_GROUP,
    DECLINE_FULL_ENUMERATION,
    DECLINE_ORDERED_CAP,
    DECLINE_PATH_COUNT,
    DECLINE_PATH_CONSUMER,
    DECLINE_COST,
];
/// The start-reason vocabulary (LABS-369), the executor's
/// `StartReason::as_str` names — single-sourced here so a renamed
/// reason fails loudly at the wire boundary, like the warning names.
/// Each name is its own constant, so the variant↔name mapping reads the
/// same spelling this table does (the shape [`KernelRungWire`] takes for
/// the rungs).
pub const REASONS: [&str; 4] = [
    START_REASON_BOUND_PIVOT,
    START_REASON_CHEAPEST,
    START_REASON_SEEK_ANCHORED,
    START_REASON_INDEX_ZERO,
];
/// The bound-pivot start reason: see [`REASONS`].
pub const START_REASON_BOUND_PIVOT: &str = "bound-pivot";
/// The cheapest-start reason: see [`REASONS`].
pub const START_REASON_CHEAPEST: &str = "cheapest";
/// The seek-anchored start reason: see [`REASONS`].
pub const START_REASON_SEEK_ANCHORED: &str = "seek-anchored";
/// The first-element (un-optimised) start reason: see [`REASONS`].
pub const START_REASON_INDEX_ZERO: &str = "index-0";
/// The typed warnings the node carries (typed node warnings): a list
/// of warning maps from the [`PlanWarning`](crate::wire::PlanWarning)
/// vocabulary, present only when the node carries one. Each map
/// carries the warning's name and, when the warning has a payload
/// (the `LabelDisjunctionScan` warning's index pairs), that payload —
/// one spelling for the producer and every consumer.
pub const WARNINGS: &str = "warnings";
/// The warning map's name field (typed node warnings).
pub const WARNING_NAME: &str = "name";
/// The warning map's severity field (ADR-0916): `INFORMATION` or
/// `WARNING`, the severity of the notification kind the warning projects to.
pub const WARNING_SEVERITY: &str = "severity";
/// The warning map's payload field (typed node warnings): the
/// `LabelDisjunctionScan` warning's index-pair text.
pub const WARNING_INDEX: &str = "index";
/// The Neo4j-facing root args (ADR-0357): the plan's rendered text —
/// Neo4j's plan root carries it and tooling (Browser's Code tab,
/// strict clients) renders from it. The engine's own args stay as
/// they are; the one decoration lives on `PlanNode` (the
/// `relate` crate's `to_neo4j_value`, this vocabulary's only
/// writer) and each surface calls it at its boundary.
pub const STRING_REPRESENTATION: &str = "string-representation";
/// The planner and runtime identity args (ADR-0357): `planner` names
/// the planner, `planner-impl`/`planner-version` its implementation
/// and version; `runtime`/`runtime-impl`/`runtime-version` the same
/// for the runtime; `version` is the Cypher language version — Neo4j's
/// plan root carries all of them and tooling (cypher-shell's summary
/// block, Browser's footer) reads them.
pub const PLANNER_IMPL: &str = "planner-impl";
/// See [`PLANNER_IMPL`].
pub const PLANNER: &str = "planner";
/// See [`PLANNER_IMPL`].
pub const PLANNER_VERSION: &str = "planner-version";
/// See [`PLANNER_IMPL`].
pub const RUNTIME: &str = "runtime";
/// See [`PLANNER_IMPL`].
pub const RUNTIME_IMPL: &str = "runtime-impl";
/// See [`PLANNER_IMPL`].
pub const RUNTIME_VERSION: &str = "runtime-version";
/// See [`PLANNER_IMPL`]: the Cypher language version the plan ran
/// under.
pub const VERSION: &str = "version";
/// See [`PLANNER_IMPL`]: Neo4j's `Memory` arg — the root mirrors this
/// engine's row-materialization bytes under it (ADR-0357).
pub const MEMORY: &str = "Memory";

/// Profile-only ride-along key groups emitted exclusively on profiled executed nodes.
pub const PROFILE_ONLY_GROUPS: &[&[&str]] = &[
    &[START_ELEMENT, START_BACKWARD, START_REASON],
    &[KERNEL_RUNG, KERNEL_HOPS],
    &[BATCHED, ZONE_SKIPS, PEAK_WORKING_SET_BYTES],
    &EXPAND_INTO_GROUP_KEYS,
    &HASH_JOIN_GROUP_KEYS,
    &VECTOR_SCAN_GROUP_KEYS,
    &FULLTEXT_SCAN_GROUP_KEYS,
    &COMBINE_FUSED_GROUP_KEYS,
    &[COMBINE_SOURCES],
    &FRONTIER_GROUP_KEYS,
    &[FRONTIER_BUDGET_FRACTION, FRONTIER_DECLINE_REASON],
    &MEMO_GROUP_KEYS,
    &[MEMO_KINDS],
    &IN_TX_GROUP_KEYS,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The block is `Rows` then the required keys, derived from one list
    /// (ADR-0866: `Rows` alone may be absent on a profiled operator).
    #[test]
    fn metric_block_keys_are_rows_then_the_required_keys() {
        let mut expected = vec![ROWS];
        expected.extend(METRIC_BLOCK_REQUIRED);
        assert_eq!(METRIC_BLOCK_KEYS.to_vec(), expected);
    }
}
