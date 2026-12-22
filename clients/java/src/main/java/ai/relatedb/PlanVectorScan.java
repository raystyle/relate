package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;

/**
 * The vector scans one operator ran, by the path that served each (ADR-0424):
 * the binary companion's prune and exact rerank, or the exact value sweep it
 * declines to, with the sweep's filter-first engagements counted beside them
 * (ADR-0894). Present on {@link PlanActual#vectorScan} only when a vector
 * scan ran on the operator.
 */
public class PlanVectorScan {
    @JsonProperty("value_scan")
    public long valueScan;
    public long companion;
    @JsonProperty("filter_first")
    public long filterFirst;
}
