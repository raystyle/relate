"""Open and clone from `.rl` bundle bytes (ADR-0835): both grammars of the
native ``Database`` class through the installed wheel."""

import pytest

import relate
from relate import Database, RelateNativeError


@pytest.fixture
def bundle_bytes(tmp_path):
    """A checkpointed `.rl` bundle's bytes — the form a download delivers."""
    bundle = tmp_path / "seed.rl"
    db = Database(str(bundle))
    db.execute("CREATE (:Person {name: 'Ada'})")
    db.execute("CREATE (:Person {name: 'Bob'})")
    db.close()
    return bundle.read_bytes()


def test_open_bytes_queries_the_view(bundle_bytes):
    db = Database.open_bytes(bundle_bytes)
    assert db.node_count() == 2
    names = db.execute("MATCH (p:Person) RETURN p.name AS name ORDER BY name").data
    assert [row["name"] for row in names] == ["Ada", "Bob"]
    db.close()


def test_open_bytes_refuses_writes(bundle_bytes):
    db = Database.open_bytes(bundle_bytes)
    with pytest.raises(RelateNativeError) as exc:
        db.execute("CREATE (:Nope)")
    assert exc.value.kind == "WriteOnReadOnlyAccessDatabase"
    db.close()


def test_open_bytes_accepts_bytearray(bundle_bytes):
    db = Database.open_bytes(bytearray(bundle_bytes))
    assert db.node_count() == 2
    db.close()


def test_open_bytes_rejects_other_input_types(bundle_bytes):
    with pytest.raises(TypeError):
        Database.open_bytes("not bytes")
    with pytest.raises(TypeError):
        Database.open_bytes(list(bundle_bytes))


def test_open_bytes_refuses_malformed_bytes():
    with pytest.raises(RelateNativeError) as exc:
        Database.open_bytes(b"not a bundle")
    assert exc.value.kind == "StorageError"
    assert "not a Relate .rl bundle" in str(exc.value)
    with pytest.raises(RelateNativeError) as exc:
        Database.open_bytes(b"")
    assert "read-only open requires an existing database" in str(exc.value)


def test_open_bytes_reset_refuses(bundle_bytes):
    db = Database.open_bytes(bundle_bytes)
    with pytest.raises(RelateNativeError) as exc:
        db.reset()
    assert exc.value.kind == "NotSupported"
    assert "reset" in str(exc.value)
    # The view stays usable after the refusal.
    assert db.node_count() == 2
    db.close()


def test_clone_from_bytes_creates_a_writable_store(bundle_bytes, tmp_path):
    dest = str(tmp_path / "restored")
    assert Database.clone_from_bytes(bundle_bytes, dest) is None
    conn = relate.connect(dest)
    assert conn.execute("MATCH (p:Person) RETURN count(p) AS n").single()["n"] == 2
    conn.execute("CREATE (:Person {name: 'Grace'})")
    conn.close()
    conn = relate.connect(dest)
    assert conn.execute("MATCH (p:Person) RETURN count(p) AS n").single()["n"] == 3
    conn.close()


def test_clone_from_bytes_into_a_bundle_destination(bundle_bytes, tmp_path):
    dest = tmp_path / "restored.rl"
    Database.clone_from_bytes(bundle_bytes, str(dest))
    assert dest.is_file()
    conn = relate.connect(str(dest))
    assert conn.execute("MATCH (p:Person) RETURN count(p) AS n").single()["n"] == 2
    conn.close()


def test_clone_from_bytes_transcodes_with_to_snapshot_format(bundle_bytes, tmp_path):
    dest = tmp_path / "json-store"
    Database.clone_from_bytes(bundle_bytes, str(dest), to_snapshot_format="json")
    assert (dest / "graph.json").is_file()


def test_clone_from_bytes_refuses_an_existing_destination(bundle_bytes, tmp_path):
    taken = tmp_path / "taken"
    taken.write_text("occupied")
    with pytest.raises(RelateNativeError) as exc:
        Database.clone_from_bytes(bundle_bytes, str(taken))
    # ADR-0890 decision 3: the exclusive-create refusal keeps its message
    # text and gains the typed kind the bare create-only open reports.
    assert exc.value.kind == "StoreAlreadyExists"
    assert "destination already exists" in str(exc.value)
    assert taken.read_text() == "occupied", "refused, not adopted"


def test_clone_from_bytes_refuses_memory(bundle_bytes):
    with pytest.raises(RelateNativeError) as exc:
        Database.clone_from_bytes(bundle_bytes, ":memory:")
    assert "clone destination must be" in str(exc.value)


def test_clone_from_bytes_rejects_an_unknown_codec(bundle_bytes, tmp_path):
    dest = tmp_path / "dest"
    with pytest.raises(RelateNativeError) as exc:
        Database.clone_from_bytes(bundle_bytes, str(dest), to_snapshot_format="nope")
    assert "unknown snapshot codec 'nope'" in str(exc.value)
    assert not dest.exists(), "a refused codec never creates the destination"


def test_clone_from_bytes_rejects_other_input_types(tmp_path):
    with pytest.raises(TypeError):
        Database.clone_from_bytes("not bytes", str(tmp_path / "x"))
