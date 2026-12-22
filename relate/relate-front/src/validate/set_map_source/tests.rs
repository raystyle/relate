use crate::validate::parse_and_validate_tree;

/// The class and sentence head every rejection carries (live 2026.10's
/// 22NB1 text).
const MISMATCH: &str =
    "InvalidArgumentType: Type mismatch: expected to be MAP, NODE or RELATIONSHIP but was";

fn assert_rejected_as(query: &str, kind: &str) {
    let error = parse_and_validate_tree(query).unwrap_err();
    assert!(
        error.contains(&format!("{MISMATCH} '{kind}'")),
        "{query}: {error}"
    );
}

/// A statically non-map literal-typed source rejects whatever the rows —
/// a present target, a zero-row MATCH, a null target the item's payload
/// skip would drop, an ON CREATE/ON MATCH item, a FOREACH body — with the
/// source's own kind.
#[test]
fn a_literal_non_map_source_is_rejected_regardless_of_rows() {
    for (query, kind) in [
        ("CREATE (n:X) SET n = 1/0", "INTEGER"),
        ("MATCH (n:NoSuch) SET n = 1", "INTEGER"),
        ("OPTIONAL MATCH (n:Nobody) SET n = 1/0 RETURN n", "INTEGER"),
        ("MATCH (n) SET n += 'x'", "STRING"),
        ("MATCH (n) SET n = [1, 2]", "LIST"),
        ("MATCH (n) SET n = (1.5)", "FLOAT"),
        ("MATCH (n) SET n = 1 < 2", "BOOLEAN"),
        ("MATCH ()-[r]->() SET r = 1", "INTEGER"),
        ("MATCH (n) SET n.x = 1, n = 1", "INTEGER"),
        ("MERGE (n:X) ON CREATE SET n = 1", "INTEGER"),
        ("MERGE (n:X) ON MATCH SET n += true", "BOOLEAN"),
        ("MATCH (n) FOREACH (i IN [1] | SET n = 1 + 1)", "INTEGER"),
        ("MATCH (n) CALL (n) { SET n = 'x' } RETURN 1", "STRING"),
    ] {
        assert_rejected_as(query, kind);
    }
}

/// A property read off a variable the body's patterns classify as a node
/// or relationship is a stored value, never a map — live's `'ANY'`
/// rejection, null target, `WITH` pass-through and nested bodies
/// included (an entity the body binds itself).
#[test]
fn an_entity_property_source_is_rejected() {
    for query in [
        "MATCH (h:Holder) MATCH (n:Person) SET n = h.lbl",
        "MATCH (h:Holder) MATCH (n:Person) SET n += h.lbl",
        "MATCH (h:Holder) MATCH (n:Person) SET n = h['lbl']",
        "MATCH (h:Holder) OPTIONAL MATCH (n:Nobody) SET n = h.lbl RETURN n",
        "MATCH (h:Holder) WITH h AS v MATCH (n:Person) SET n = (v).lbl",
        "MATCH (n:Person)-[r]->() SET n = r.since",
        "MATCH (h:Holder) MERGE (n:X) ON MATCH SET n = h.lbl",
        "MATCH (n) FOREACH (i IN [1] | MERGE (h:H) SET n = h.lbl)",
    ] {
        assert_rejected_as(query, "ANY");
    }
}

/// Every source that can be a map stays the runtime's: a map literal,
/// null, a parameter, a map-typed or unclassified variable, a map's own
/// property, `properties()` and other calls, a map projection, `CASE`,
/// and an entity name a `WITH` re-projects to a per-row value. Property
/// assignments and the `labels()` form are not map forms.
#[test]
fn a_possibly_map_source_still_validates() {
    for query in [
        "MATCH (n) SET n = {a: 1}",
        "MATCH (n) SET n += null",
        "MATCH (n) SET n = $map",
        "MATCH (n) SET n += $p.x",
        "MATCH (n) WITH n, {a: 1} AS m SET n = m",
        "UNWIND $rows AS row MATCH (n) SET n = row.props",
        "WITH {a: {b: 1}} AS row MATCH (n) SET n = row.a",
        "MATCH (n), (m) SET n = properties(m)",
        "MATCH (n), (m) SET n = m {.name}",
        "MATCH (n), (m) SET n = coalesce(m.x, {})",
        "MATCH (n) SET n = CASE WHEN n.a = 1 THEN {a: 1} ELSE null END",
        "MATCH (n) SET n = [{a: 1}][0]",
        "MATCH (n), (h) WITH n, properties(h) AS h SET n = h.inner",
        "MATCH (n), (h) SET n.p = h.lbl, n.q = 1",
        "MATCH (n) SET labels(n) = ['A']",
        "MATCH (n) FOREACH (m IN [{a: 1}] | SET n += m)",
        "MATCH (n)-[r*1..2]->() SET n = r[0]",
        "MATCH (n), (h) WITH n, h, 'lbl' AS k SET n = h[k]",
        "WITH {a: {b: 1}} AS m MATCH (n) SET n = m['a']",
        "MATCH (n), (h) SET n = properties(h)['k']",
    ] {
        parse_and_validate_tree(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}
