//! ADR-0890's `create=` keyword on the Python open: the three modes, the
//! typed refusals (`StoreNotFound`, `StoreAlreadyExists`), the
//! `ProgrammingError` for an unknown value, `:memory:` never preexisting,
//! and `reset()` reopening the store the first open created.

use super::*;

/// The one "the open must fail, hand me the error" extraction — `Database`
/// is a `#[pyclass]` with no `Debug`, so `unwrap_err()` does not compile;
/// this is the spelling the create-mode tests share.
#[track_caller]
fn expect_open_err(path: &str, create: &str) -> PyErr {
    match try_new_database_create(path, create) {
        Ok(_) => panic!("expected the open to fail"),
        Err(err) => err,
    }
}

/// ADR-0890's `create=` keyword: `must_exist` never creates (a missing
/// store is the typed `StoreNotFound` refusal), `must_not_exist` creates
/// only (an existing store is `StoreAlreadyExists`), and `:memory:` is
/// never preexisting.
#[test]
fn create_mode_must_exist_refuses_a_missing_store() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["missing.rl", "missing_dir"] {
        let path = dir.path().join(name);
        let err = expect_open_err(path.to_str().unwrap(), "must_exist");
        with_py(|py| {
            assert_eq!(err_attr(&err, py, "kind"), "StoreNotFound");
        });
        assert!(err.to_string().contains("store not found"), "{err}");
        assert!(!path.exists(), "the refusal created nothing");
    }
    // `:memory:` is never preexisting.
    let err = expect_open_err(":memory:", "must_exist");
    with_py(|py| {
        assert_eq!(err_attr(&err, py, "kind"), "StoreNotFound");
    });
}

/// The create-only open: the first wins, the second sees the typed
/// already-exists refusal.
#[test]
fn create_mode_must_not_exist_creates_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("once.rl");
    {
        let mut db = try_new_database_create(path.to_str().unwrap(), "must_not_exist").unwrap();
        raw_query(&mut db, "CREATE (:Once)");
    }
    let err = expect_open_err(path.to_str().unwrap(), "must_not_exist");
    with_py(|py| {
        assert_eq!(err_attr(&err, py, "kind"), "StoreAlreadyExists");
        assert!(
            err.to_string().contains("destination already exists"),
            "{err}"
        );
    });
}

/// An unknown keyword value is a `ProgrammingError` naming the three
/// accepted spellings; the default keeps today's behavior.
#[test]
fn create_mode_rejects_an_unknown_value() {
    let dir = tempfile::tempdir().unwrap();
    let err = expect_open_err(dir.path().join("x.rl").to_str().unwrap(), "always");
    with_py(|py| {
        assert_eq!(err_attr(&err, py, "kind"), "ProgrammingError");
        assert!(
            err.to_string()
                .contains("must be one of 'if_missing', 'must_exist', 'must_not_exist'"),
            "{err}"
        );
    });
    // `None` and `if_missing` keep the default behavior.
    try_new_database_create(":memory:", "if_missing").unwrap();
    try_new_database_create(":memory:", "if_missing").unwrap();
}

/// ADR-0890: the create intent is construction-only — `reset()` reopens
/// the store the first open created instead of re-running the create
/// policy (a `must_not_exist` reopen would refuse its own store).
#[test]
fn create_mode_reset_reopens_the_created_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reset_once.rl");
    let path_str = path.to_str().unwrap().to_string();
    {
        let mut db = try_new_database_create(&path_str, "must_not_exist").unwrap();
        raw_query(&mut db, "CREATE (:Once)");
        with_py(|py| {
            db.reset(py).unwrap();
            assert_eq!(db.node_count(py).unwrap(), 1);
        });
    }

    // The `must_exist` handle reopens its store the same way.
    let mut db = try_new_database_create(&path_str, "must_exist").unwrap();
    with_py(|py| {
        db.reset(py).unwrap();
        assert_eq!(db.node_count(py).unwrap(), 1);
    });
}
