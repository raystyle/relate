package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;

/**
 * One operator's PROFILE metrics; {@code null} on an EXPLAIN tree. Models
 * the plan/v1 {@code actual} object's keys — every counter the engine
 * emits — while the lenient plan mapper still tolerates keys added later.
 * {@code loops} and {@code kernel} are null when the wire carries null
 * (the seed row has no input child; no rung served the walk).
 */
public class PlanActual {
    /** Rows the operator produced; {@code null} when the engine did not count them (ADR-0866). */
    public Long rows;
    @JsonProperty("time_ms")
    public double timeMs;
    /** The operator's own time plus every descendant's. */
    @JsonProperty("total_time_ms")
    public double totalTimeMs;
    @JsonProperty("db_hits")
    public long dbHits;
    /** Candidate-resolution phase time, zero when the clause does no pattern work. */
    @JsonProperty("seek_ms")
    public double seekMs;
    /** Relationship-traversal phase time, zero when the clause does no pattern work. */
    @JsonProperty("walk_ms")
    public double walkMs;
    /** The input clause's rows (the operator ran once per input row); null at the root. */
    public Long loops;
    @JsonProperty("memory_bytes")
    public long memoryBytes;
    @JsonProperty("expression_built_bytes")
    public long expressionBuiltBytes;
    /** Per-operator peak working-set logical bytes above clause entry baseline (ADR-0871); null when zero. */
    @JsonProperty("peak_working_set_bytes")
    public Long peakWorkingSetBytes;
    public long hops;
    @JsonProperty("neighbor_walks")
    public long neighborWalks;
    @JsonProperty("node_reads")
    public long nodeReads;
    /** Whether the operator ran the batch scan/filter/project chain. */
    public boolean batched;
    @JsonProperty("zone_skips")
    public long zoneSkips;
    /** The traversal frontier's counters; all zeros when the clause walks no frontier. */
    public PlanFrontier frontier;
    /** The frontier rung's run-time decline name, or null when it never declined. */
    @JsonProperty("frontier_decline")
    public String frontierDecline;
    /** The expression-memo counters (ADR-0654); null when no memo was probed on the operator. */
    public PlanMemo memo;
    /** The vector scans by serving path (ADR-0424); null when no vector scan ran on the operator. */
    @JsonProperty("vector_scan")
    public PlanVectorScan vectorScan;
    /** The fulltext scans' work facts (ADR-0897); null when no fulltext scan ran on the operator. */
    @JsonProperty("fulltext_scan")
    public PlanFulltextScan fulltextScan;
    /** The COMBINE clause's per-source records and fused-stage facts (ADR-0897); null on every other operator. */
    public PlanCombine combine;
    /** The ExpandInto probe counters; null when no probe ran on the operator. */
    @JsonProperty("expand_into")
    public PlanExpandInto expandInto;
    /** The HashJoin / SemiMasker counters; null when no join ran on the operator. */
    @JsonProperty("hash_join")
    public PlanHashJoin hashJoin;
    public PlanStart start;
    /** Which rung served the clause's MATCH walk, or null when none did. */
    public PlanKernel kernel;
}
