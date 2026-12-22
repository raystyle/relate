package ai.relatedb;

import java.util.ArrayList;
import java.util.List;

/**
 * The shared plan-tree walks the client tests read: one definition of each
 * pre-order fold over a {@link PlanNode} tree, so no test class carries its
 * own copy.
 */
final class PlanTreeAssertions {

    private PlanTreeAssertions() {
    }

    /**
     * Whether any profiled operator in the tree carries metrics with no
     * {@code rows}: the engine did not count it (ADR-0866).
     */
    static boolean hasUncountedOperator(PlanNode node) {
        if (node.actual != null && node.actual.rows == null) {
            return true;
        }
        return node.children.stream().anyMatch(PlanTreeAssertions::hasUncountedOperator);
    }

    /** Every node's warnings, pre-order. */
    static List<Notification> planWarnings(PlanNode node) {
        List<Notification> out = new ArrayList<>(node.warnings);
        for (PlanNode child : node.children) {
            out.addAll(planWarnings(child));
        }
        return out;
    }
}
