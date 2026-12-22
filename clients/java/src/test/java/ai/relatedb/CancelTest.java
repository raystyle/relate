package ai.relatedb;

import java.util.concurrent.atomic.AtomicBoolean;

import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.*;

/** ADR-0906: Connection.cancel() ends the running statement from another thread. */
public class CancelTest {
    private static final String LONG =
            "UNWIND range(1, 100000) AS a UNWIND range(1, 100000) AS b RETURN a + b";

    @Test
    void cancelEndsARunningStatementAndTheConnectionStaysUsable() throws Exception {
        try (Database db = Database.open(":memory:");
                Database.Connection conn = db.connect()) {
            AtomicBoolean done = new AtomicBoolean(false);
            // A cancel that lands before the statement starts is dropped, so repeat.
            Thread canceller = new Thread(() -> {
                while (!done.get()) {
                    try {
                        Thread.sleep(10);
                    } catch (InterruptedException e) {
                        return;
                    }
                    conn.cancel();
                }
            });
            canceller.start();
            RelateException e;
            try {
                e = assertThrows(RelateException.class, () -> conn.query(LONG));
            } finally {
                done.set(true);
                canceller.join();
            }
            assertTrue(e.getMessage().contains("query cancelled"), e.getMessage());
            assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue());
        }
    }

    @Test
    void cancelBetweenStatementsIsDropped() {
        try (Database db = Database.open(":memory:");
                Database.Connection conn = db.connect()) {
            conn.cancel();
            conn.cancel();
            assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue());
        }
    }

    @Test
    void cancelAfterCloseIsANoOp() {
        try (Database db = Database.open(":memory:")) {
            Database.Connection conn = db.connect();
            conn.close();
            conn.cancel();
            conn.close();
        }
    }
}
