"""Parameter conversion (ADR-0219, ADR-0747): uuid, bytes, tuple, maps, explicit points."""

import uuid

import relate


def main():
    conn = relate.connect(":memory:")

    # uuid.UUID crosses as the UUID kind both ways: a parameter binds a
    # UUID (so it compares equal to a stored UUID property) and a result
    # comes back as uuid.UUID.
    doc_id = uuid.uuid4()
    conn.execute("CREATE (d:Doc {id: $id})", {"id": doc_id})
    row = conn.execute("MATCH (d:Doc) RETURN d.id AS id").fetchone()
    assert row["id"] == doc_id
    row = conn.execute("MATCH (d:Doc) WHERE d.id = $id RETURN d.id AS id", {"id": doc_id}).fetchone()
    assert row["id"] == doc_id

    # bytes/bytearray bind the engine's byte array and come back as bytes
    # (ADR-0915); the PEP 249 Binary constructor is bytes. A byte array
    # stores as a property too.
    row = conn.execute("RETURN $b AS b", {"b": relate.Binary(b"AB")}).fetchone()
    assert row["b"] == b"AB"
    conn.execute("CREATE (:Blob {b: $b})", {"b": b"AB"})
    row = conn.execute("MATCH (n:Blob) RETURN n.b AS b").fetchone()
    assert row["b"] == b"AB"

    # Tuples convert like lists.
    row = conn.execute("RETURN $t AS t", {"t": (1, "two")}).fetchone()
    assert row["t"] == [1, "two"]

    # Dicts are always maps — srid/coordinate keys are NOT reinterpreted.
    coords = {"srid": 4326, "longitude": -73.98, "latitude": 40.75}
    row = conn.execute("RETURN $c AS c", {"c": coords}).fetchone()
    assert row["c"] == coords

    # Points are explicit: relate.Point, or point($map) in Cypher.
    row = conn.execute("RETURN point($c) AS p", {"c": {"x": 1.0, "y": 2.0}}).fetchone()
    assert isinstance(row["p"], relate.Point)
    back = conn.execute("RETURN $p AS p", {"p": row["p"]}).fetchone()["p"]
    assert isinstance(back, relate.Point)

    # Parameter-shape errors are relate.ProgrammingError with actionable
    # wording (non-dict params, non-string keys).
    for bad in ([1, 2], {42: "x"}):
        try:
            conn.execute("RETURN 1", bad)
            raise AssertionError("expected ProgrammingError")
        except relate.ProgrammingError:
            pass

    conn.close()


if __name__ == "__main__":
    main()
