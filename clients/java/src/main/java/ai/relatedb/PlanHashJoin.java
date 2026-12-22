package ai.relatedb;

import com.fasterxml.jackson.annotation.JsonProperty;

/**
 * The HashJoin and SemiMasker counters of one operator: the build rows, the
 * probe rows examined and the candidates the semi-mask rejected. Present on
 * {@link PlanActual#hashJoin} only when a join ran on the operator.
 */
public class PlanHashJoin {
    @JsonProperty("build_rows")
    public long buildRows;
    @JsonProperty("probe_rows")
    public long probeRows;
    @JsonProperty("semi_mask_rejected")
    public long semiMaskRejected;
}
