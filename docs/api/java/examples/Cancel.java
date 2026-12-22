package ai.relatedb.examples;

import java.util.concurrent.atomic.AtomicBoolean;

import ai.relatedb.Database;
import ai.relatedb.RelateException;

/** ADR-0906: cancel the statement running on a connection from another thread. */
public class Cancel {
    public static void main(String[] args) throws InterruptedException {
        try (Database db = Database.open(":memory:");
                Database.Connection conn = db.connect()) {
            AtomicBoolean done = new AtomicBoolean(false);
            // A cancel that lands before the statement starts is dropped
            // (it is not remembered), so the canceller repeats until it ends.
            Thread canceller = new Thread(() -> {
                while (!done.get()) {
                    try {
                        Thread.sleep(100);
                    } catch (InterruptedException e) {
                        return;
                    }
                    conn.cancel();
                }
            });
            canceller.start();
            try {
                conn.query("UNWIND range(1, 2000000000) AS x RETURN count(x) AS n");
                throw new IllegalStateException("expected the statement to be cancelled");
            } catch (RelateException expected) {
                System.out.println("cancelled: " + expected.getMessage());
            } finally {
                done.set(true);
                canceller.join();
            }

            // The connection is still usable.
            System.out.println("rows: " + conn.query("RETURN 1 AS n").rows().size());
        }
    }
}
