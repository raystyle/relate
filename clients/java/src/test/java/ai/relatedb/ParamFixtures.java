package ai.relatedb;

import java.util.Map;

import org.junit.jupiter.api.Assertions;

/**
 * The shared bind fixtures: the one-entry parameter maps and the
 * scalar answer helper the binding and crossing tests share.
 */
final class ParamFixtures {

    private ParamFixtures() {
    }

    /** One-entry parameter map: the key may be null (Map.of cannot). */
    static Map<String, Object> named(String key, Object value) {
        Map<String, Object> map = new java.util.HashMap<>();
        map.put(key, value);
        return map;
    }

    /** The one-entry map the scalar tests bind under "v". */
    static Map<String, Object> params(Object value) {
        return named("v", value);
    }

    /** The first cell of a one-row, one-column answer. */
    static Object scalar(String cypher, Object value) {
        Database db = Database.open(":memory:");
        Database.Result r = db.connect().query(cypher, params(value));
        Assertions.assertEquals(1, r.rows().size(), cypher);
        return r.rows().get(0).get(0);
    }
}
