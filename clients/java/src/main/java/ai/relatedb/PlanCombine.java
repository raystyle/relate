package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.List;

/**
 * A {@code COMBINE} operator's PROFILE facts (ADR-0897): the per-source
 * records beside the fused stage's set size and the workspace bytes its maps
 * charged, both summed over the clause's input rows. Present on
 * {@link PlanActual#combine} only when the operator ran a COMBINE.
 */
public class PlanCombine {
    @JsonProperty("fused_entries")
    public long fusedEntries;
    @JsonProperty("fused_bytes")
    public long fusedBytes;
    public List<PlanCombineSource> sources;
}
