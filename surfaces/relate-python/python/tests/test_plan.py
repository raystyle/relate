"""The structured plan document (LABS-418, ADR-0381).

The native ``QueryResult.plan`` and the DB-API ``ResultSummary.plan`` carry
the ``relate.plan/v1`` document for a statement that planned a tree
(``EXPLAIN``/``PROFILE``) and ``None`` for a plain run. Each node's
``warnings`` carry the engine's remedy-bearing notifications (ADR-0363),
joined by operator id — the diagnosis *and* the action.
"""

import relate

SCHEMA = "relate.plan/v1"
CARTESIAN_CODE = "Neo.ClientNotification.Statement.CartesianProduct"


def _walk(node):
    """Every node of the document's tree, pre-order."""
    yield node
    for child in node["children"]:
        yield from _walk(child)


def test_plain_run_carries_no_plan(db, native_db):
    """A statement with no plan document reports ``None`` on both paths."""
    assert db.execute("RETURN 1 AS n").consume().plan is None
    assert native_db.execute("RETURN 1 AS n").plan is None


def test_explain_carries_the_document(native_db):
    doc = native_db.execute("EXPLAIN MATCH (p:Person) RETURN p.name AS name").plan
    assert doc["schema"] == SCHEMA
    assert doc["profiled"] is False
    assert doc["statement"] == "MATCH (p:Person) RETURN p.name AS name"
    root = doc["root"]
    assert root["operator"] == "ProduceResults"
    assert root["actual"] is None, "EXPLAIN carries no runtime metrics"
    # The tree is nested: the label scan rides beneath the projection.
    assert "NodeByLabelScan" in [n["operator"] for n in _walk(root)]


def test_profile_carries_metrics_and_the_walk_start(native_db):
    native_db.execute("CREATE (:Person {name: 'Alice'})")
    native_db.execute("CREATE (:Person {name: 'Bob'})")

    doc = native_db.execute("PROFILE MATCH (p:Person) RETURN p.name AS name").plan
    assert doc["profiled"] is True
    scan = next(n for n in _walk(doc["root"]) if n["operator"] == "NodeByLabelScan")
    actual = scan["actual"]
    assert actual["rows"] == 2
    assert actual["node_reads"] == 2, "one store read per candidate examined"
    assert actual["start"]["reason"] == "index-0"
    assert actual["start"]["backward"] is False


def test_profile_leaves_the_rows_of_an_uncounted_operator_none(native_db):
    """An existence probe stops at the first match, so the rows its ``MATCH``
    matched are unknown: ``actual["rows"]`` is ``None``, never the folded row
    (ADR-0866)."""
    native_db.execute("CREATE (:Q)-[:R]->(:Q)")
    doc = native_db.execute(
        "PROFILE MATCH (a:Q)-[:R]->(b:Q) RETURN count(DISTINCT b) > 0 AS any"
    ).plan
    assert any(
        n["actual"] is not None and n["actual"]["rows"] is None
        for n in _walk(doc["root"])
    )


def _vector_store(db, label="Doc", quantization=None):
    """A small FLOAT32 vector index the caller quantizes as it needs: absent
    (the DDL's BINARY default) cites the companion, ``NONE`` the exact value
    sweep."""
    dim = 4
    options = [
        f"`vector.dimensions`: {dim}",
        "`vector.similarity_function`: 'cosine'",
    ]
    if quantization is not None:
        options.append(f"`vector.quantization.type`: '{quantization}'")
    db.execute(
        f"CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) WITH [n.grp] "
        "OPTIONS {indexConfig: {" + ", ".join(options) + "}}"
    )
    db.execute(
        f"UNWIND range(0, 19) AS i CREATE (:{label} {{id: i, grp: i % 2, "
        "emb: vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25], "
        f"{dim}, FLOAT32)}})"
    )


def _vector_search(label="Doc"):
    return (
        f"PROFILE MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} "
        "FOR [1.0, 0.5, 0.0, 0.25] LIMIT 5) SCORE AS s RETURN n.id AS id, s"
    )


def _vector_scan(doc):
    """The ``vector_scan`` group of the one operator that ran a scan."""
    groups = [
        n["actual"]["vector_scan"]
        for n in _walk(doc["root"])
        if n["actual"] and "vector_scan" in n["actual"]
    ]
    assert len(groups) == 1, "exactly one operator reports the scan"
    return groups[0]


def test_profile_names_the_path_that_served_a_vector_search(native_db, monkeypatch):
    """The plan document carries the PROFILE vector-scan counts: a
    BINARY-quantized index (the DDL default) is served by the RaBitQ
    companion by default (ADR-0424), a NONE-quantized one by the exact value
    sweep, and a view with an uncommitted write declines to that sweep — the
    one way a client observes which path ran."""
    # The default must be the process's: an ambient switch would change it.
    monkeypatch.delenv("RELATE_VECTOR_COMPANION", raising=False)
    _vector_store(native_db)

    doc = native_db.execute(_vector_search()).plan
    assert _vector_scan(doc) == {"value_scan": 0, "companion": 1, "filter_first": 0}

    native_db.begin_transaction()
    native_db.execute("CREATE (:Scratch)")
    pending = native_db.execute(_vector_search()).plan
    native_db.rollback_transaction()
    assert _vector_scan(pending) == {"value_scan": 1, "companion": 0, "filter_first": 0}

    # A non-BINARY index keeps the exact value-sweep path.
    _vector_store(native_db, label="Doc2", quantization="NONE")
    none = native_db.execute(_vector_search(label="Doc2")).plan
    assert _vector_scan(none) == {"value_scan": 1, "companion": 0, "filter_first": 0}


def test_an_operator_that_ran_no_vector_scan_carries_no_group(native_db):
    """The counters are presence-only, like ``memo``: a plain scan's
    operators carry no ``vector_scan`` key."""
    native_db.execute("CREATE (:Person {name: 'Alice'})")
    doc = native_db.execute("PROFILE MATCH (p:Person) RETURN p.name AS name").plan
    for node in _walk(doc["root"]):
        assert "vector_scan" not in (node["actual"] or {})


def test_a_node_warning_carries_its_remedy(native_db):
    native_db.execute("CREATE (:Person)")
    native_db.execute("CREATE (:City)")

    doc = native_db.execute("EXPLAIN MATCH (a:Person), (b:City) RETURN a, b").plan
    warnings = [w for n in _walk(doc["root"]) for w in n["warnings"]]
    assert warnings, "the cartesian MATCH warns on its operator"
    entry = warnings[0]
    assert entry["code"] == CARTESIAN_CODE
    assert entry["severity"] == "INFORMATION"
    assert "join anchor" in entry["remedy"], "the warning carries the action"


def test_the_summary_matches_the_native_result(db, native_db):
    db.execute("CREATE (:Person)")
    native_db.execute("CREATE (:Person)")
    native_doc = native_db.execute("EXPLAIN MATCH (p:Person) RETURN p").plan
    summary_doc = db.execute("EXPLAIN MATCH (p:Person) RETURN p").consume().plan
    assert summary_doc == native_doc, "both paths project the same document"
