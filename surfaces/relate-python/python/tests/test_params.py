"""Parameter conversion coverage (ADR-0219, ADR-0747): uuid, bytes/bytearray,
tuple, explicit-only points, and DB-API-worded parameter errors."""

import uuid

import pytest

import relate


def test_uuid_param_round_trips_as_uuid(db):
    # Both hex cases of the same identity bind the same UUID — the
    # crossing is by bits (`uuid.UUID.int`), so casing never survives it.
    u = uuid.UUID("12345678-1234-5678-9ABC-DEF012345678")
    back = db.execute("RETURN $u AS u", {"u": u}).fetchone()["u"]
    assert back == uuid.UUID("12345678-1234-5678-9abc-def012345678")


def test_uuid_param_usable_in_write(db):
    db.execute("CREATE (n:Doc {id: $id})", {"id": uuid.uuid4()})
    row = db.execute("MATCH (n:Doc) RETURN n.id AS id").fetchone()
    assert isinstance(row["id"], uuid.UUID)
    # And the stored UUID property equals a uuid.UUID parameter.
    row = db.execute(
        "MATCH (n:Doc) WHERE n.id = $id RETURN n.id AS id", {"id": row["id"]}
    ).fetchone()
    assert isinstance(row["id"], uuid.UUID)


def test_bytes_param_round_trips_as_bytes(db):
    back = db.execute("RETURN $b AS b", {"b": b"\x00\x01\xff"}).fetchone()["b"]
    assert back == b"\x00\x01\xff"
    assert type(back) is bytes


def test_bytearray_param_comes_back_as_bytes(db):
    back = db.execute("RETURN $b AS b", {"b": bytearray(b"AB")}).fetchone()["b"]
    assert back == b"AB"
    assert type(back) is bytes


def test_dbapi_binary_constructor_is_accepted(db):
    # PEP 249: Binary() constructs the value bound for binary columns.
    back = db.execute("RETURN $b AS b", {"b": relate.Binary(b"xy")}).fetchone()["b"]
    assert back == b"xy"


def test_bytes_property_stores_and_reads_back(db):
    # ADR-0915: a byte array is a storable property, the empty one included.
    db.execute("CREATE (:Blob {id: 1, b: $b}), (:Blob {id: 2, b: $e})",
               {"b": b"\x00\xff", "e": b""})
    rows = db.execute("MATCH (n:Blob) RETURN n.b AS b ORDER BY n.id").fetchall()
    assert [r["b"] for r in rows] == [b"\x00\xff", b""]


def test_list_holding_bytes_is_not_storable(db):
    with pytest.raises(Exception, match="Collections containing collections"):
        db.execute("CREATE (:Blob {bs: [$b]})", {"b": b"\x01"})


def test_tuple_param_becomes_list(db):
    back = db.execute("RETURN $t AS t", {"t": (1, "two", 3.5)}).fetchone()["t"]
    assert back == [1, "two", 3.5]


def test_nested_tuple_param(db):
    back = db.execute("RETURN $t AS t", {"t": ((1, 2), (3,))}).fetchone()["t"]
    assert back == [[1, 2], [3]]


def test_srid_dict_stays_a_map(db):
    # ADR-0219: dicts are always maps; no implicit point reinterpretation.
    param = {"srid": 4326, "x": 1.0, "y": 2.0}
    back = db.execute("RETURN $m AS m", {"m": param}).fetchone()["m"]
    assert isinstance(back, dict)
    assert back == param


def test_lonlat_srid_dict_stays_a_map(db):
    # Same ADR-0219 policy as test_srid_dict_stays_a_map, lon/lat keys.
    param = {"srid": 4326, "longitude": -73.98, "latitude": 40.75}
    back = db.execute("RETURN $m AS m", {"m": param}).fetchone()["m"]
    assert isinstance(back, dict)
    assert back == param


def test_explicit_point_param_still_roundtrips(db):
    p = relate.Point(4326, -73.98, 40.75)
    back = db.execute("RETURN $p AS p", {"p": p}).fetchone()["p"]
    assert isinstance(back, relate.Point)
    assert back.srid == 4326


def test_point_from_coordinate_map_via_cypher(db):
    # The supported way to make a point from a plain map is `point($map)`.
    p = db.execute(
        "RETURN point($coords) AS p", {"coords": {"x": 1.0, "y": 2.0}}
    ).fetchone()["p"]
    assert isinstance(p, relate.Point)
    assert p.x == 1.0 and p.y == 2.0


def test_non_dict_params_raise_programming_error(db):
    with pytest.raises(relate.ProgrammingError) as excinfo:
        db.execute("RETURN 1", [1, 2])
    assert "parameters must be a dict" in str(excinfo.value)
    assert "'list'" in str(excinfo.value)


def test_non_string_param_key_raises_programming_error(db):
    with pytest.raises(relate.ProgrammingError) as excinfo:
        db.execute("RETURN 1", {42: "x"})
    assert "keys must be strings" in str(excinfo.value)
    assert "'int'" in str(excinfo.value)


def test_non_string_nested_map_key_raises_programming_error(db):
    with pytest.raises(relate.ProgrammingError) as excinfo:
        db.execute("RETURN $m AS m", {"m": {1.5: "x"}})
    assert "keys must be strings" in str(excinfo.value)


def test_param_errors_do_not_break_the_connection(db):
    with pytest.raises(relate.ProgrammingError):
        db.execute("RETURN 1", [1, 2])
    assert db.execute("RETURN 1 AS n").fetchone()["n"] == 1


@pytest.mark.parametrize("bad", ["a\udcffb", "a\ud800b", "\udc00\ud800"])
def test_lone_surrogate_str_param_raises_unicode_encode_error(db, bad):
    with pytest.raises(UnicodeEncodeError):
        db.execute("RETURN $p AS p", {"p": bad})

    with pytest.raises(UnicodeEncodeError):
        db.execute("CREATE (f:File {name: $p}) RETURN f.name AS p", {"p": bad})

    with pytest.raises(UnicodeEncodeError):
        db.execute("RETURN $p AS p", {"p": {bad: 1}})

    with pytest.raises(UnicodeEncodeError):
        db.execute("RETURN 1 AS p", {bad: 1})

    with pytest.raises(UnicodeEncodeError):
        db.execute("RETURN $p AS p", {"p": [bad]})

    with pytest.raises(UnicodeEncodeError):
        db.classify("RETURN $p AS p", {"p": bad})

    assert db.execute("MATCH (f:File) RETURN count(f) AS n").fetchone()["n"] == 0
    assert db.execute("RETURN 1 AS n").fetchone()["n"] == 1
