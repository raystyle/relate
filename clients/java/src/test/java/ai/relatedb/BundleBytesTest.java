package ai.relatedb;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import static org.junit.jupiter.api.Assertions.*;

/**
 * The bundle-bytes grammars (ADR-0835) through the Java client: the
 * ephemeral read-only open and the durable-target clone, driven over
 * the C ABI entry points — the same suite the FFI crate runs against
 * the boundary itself.
 */
public class BundleBytesTest {

    /**
     * Bytes of a {@code .rl} bundle holding one {@code :Seed} node with
     * its commit still in the WAL (close never checkpoints): an open
     * from these bytes answers the node only by replaying the tail,
     * exactly as a {@code .rl} path open does.
     */
    private static byte[] seedBundleBytes(Path dir) throws IOException {
        Path bundle = dir.resolve("seeded.rl");
        try (Database db = Database.open(bundle.toString());
             Database.Connection conn = db.connect()) {
            conn.query("CREATE (:Seed {name: 'ada'})");
        }
        return Files.readAllBytes(bundle);
    }

    @Test
    void openBytesAnswersTheBundlesRowsAndRefusesWrites(@TempDir Path dir) throws IOException {
        byte[] bytes = seedBundleBytes(dir);
        try (Database db = Database.openBytes(bytes);
             Database.Connection conn = db.connect()) {
            assertEquals(1L, conn.query("MATCH (n:Seed) RETURN count(n) AS n")
                    .rows().get(0).get(0));
            RelateException write = assertThrows(RelateException.class,
                    () -> conn.query("CREATE (:Nope)"));
            assertTrue(write.getMessage().contains("read-only"),
                    "the read-only refusal rides the statement: " + write.getMessage());
            RelateException checkpoint = assertThrows(RelateException.class, db::checkpoint);
            assertTrue(checkpoint.getMessage().contains("read-only"),
                    "the read-only refusal crosses the checkpoint's channel: "
                            + checkpoint.getMessage());
        }
    }

    @Test
    void openBytesRefusesMalformedSourcesNeverAnEmptyDatabase() {
        RelateException empty = assertThrows(RelateException.class,
                () -> Database.openBytes(new byte[0]));
        assertTrue(empty.getMessage().contains("existing database"),
                "the empty buffer is refused as a store: " + empty.getMessage());
        RelateException notBundle = assertThrows(RelateException.class,
                () -> Database.openBytes("not a bundle".getBytes(StandardCharsets.UTF_8)));
        assertTrue(notBundle.getMessage().contains("bundle"),
                "the malformed container is refused: " + notBundle.getMessage());
        RelateException nullBundle = assertThrows(RelateException.class,
                () -> Database.openBytes(null));
        assertTrue(nullBundle.getMessage().contains("existing database"),
                "a null bundle is the empty buffer's spelling: " + nullBundle.getMessage());
    }

    @Test
    void cloneFromBytesCreatesAWritableStoreInBothDestinationForms(@TempDir Path dir)
            throws IOException {
        byte[] bytes = seedBundleBytes(dir);
        for (String dest : List.of("clone", "clone.rl")) {
            Path target = dir.resolve(dest);
            Database.cloneFromBytes(bytes, target.toString());
            try (Database db = Database.open(target.toString());
                 Database.Connection conn = db.connect()) {
                assertEquals(1L, conn.query("MATCH (n:Seed) RETURN count(n) AS n")
                        .rows().get(0).get(0));
                conn.query("CREATE (:Grown)");
                assertEquals(2L, conn.query("MATCH (n) RETURN count(n) AS n")
                        .rows().get(0).get(0), "the clone at " + dest + " is writable");
            }
        }
    }

    @Test
    void cloneRefusalsLeaveNoDestinationBehind(@TempDir Path dir) throws IOException {
        byte[] bytes = seedBundleBytes(dir);
        Path fresh = dir.resolve("fresh");
        Path taken = dir.resolve("taken");
        Files.writeString(taken, "taken");

        RelateException notBundle = assertThrows(RelateException.class,
                () -> Database.cloneFromBytes(
                        "not a bundle".getBytes(StandardCharsets.UTF_8), fresh.toString()));
        assertTrue(notBundle.getMessage().contains("bundle"), notBundle.getMessage());
        RelateException takenDest = assertThrows(RelateException.class,
                () -> Database.cloneFromBytes(bytes, taken.toString()));
        assertTrue(takenDest.getMessage().contains("already exists"), takenDest.getMessage());
        assertEquals("taken", Files.readString(taken), "refused, not adopted");
        RelateException memory = assertThrows(RelateException.class,
                () -> Database.cloneFromBytes(bytes, ":memory:"));
        assertTrue(memory.getMessage().contains("clone destination must be"), memory.getMessage());
        RelateException nullDest = assertThrows(RelateException.class,
                () -> Database.cloneFromBytes(bytes, null));
        assertTrue(nullDest.getMessage().contains("null pointer"), nullDest.getMessage());

        assertTrue(Files.notExists(fresh), "a refused clone never creates the destination");
    }
}
