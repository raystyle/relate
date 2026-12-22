package ai.relatedb.examples;

import ai.relatedb.Database;
import ai.relatedb.QueryType;
import ai.relatedb.RelateException;
import java.util.List;
import java.util.Map;

/**
 * Statement classification without execution (ADR-0773):
 * {@code Connection.classify} plans the statement as sent — parameters
 * bound, nothing executed — and answers the EXPLAIN run's result:
 * query type, plan and notifications, no rows.
 */
public class Classify {
    public static void main(String[] args) {
        var db = Database.open(":memory:");
        var conn = db.connect();

        // A PROFILE-wrapped write classifies WRITE and never executes —
        // the bare write too.
        for (String src : List.of("CREATE (n:Person)", "PROFILE CREATE (n:Person)")) {
            var classified = conn.classify(src);
            if (classified.getQueryType() != QueryType.WRITE) {
                throw new IllegalStateException("unexpected: " + src);
            }
            if (classified.getPlan() == null) {
                throw new IllegalStateException("the plan rides the result");
            }
        }
        var count = conn.query("MATCH (n:Person) RETURN count(n) AS c").rows().get(0).get(0);
        if (((Number) count).intValue() != 0) {
            throw new IllegalStateException("classification executed something");
        }

        // A syntax error throws the same text query() reports — the
        // caller's own statement, no EXPLAIN prefix injected.
        String classifiedMessage = null;
        try {
            conn.classify("MATCH (n RETURN n");
        } catch (RelateException e) {
            classifiedMessage = e.getMessage();
        }
        String ranMessage = null;
        try {
            conn.query("MATCH (n RETURN n");
        } catch (RelateException e) {
            ranMessage = e.getMessage();
        }
        if (classifiedMessage == null || !classifiedMessage.equals(ranMessage)
                || classifiedMessage.contains("EXPLAIN")) {
            throw new IllegalStateException("the echo must be the caller's own: " + classifiedMessage);
        }

        // Parameters bind, so the classification's plan is exactly the run's.
        var params = Map.of("name", "Ada");
        var withParams = conn.classify("MATCH (n:Person {name: $name}) RETURN n", params);
        if (withParams.getQueryType() != QueryType.READ) {
            throw new IllegalStateException("parameters must bind");
        }

        System.out.println("classify ok");
    }
}
