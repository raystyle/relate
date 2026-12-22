package ai.relatedb;

import java.util.List;
import java.util.Map;

import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.assertEquals;

/**
 * The strict-UTF-8/NUL/null crossing matrix (REL8-3300): every
 * caller-typed String entry — parameter values, list elements,
 * parameter names, nested map keys, query text, store uris, clone
 * destinations, namespace names — and the refusal shape each
 * crossing asserts, drawn from the shared corpus and shapes in
 * {@link TestStrings}.
 */
public class StringCrossingTest {

    @Test
    void loneSurrogateStringValuesRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("cannot bind parameter \"v\"",
                    () -> conn.query("RETURN $v", ParamFixtures.params(bad)));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void loneSurrogateListElementsRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("cannot bind list element",
                    () -> conn.query("RETURN $v", ParamFixtures.params(List.of("x", bad))));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void loneSurrogateNestedMapKeysRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("cannot bind nested map parameter",
                    () -> conn.query("RETURN $v", ParamFixtures.params(Map.of(bad, 1))));
            // a map inside a list: the null name is the list-element
            // spelling, so the container names that, not "null"
            TestStrings.assertLoneSurrogateRefusal("cannot bind list element map",
                    () -> conn.query("RETURN $v",
                            ParamFixtures.params(List.of(Map.of(bad, 1)))));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void loneSurrogateParameterNamesRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("cannot bind parameter: key",
                    () -> conn.query("RETURN 1 AS n", ParamFixtures.named(bad, 1)));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void loneSurrogateWritesRefuseWithoutMutating() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("cannot bind parameter \"v\"",
                    () -> conn.query("CREATE (f:File {name: $v})", ParamFixtures.params(bad)));
        }
        assertEquals(0, ((Number) conn.query("MATCH (f:File) RETURN count(f) AS n")
                .rows().get(0).get(0)).intValue(), "a refused write never lands");
    }

    @Test
    void surrogatePairsRoundTrip() {
        for (String paired : List.of("a\uD800\uDC00b", "\uD83D\uDE00")) {
            assertEquals(paired, ParamFixtures.scalar("RETURN $v", paired));
        }
        Database db = Database.open(":memory:");
        db.connect().query("CREATE (t:Tag {name: $v})", ParamFixtures.params("a\uD83D\uDE00b"));
        assertEquals("a\uD83D\uDE00b", db.connect().query("MATCH (t:Tag) RETURN t.name AS name")
                .rows().get(0).get(0), "a valid pair survives a write and a read");
    }

    @Test
    void interiorNulParameterNameRefusesLoudly() {
        // A name is a NUL-terminated ABI string: an interior NUL would
        // bind the parameter under the truncated name instead.
        Database db = Database.open(":memory:");
        TestStrings.assertInteriorNulRefusal("cannot bind parameter: key",
                () -> db.connect().query("RETURN 1 AS n", ParamFixtures.named("a\u0000b", 1)));
    }

    @Test
    void loneSurrogateQueryTextRefusesLoudly() {
        // The statement crossing validates the query text like the params:
        // a lone surrogate never reaches the engine rewritten as '?'.
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("query text",
                    () -> conn.query("RETURN '" + bad + "' AS s"));
            TestStrings.assertLoneSurrogateRefusal("query text",
                    () -> conn.classify("RETURN '" + bad + "' AS s"));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void nullQueryTextRefusesLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        TestStrings.assertNullRefusal("query text", () -> conn.query((String) null));
        TestStrings.assertNullRefusal("query text", () -> conn.classify((String) null));
    }

    @Test
    void interiorNulQueryTextRefusesLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        // The ABI reads statement text as a NUL-terminated string: an
        // interior NUL would silently truncate it.
        TestStrings.assertInteriorNulRefusal("query text",
                () -> conn.query("RETURN 1 AS a\u0000b"));
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusal");
    }

    @Test
    void interiorNulNamespaceNamesRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        // A NUL-terminated ABI string truncates at an interior NUL
        // ("neo4j\u0000x" would land as "neo4j"), so the crossing
        // refuses it.
        TestStrings.assertInteriorNulRefusal("namespace name",
                () -> db.connect("neo4j\u0000x"));
        TestStrings.assertInteriorNulRefusal("namespace name",
                () -> conn.setNamespace("neo4j\u0000x"));
    }

    @Test
    void loneSurrogateStoreUrisRefuseLoudly() {
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("store uri", () -> Database.open(bad));
        }
    }

    @Test
    void loneSurrogateNamespaceNamesRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("namespace name", () -> db.connect(bad));
            TestStrings.assertLoneSurrogateRefusal("namespace name",
                    () -> conn.setNamespace(bad));
        }
        assertEquals(1, ((Number) conn.query("RETURN 1 AS n").rows().get(0).get(0)).intValue(),
                "the connection stays usable after the refusals");
    }

    @Test
    void loneSurrogateCloneDestinationsRefuseLoudly() {
        for (String bad : TestStrings.LONE_SURROGATES) {
            TestStrings.assertLoneSurrogateRefusal("clone destination",
                    () -> Database.cloneFromBytes(null, bad));
        }
    }

    @Test
    void nullCrossingsRefuseLoudly() {
        Database db = Database.open(":memory:");
        Database.Connection conn = db.connect();
        TestStrings.assertNullRefusal("store uri", () -> Database.open(null));
        TestStrings.assertNullRefusal("store uri", () -> Database.openReadOnly(null));
        TestStrings.assertNullRefusal("namespace name", () -> db.connect(null));
        TestStrings.assertNullRefusal("namespace name", () -> conn.setNamespace(null));
    }
}
