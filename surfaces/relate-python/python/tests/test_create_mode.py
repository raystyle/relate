"""The open's create-mode choice (ADR-0890): ``connect(...,
create=...)`` guards whether an open may create the store —
``"must_exist"`` never creates (kind ``StoreNotFound``, never an empty
store minted by the read), ``"must_not_exist"`` creates only (kind
``StoreAlreadyExists``, exactly one winner among concurrent first
opens), and the default ``"if_missing"`` keeps the adopt-or-create
behavior. An unknown value is a ``ProgrammingError``.
"""

import pytest

import relate


def test_must_exist_refuses_a_missing_store_without_creating(tmp_path):
    missing = tmp_path / "missing.rl"
    with pytest.raises(relate.OperationalError) as exc_info:
        relate.connect(str(missing), create="must_exist")
    assert exc_info.value.kind == "StoreNotFound"
    assert "store not found" in str(exc_info.value)
    assert not missing.exists()


def test_must_exist_refuses_a_zero_length_rl_as_an_invalid_store_file(tmp_path):
    torn = tmp_path / "torn.rl"
    torn.write_bytes(b"")
    with pytest.raises(relate.OperationalError) as exc_info:
        relate.connect(str(torn), create="must_exist")
    # The owner's ruling: a zero-length file is "between not found and
    # invalid store file" — refused in the invalid-store-file family,
    # never initialized.
    assert exc_info.value.kind == "StorageError"
    assert "not a Relate .rl bundle" in str(exc_info.value)
    assert torn.stat().st_size == 0


def test_must_not_exist_creates_only(tmp_path):
    once = tmp_path / "once.rl"
    conn = relate.connect(str(once), create="must_not_exist")
    conn.execute("CREATE (:Once)")
    conn.close()
    with pytest.raises(relate.OperationalError) as exc_info:
        relate.connect(str(once), create="must_not_exist")
    assert exc_info.value.kind == "StoreAlreadyExists"
    assert "destination already exists" in str(exc_info.value)


def test_must_exist_opens_an_existing_store(tmp_path):
    store = tmp_path / "store.rl"
    conn = relate.connect(str(store), create="must_not_exist")
    conn.execute("CREATE (:Kept)")
    conn.close()
    conn = relate.connect(str(store), create="must_exist")
    cur = conn.execute("MATCH (n:Kept) RETURN count(n) AS n")
    assert cur.fetchone()["n"] == 1
    conn.close()


def test_memory_is_never_preexisting():
    with pytest.raises(relate.OperationalError) as exc_info:
        relate.connect(":memory:", create="must_exist")
    assert exc_info.value.kind == "StoreNotFound"
    # The create-only spelling succeeds on the in-memory store.
    relate.connect(":memory:", create="must_not_exist").close()


def test_an_unknown_value_is_a_programming_error():
    with pytest.raises(relate.ProgrammingError) as exc_info:
        relate.connect(":memory:", create="always")
    assert "must be one of 'if_missing', 'must_exist', 'must_not_exist'" in str(
        exc_info.value
    )


def test_if_missing_keeps_the_adopt_or_create_behavior(tmp_path):
    fresh = tmp_path / "fresh.rl"
    conn = relate.connect(str(fresh), create="if_missing")
    conn.execute("CREATE (:Default)")
    conn.close()
    conn = relate.connect(str(fresh), create="if_missing")
    cur = conn.execute("MATCH (n:Default) RETURN count(n) AS n")
    assert cur.fetchone()["n"] == 1
    conn.close()
