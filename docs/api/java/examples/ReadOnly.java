package ai.relatedb.examples;

import ai.relatedb.Database;
import ai.relatedb.RelateException;

public class ReadOnly {
    public static void main(String[] args) {
        var db = Database.open(":memory:");
        var conn = db.connect();

        // Run a stored user statement read-only on the connection the
        // application also writes with (ADR-0887). The write is refused at
        // admission, before any work, with the AccessMode code.
        try {
            conn.readOnly(() -> conn.query("CREATE (:Probe {k: 1})"));
            throw new IllegalStateException("expected the AccessMode refusal");
        } catch (RelateException expected) {
            if (!"Neo.ClientError.Statement.AccessMode".equals(expected.getCode())) {
                throw expected;
            }
        }

        // Reads run in the scope, and the mode is restored afterwards: the
        // connection writes again.
        var one = conn.readOnly(() -> conn.query("RETURN 1 AS n"));
        if (((Number) one.rows().get(0).get(0)).intValue() != 1) {
            throw new IllegalStateException("unexpected");
        }
        conn.query("CREATE (:Probe {k: 1})");
    }
}
