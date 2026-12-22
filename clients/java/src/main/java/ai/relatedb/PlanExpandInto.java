package ai.relatedb;

/**
 * The bound-both-ends ExpandInto probe counters of one operator: the probes
 * attempted and the probes that scanned the smaller-degree destination side.
 * Present on {@link PlanActual#expandInto} only when a probe ran.
 */
public class PlanExpandInto {
    public long probes;
    public long reversed;
}
