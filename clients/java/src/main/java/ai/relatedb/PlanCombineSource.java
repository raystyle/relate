package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;

/**
 * One {@code COMBINE} source's PROFILE record (ADR-0897). {@code source} is
 * the dot-joined 0-based ordinal path (a nested COMBINE's sources read
 * {@code "1.0"}); {@code kind} is {@code vector}, {@code fulltext} or
 * {@code combine}; {@code index} is null on a nested combine. A vector source
 * carries {@link #vectorScan} (the path that served it), a fulltext source
 * {@link #fulltextScan}; a nested combine carries neither — its inner sources do.
 */
public class PlanCombineSource {
    public String source;
    public String kind;
    public String index;
    /** Candidates the source's fetched lists held, summed over input rows. */
    public long candidates;
    @JsonProperty("vector_scan")
    public PlanVectorScan vectorScan;
    @JsonProperty("fulltext_scan")
    public PlanFulltextScan fulltextScan;
}
