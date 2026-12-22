package ai.relatedb.examples;

import ai.relatedb.ClientException;
import ai.relatedb.Database;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * The bundle-bytes grammars (ADR-0835): open the store a {@code .rl}
 * bundle's bytes carry with no host file on the source side, then clone
 * those bytes into a durable writable store. The bundle here is written
 * through its path and read back — the same bytes a download or an
 * attachment would carry.
 */
public class BundleBytes {

    public static void main(String[] args) throws IOException {
        Path bundlePath = Path.of("bundle_bytes_doc.rl");
        Path clonePath = Path.of("bundle_bytes_copy.rl");
        try {
            try (Database db = Database.open(bundlePath.toString());
                 Database.Connection conn = db.connect()) {
                conn.query("CREATE (:Seed {name: 'ada'})");
            }
            // close() never checkpoints: the commit lives in the bundle's
            // WAL, so the bytes open must replay the tail to answer it
            byte[] bytes = Files.readAllBytes(bundlePath);

            try (Database db = Database.openBytes(bytes);
                 Database.Connection conn = db.connect()) {
                Object seeds = conn.query("MATCH (n:Seed) RETURN count(n) AS n")
                        .rows().get(0).get(0);
                if (!HydratedValues.equal(seeds, 1L)) {
                    throw new IllegalStateException("expected 1 Seed from the bytes: " + seeds);
                }
                try {
                    conn.query("CREATE (:Nope)");
                    throw new IllegalStateException("the bytes open is read-only: the write ran");
                } catch (ClientException e) {
                    // the typed read-only refusal, exactly like
                    // Database.openReadOnly — the kind is the discriminator
                    // (ADR-0745), never the message text; anything else
                    // is not this refusal
                    if (!"WriteOnReadOnlyAccessDatabase".equals(e.getKind())) {
                        throw e;
                    }
                }
            }

            Database.cloneFromBytes(bytes, clonePath.toString());
            try (Database db = Database.open(clonePath.toString());
                 Database.Connection conn = db.connect()) {
                Object seeds = conn.query("MATCH (n:Seed) RETURN count(n) AS n")
                        .rows().get(0).get(0);
                if (!HydratedValues.equal(seeds, 1L)) {
                    throw new IllegalStateException("the clone carries the source rows: " + seeds);
                }
                conn.query("CREATE (:Grown)"); // the clone is a writable store
            }
        } finally {
            Files.deleteIfExists(bundlePath);
            Files.deleteIfExists(clonePath);
        }
    }
}
