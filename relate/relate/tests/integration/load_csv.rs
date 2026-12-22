use std::collections::BTreeMap;
use std::fs;

use relate::{Database, Error, OpenOptions, Value};

use crate::common;
use common::fixtures::local_file_url;
use common::load_csv::{
    assert_denied, assert_local_files_not_enabled, assert_remote_not_enabled, assert_unavailable,
    csv, open_without_root, options, LOCAL_FILES_NOT_ENABLED,
};
use common::values::{string, strings};

#[test]
fn default_denies_existing_local_files_and_fixture_is_canned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private.csv");
    fs::write(&path, "secret\n").unwrap();
    let db = open_without_root(OpenOptions::default());
    assert_local_files_not_enabled(&db, path.to_str().unwrap());
    assert_local_files_not_enabled(&db, &local_file_url(&path));
    assert_local_files_not_enabled(&db, "file:///etc/passwd");
    assert_remote_not_enabled(&db, "https://other.example/data.csv");
    let rows = csv(&db, "https://data.neo4j.com/bands/artists.csv").unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0][0],
        Value::List(
            vec![
                Value::String("1".into()),
                Value::String("ABBA".into()),
                Value::String("1992".into())
            ]
            .into()
        )
    );
}

#[test]
fn opt_in_is_independent_of_database_uri_and_scopes_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("csv");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("names.csv"), "name,year\nAda,2026\nLin,2025\n").unwrap();
    let outside = dir.path().join("outside.csv");
    fs::write(&outside, "private\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("names.csv"), root.join("inside.csv")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape.csv")).unwrap();
    }

    for uri in [
        ":memory:".to_owned(),
        dir.path().join("bundle.rl").to_string_lossy().into_owned(),
        dir.path().join("database").to_string_lossy().into_owned(),
    ] {
        let db = Database::open_with(&uri, options(&root, None)).unwrap();
        assert_eq!(csv(&db, "names.csv").unwrap().len(), 3);
        let url = local_file_url(&root.join("names.csv"));
        assert_eq!(csv(&db, &url).unwrap().len(), 3);
        #[cfg(unix)]
        assert_eq!(csv(&db, "inside.csv").unwrap().len(), 3);
        for source in [
            "../outside.csv",
            "names.csv/../names.csv",
            outside.to_str().unwrap(),
            "file://localhost/tmp/outside.csv",
            "file:../outside.csv",
            "file:////dev/zero",
            "file:///etc/passwd",
            "/dev/zero",
            "csv",
            "missing.csv",
        ] {
            assert_unavailable(&db, source);
        }
        // A local root does not enable remote sources: an http URL is told
        // apart from a missing file.
        assert_remote_not_enabled(&db, "http://example.org/test.csv");
        assert_unavailable(&db, &local_file_url(&outside));
        assert_unavailable(&db, &format!("{}/../outside.csv", local_file_url(&root)));
        assert_unavailable(&db, &format!("{}/../csv/names.csv", local_file_url(&root)));
        assert_unavailable(
            &db,
            &format!("file://host/{}", url.strip_prefix("file:///").unwrap()),
        );
        assert_unavailable(
            &db,
            &format!("file:////{}", url.strip_prefix("file:///").unwrap()),
        );
        assert_unavailable(&db, &url.replace("names.csv", "names%2ecsv"));
        #[cfg(windows)]
        for source in [
            format!("file:///{}", root.join("names.csv").display()),
            format!("file://{}", root.join("names.csv").display()),
            url.replace("names.csv", "names.csv:stream"),
            r"file:///\\server\share\names.csv".into(),
            r"file:///\\?\C:\names.csv".into(),
            r"file:///\\.\C:\names.csv".into(),
            r"file://C:\names.csv".into(),
            "file:///C:names.csv".into(),
            "C:names.csv".into(),
            r"\names.csv".into(),
        ] {
            assert_unavailable(&db, &source);
        }
        #[cfg(unix)]
        assert_unavailable(&db, "escape.csv");
    }
}

#[test]
fn rejects_bad_config() {
    let dir = tempfile::tempdir().unwrap();
    // An out-of-range typed cap fails the open naming the field — the one
    // enforcer's authored line, the sibling knobs' shape at this seam.
    for limit in [
        Some(0),
        Some(relate::LOAD_CSV_MAX_BYTES_CEILING + 1),
        Some(u64::MAX),
    ] {
        let error = Database::open_with(":memory:", options(dir.path(), limit))
            .err()
            .unwrap();
        assert_eq!(
            error,
            Error::semantic(
                "invalid load_csv_max_bytes: must be between 1 and 67108864 bytes (64 MiB)"
            )
        );
    }
    // A bad root keeps the generic invalid-configuration error (ADR-0081):
    // missing, and not a directory.
    let missing = dir.path().join("absent");
    assert_eq!(
        Database::open_with(":memory:", options(&missing, None))
            .err()
            .unwrap(),
        Error::semantic("LOAD CSV invalid configuration")
    );
    let file_root = dir.path().join("not-a-dir");
    fs::write(&file_root, "x").unwrap();
    assert_eq!(
        Database::open_with(":memory:", options(&file_root, None))
            .err()
            .unwrap(),
        Error::semantic("LOAD CSV invalid configuration")
    );
}

#[test]
fn bounds_actual_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), Some(5))).unwrap();
    fs::write(dir.path().join("exact.csv"), b"a,b\nc").unwrap();
    fs::write(dir.path().join("large.csv"), b"a,b\nc\n").unwrap();
    assert_eq!(csv(&db, "exact.csv").unwrap().len(), 2);
    assert_denied(
        &db,
        "large.csv",
        "LOAD CSV file exceeds byte limit: the per-file cap is 5 bytes; split the \
         file, raise it with --load-csv-max-bytes or RELATE_LOAD_CSV_MAX_BYTES \
         (up to 64 MiB), or build a new store with relate import",
    );
    // A limit without a root does not grant access.
    let no_root = open_without_root(options(dir.path(), Some(5)));
    assert_local_files_not_enabled(&no_root, "exact.csv");

    fs::write(
        dir.path().join("default-too-large.csv"),
        vec![b'x'; relate::DEFAULT_LOAD_CSV_MAX_BYTES as usize + 1],
    )
    .unwrap();
    let default_cap = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    assert_denied(
        &default_cap,
        "default-too-large.csv",
        "LOAD CSV file exceeds byte limit: the per-file cap is 8 MiB (8388608 bytes); \
         split the file, raise it with --load-csv-max-bytes or RELATE_LOAD_CSV_MAX_BYTES \
         (up to 64 MiB), or build a new store with relate import",
    );
}

#[test]
fn invalid_csv_options_do_not_create_persistent_storage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("csv");
    fs::create_dir(&root).unwrap();
    // The typed cap's out-of-range refusal names the field; a bad root
    // keeps the generic invalid-configuration error (ADR-0081).
    for (name, configured_root, limit, expected) in [
        (
            "bad-limit",
            root.clone(),
            Some(0),
            "invalid load_csv_max_bytes: must be between 1 and 67108864 bytes (64 MiB)",
        ),
        (
            "bad-root.rl",
            root.join("missing"),
            None,
            "LOAD CSV invalid configuration",
        ),
        (
            "bad-ceiling",
            root.clone(),
            Some(u64::MAX),
            "invalid load_csv_max_bytes: must be between 1 and 67108864 bytes (64 MiB)",
        ),
    ] {
        let uri = dir.path().join(name);
        let error = Database::open_with(uri.to_str().unwrap(), options(&configured_root, limit))
            .err()
            .unwrap();
        assert_eq!(error, Error::semantic(expected), "{name}");
        assert!(!uri.exists(), "invalid CSV options created {name}");
        assert!(!uri.with_extension("wal").exists());
    }
}

#[cfg(unix)]
#[test]
fn special_files_are_rejected_without_reading() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), Some(5))).unwrap();
    assert_unavailable(&db, "file:///dev/zero");
    let fifo = dir.path().join("pipe.csv");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    assert_unavailable(&db, "pipe.csv");
}

#[test]
fn repeated_input_rows_and_nested_paths_use_same_capability() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("rows.csv"), "a\nb\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let result = conn
        .query("UNWIND [1,2,3] AS n LOAD CSV FROM 'rows.csv' AS row RETURN n, row")
        .unwrap();
    assert_eq!(result.rows.len(), 6);
    assert_eq!(
        result
            .rows
            .iter()
            .filter(|r| r[1] == Value::List(vec![Value::String("a".into())].into()))
            .count(),
        3
    );

    let nested = "CALL { LOAD CSV FROM 'rows.csv' AS row RETURN row } RETURN row";
    assert_eq!(conn.query(nested).unwrap().rows.len(), 2);
    let next = "LOAD CSV FROM 'rows.csv' AS row RETURN row NEXT LOAD CSV FROM 'rows.csv' AS second RETURN second";
    assert_eq!(conn.query(next).unwrap().rows.len(), 4);
    let write = "LOAD CSV FROM 'rows.csv' AS row CREATE (:Imported {name: row[0]})";
    conn.query(write).unwrap();
    assert_eq!(
        conn.query("MATCH (n:Imported) RETURN count(n)")
            .unwrap()
            .rows[0][0],
        Value::Int(2)
    );
    conn.begin().unwrap();
    assert_eq!(conn.query(nested).unwrap().rows.len(), 2);
    conn.rollback().unwrap();
    let denied = open_without_root(OpenOptions::default());
    for query in [nested, write, next] {
        let error = denied.connect().unwrap().query(query).unwrap_err();
        assert_eq!(
            error,
            Error::execution(LOCAL_FILES_NOT_ENABLED),
            "{query}: {error}"
        );
    }
    for query in [
        "RETURN COUNT { LOAD CSV FROM 'rows.csv' AS row RETURN row } AS n",
        "RETURN COLLECT { LOAD CSV FROM 'rows.csv' AS row RETURN row } AS rows",
        "RETURN EXISTS { LOAD CSV FROM 'rows.csv' AS row RETURN row } AS yes",
    ] {
        let error = db.connect().unwrap().query(query).unwrap_err();
        assert!(matches!(error, Error::Syntax(_)), "{query}: {error}");
    }
}

/// ADR-0669: a terminal `LOAD CSV` projects rows by the canonical
/// trailing-clause table, so the `IN TRANSACTIONS` batch pass must not
/// take it — the per-row path emits the CSV rows per input row (2 × 2),
/// never one pass-through outer row each.
#[test]
fn in_transactions_terminal_load_csv_keeps_per_row_row_count() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("rows.csv"), "a\nb\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let result = conn
        .query(
            "UNWIND [1, 2] AS n \
             CALL (n) { LOAD CSV FROM 'rows.csv' AS row } \
             IN TRANSACTIONS OF 2 ROWS \
             RETURN n",
        )
        .unwrap();
    assert_eq!(
        result.rows.len(),
        4,
        "two input rows x two CSV lines: the per-row path emits the body's \
         projected rows, never one pass-through outer row each"
    );
}

/// An empty unquoted field reads as null and a quoted empty field (`""`)
/// as the empty string — in list rows, in header-keyed map rows, and so
/// under `IS NULL`; an empty header cell still names the `''` key.
#[test]
fn an_empty_unquoted_field_is_null_and_a_quoted_one_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("nums.csv"), "1,2,3\n4,5,6\n7,,9\n").unwrap();
    fs::write(
        dir.path().join("headed.csv"),
        "id,x,\n1,,a\n2,\"\",\n3,v,\"\"\n",
    )
    .unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let s = |v: &str| Value::String(v.into());
    let list = |cells: Vec<Value>| vec![Value::List(cells.into())];

    assert_eq!(
        csv(&db, "nums.csv").unwrap(),
        vec![
            list(vec![s("1"), s("2"), s("3")]),
            list(vec![s("4"), s("5"), s("6")]),
            list(vec![s("7"), Value::Null, s("9")]),
        ]
    );

    let mut conn = db.connect().unwrap();
    let rows = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'headed.csv' AS r \
             RETURN r.id, r.x, r.x IS NULL, r[''], keys(r)",
        )
        .unwrap()
        .rows;
    let keys = Value::List(vec![s(""), s("id"), s("x")].into());
    assert_eq!(
        rows,
        vec![
            vec![s("1"), Value::Null, Value::Bool(true), s("a"), keys.clone()],
            vec![s("2"), s(""), Value::Bool(false), Value::Null, keys.clone()],
            vec![s("3"), s("v"), Value::Bool(false), s(""), keys],
        ]
    );
}

/// A record ends at `\r\n`, `\n` or a lone `\r` outside quotes — one break
/// each — so a classic-Mac file loads one row per record, `WITH HEADERS`
/// and `linenumber()` agree, and a `\r` inside quotes stays field data.
#[test]
fn a_lone_cr_ends_a_record_and_crlf_is_one_break() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("cr_only.csv"), "id,name\r1,a\r2,b").unwrap();
    fs::write(dir.path().join("mixed.csv"), "id,name\r\n1,a\n2,b\r3,c\r\n").unwrap();
    fs::write(dir.path().join("quoted.csv"), "id,name\r1,\"x\ry\"\r2,b").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();

    assert_eq!(
        csv(&db, "cr_only.csv").unwrap(),
        vec![
            vec![strings(&["id", "name"])],
            vec![strings(&["1", "a"])],
            vec![strings(&["2", "b"])]
        ]
    );
    assert_eq!(
        csv(&db, "mixed.csv").unwrap(),
        vec![
            vec![strings(&["id", "name"])],
            vec![strings(&["1", "a"])],
            vec![strings(&["2", "b"])],
            vec![strings(&["3", "c"])],
        ]
    );
    assert_eq!(
        csv(&db, "quoted.csv").unwrap(),
        vec![
            vec![strings(&["id", "name"])],
            vec![strings(&["1", "x\ry"])],
            vec![strings(&["2", "b"])]
        ]
    );

    let mut conn = db.connect().unwrap();
    let rows = common::rows::rows(
        &mut conn,
        "LOAD CSV WITH HEADERS FROM 'cr_only.csv' AS r \
         RETURN r.id, r.name, linenumber() ORDER BY linenumber()",
    );
    assert_eq!(
        rows,
        vec![
            vec![string("1"), string("a"), Value::Int(2)],
            vec![string("2"), string("b"), Value::Int(3)],
        ]
    );
}

/// A character after a quoted field's closing quote fails the statement
/// with Neo4j's wording — in the header row and data rows alike, for a
/// write atomically.
#[test]
fn text_after_a_closing_quote_fails_the_statement_and_a_write_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("stray_quote.csv"), "id,name\n2,\"d\"e\n").unwrap();
    fs::write(dir.path().join("space.csv"), "id,name\n1,\"d\" ,x\n").unwrap();
    fs::write(dir.path().join("header.csv"), "\"id\"x,name\n1,a\n").unwrap();
    fs::write(dir.path().join("semi.csv"), "a;\"b\"c\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let refusal = "Characters after an ending quote in a CSV field are not supported";

    for (source, position) in [
        ("stray_quote.csv", "13"),
        ("space.csv", "13"),
        ("header.csv", "4"),
    ] {
        for tail in [
            "RETURN r",
            "WITH r RETURN count(r)",
            "CREATE (:Row) RETURN count(*)",
        ] {
            let statement = format!("LOAD CSV FROM '{source}' AS r {tail}");
            let message = conn.query(&statement).unwrap_err().to_string();
            assert!(message.contains(refusal), "{statement}: {message}");
            assert!(
                message.contains(&format!("at position {position}")),
                "{statement}: {message}"
            );
            assert!(!message.contains(source), "{message}");
        }
    }
    let headed = conn
        .query("LOAD CSV WITH HEADERS FROM 'header.csv' AS r RETURN r")
        .unwrap_err()
        .to_string();
    assert!(headed.contains(refusal), "{headed}");
    let semicolon = conn
        .query("LOAD CSV FROM 'semi.csv' AS r FIELDTERMINATOR ';' RETURN r")
        .unwrap_err()
        .to_string();
    assert!(semicolon.contains(refusal), "{semicolon}");
    let created = conn.query("MATCH (r:Row) RETURN count(r)").unwrap();
    assert_eq!(
        created.rows,
        vec![vec![Value::Int(0)]],
        "writes rolled back"
    );
}

/// A closing quote followed by a delimiter, a record break or the end of
/// the file loads, as do escaped quotes and empty quoted fields, under the
/// default and a custom `FIELDTERMINATOR`.
#[test]
fn a_closing_quote_before_a_delimiter_or_break_loads() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("valid.csv"),
        "\"a\"\"b\",\"\",\"c\"\r\n\"d\",\"e\"\r\"f\",\"g\"\n\"h\"",
    )
    .unwrap();
    fs::write(dir.path().join("valid_semi.csv"), "\"a\";\"b\"\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    assert_eq!(
        csv(&db, "valid.csv").unwrap(),
        vec![
            vec![strings(&["a\"b", "", "c"])],
            vec![strings(&["d", "e"])],
            vec![strings(&["f", "g"])],
            vec![strings(&["h"])],
        ]
    );
    let mut conn = db.connect().unwrap();
    let valid_semi = conn
        .query("LOAD CSV FROM 'valid_semi.csv' AS r FIELDTERMINATOR ';' RETURN r")
        .unwrap();
    assert_eq!(valid_semi.rows, vec![vec![strings(&["a", "b"])]]);
}

/// A quoted field that is still open when the source ends fails the
/// statement with Neo4j's wording and the opening quote's position — for a
/// read and, atomically, for a write — instead of folding the rest of the
/// file into one field; a terminated multi-line field keeps working.
#[test]
fn an_unterminated_quote_fails_the_statement_and_a_write_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    // The second data row is raw `"\"`: `\"` escapes the quote, so the field
    // stays open across the next row (`""""` is two `""` escapes) to EOF.
    fs::write(
        dir.path().join("bad.csv"),
        "name,x\n'Quotes 0',\"\"\n'Quotes 1',\"\\\"\n'Quotes 2',\"\"\"\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("multiline.csv"),
        "name,x\nA,\"line one\nline two\"\nB,plain\n",
    )
    .unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let load = |tail: &str| format!("LOAD CSV WITH HEADERS FROM 'bad.csv' AS line {tail}");

    for statement in [
        load("RETURN line.x"),
        load("CREATE (:Row {x: line.x}) RETURN count(*)"),
        load("WITH line RETURN count(line)"),
    ] {
        let message = conn.query(&statement).unwrap_err().to_string();
        assert!(
            message.contains("Missing end quote at position 32"),
            "{statement}: {message}"
        );
        assert!(!message.contains("bad.csv"), "{message}");
    }
    let created = conn.query("MATCH (r:Row) RETURN count(r) AS c").unwrap();
    assert_eq!(
        created.rows,
        vec![vec![Value::Int(0)]],
        "the write rolled back"
    );

    let ok = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'multiline.csv' AS line RETURN line.x ORDER BY line.name",
        )
        .unwrap();
    assert_eq!(
        ok.rows,
        vec![
            vec![Value::String("line one\nline two".into())],
            vec![Value::String("plain".into())]
        ]
    );
}

#[test]
fn linenumber_and_file_describe_the_row_the_clause_is_reading() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("people.csv"), "name\nAda\nLin\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    // WITH HEADERS: the header is line 1, the first data row is line 2.
    let headed = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'people.csv' AS row \
             RETURN row.name AS name, linenumber() AS line, file() AS file",
        )
        .unwrap();
    let file = Value::String("people.csv".into());
    assert_eq!(
        headed.rows,
        vec![
            vec![Value::String("Ada".into()), Value::Int(2), file.clone()],
            vec![Value::String("Lin".into()), Value::Int(3), file.clone()],
        ]
    );
    // Without headers every record is data: the first row is line 1.
    let plain = conn
        .query("LOAD CSV FROM 'people.csv' AS row RETURN linenumber()")
        .unwrap();
    assert_eq!(
        plain.rows,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(2)],
            vec![Value::Int(3)]
        ]
    );
    // `file()` is the spelling the query used minus the `file:` scheme of a
    // local URL (ADR-0861): no host directory leaks.
    let url = local_file_url(&dir.path().join("people.csv"));
    let reported = url.strip_prefix("file:").unwrap().to_string();
    let by_url = conn
        .query_with_params(
            "LOAD CSV FROM $src AS row RETURN file() LIMIT 1",
            BTreeMap::from([("src".into(), Value::String(url.clone().into()))]),
        )
        .unwrap();
    assert_eq!(by_url.rows, vec![vec![Value::String(reported.into())]]);
    #[cfg(not(windows))]
    {
        let literal = conn
            .query("LOAD CSV FROM 'file:///people.csv' AS row RETURN file() LIMIT 1")
            .unwrap();
        assert_eq!(
            literal.rows,
            vec![vec![Value::String("///people.csv".into())]]
        );
    }
    // Outside `LOAD CSV` both are null.
    let outside = conn.query("RETURN linenumber(), file()").unwrap();
    assert_eq!(outside.rows, vec![vec![Value::Null, Value::Null]]);
}

#[test]
fn linenumber_and_file_answer_inside_subquery_expressions() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("nums.csv"), "1,2,3\n4,5,6\n7,,9\n").unwrap();
    // `VALUE` (a preview feature) drives the owned-scope body path.
    let db = Database::open_with(
        ":memory:",
        OpenOptions {
            preview: relate::PreviewFeatures::none().with_feature(relate::PreviewFeature::GqlValue),
            ..options(dir.path(), None)
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    let file = || Value::String("nums.csv".into());
    let per_row = |cells: [Value; 3]| -> Vec<Vec<Value>> {
        cells.into_iter().map(|cell| vec![cell]).collect()
    };
    let list = |v: Value| Value::List(vec![v].into());
    let cases = [
        (
            "RETURN COLLECT { RETURN linenumber() AS k } AS v",
            per_row([1, 2, 3].map(|n| list(Value::Int(n)))),
        ),
        (
            "RETURN COLLECT { RETURN file() AS k } AS v",
            per_row([list(file()), list(file()), list(file())]),
        ),
        (
            "RETURN COLLECT { WITH linenumber() AS n RETURN n + 10 AS k } AS v",
            per_row([11, 12, 13].map(|n| list(Value::Int(n)))),
        ),
        (
            "RETURN COUNT { WITH linenumber() AS n WHERE n > 1 RETURN n } AS v",
            per_row([0, 1, 1].map(Value::Int)),
        ),
        (
            "RETURN EXISTS { WITH linenumber() AS n WHERE n = 2 RETURN n } AS v",
            per_row([false, true, false].map(Value::Bool)),
        ),
        (
            "RETURN EXISTS { WITH file() AS f WHERE f = 'nums.csv' RETURN f } AS v",
            per_row([true, true, true].map(Value::Bool)),
        ),
        (
            "CALL (*) { RETURN linenumber() AS k } RETURN k AS v",
            per_row([1, 2, 3].map(Value::Int)),
        ),
        (
            "CALL { RETURN file() AS k } RETURN k AS v",
            per_row([file(), file(), file()]),
        ),
        (
            "CALL { WITH r RETURN linenumber() AS k } RETURN k AS v",
            per_row([1, 2, 3].map(Value::Int)),
        ),
        (
            "CALL (r) { RETURN linenumber() AS k } RETURN k AS v",
            per_row([1, 2, 3].map(Value::Int)),
        ),
        (
            "CALL () { RETURN file() AS k } RETURN k AS v",
            per_row([file(), file(), file()]),
        ),
        // A body with no VALUE definitions borrows its imports row; a body
        // `WITH` that drops the import still keeps the position.
        (
            "CALL (r) { WITH 1 AS one RETURN linenumber() + one AS k } RETURN k AS v",
            per_row([2, 3, 4].map(Value::Int)),
        ),
        (
            "CALL { WITH r WITH r[0] AS a RETURN file() + a AS k } RETURN k AS v",
            per_row(["nums.csv1", "nums.csv4", "nums.csv7"].map(|s| Value::String(s.into()))),
        ),
        // The owned scope (a VALUE definition in force) answers the same.
        (
            "CALL (r) { VALUE base = 10 RETURN linenumber() + base AS k } RETURN k AS v",
            per_row([11, 12, 13].map(Value::Int)),
        ),
        (
            "RETURN COLLECT { UNWIND [1, 2] AS x RETURN linenumber() * x AS k } AS v",
            [[1, 2], [2, 4], [3, 6]]
                .into_iter()
                .map(|ks| vec![Value::List(ks.map(Value::Int).to_vec().into())])
                .collect(),
        ),
        (
            "RETURN COLLECT { CALL (*) { RETURN COUNT { RETURN linenumber() } AS c } \
             RETURN linenumber() + c AS k } AS v",
            per_row([2, 3, 4].map(|n| list(Value::Int(n)))),
        ),
    ];
    for (tail, expected) in cases {
        let query = format!("LOAD CSV FROM 'nums.csv' AS r {tail}");
        let rows = conn
            .query(&query)
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .rows;
        assert_eq!(rows, expected, "{query}");
    }
    // The position columns ride the body's seed but never surface as a
    // binding: star projections inside and after the body list only `r`
    // and the body's export.
    let starred = conn
        .query(
            "LOAD CSV FROM 'nums.csv' AS r \
             CALL (*) { WITH * RETURN linenumber() AS k } RETURN * LIMIT 1",
        )
        .unwrap();
    let mut columns = starred.header.columns.clone();
    columns.sort();
    assert_eq!(columns, ["k", "r"]);
}

#[test]
fn a_load_csv_row_variable_is_visible_in_a_scoped_call_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.csv");
    fs::write(&path, "a\nb\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let params = BTreeMap::from([("src".into(), Value::String(local_file_url(&path).into()))]);
    // The row variable of a LOAD CSV inside `CALL () { }` / `CALL (*) { }` /
    // `CALL (x) { }` is a body binding, as it is inside a bare `CALL { }`.
    for scope in ["()", "(*)", "", "(q)"] {
        let query = format!(
            "WITH 1 AS q CALL {scope} {{ LOAD CSV FROM $src AS row RETURN row[0] AS first }} \
             RETURN first ORDER BY first"
        );
        let rows = conn
            .query_with_params(&query, params.clone())
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .rows;
        assert_eq!(
            rows,
            vec![
                vec![Value::String("a".into())],
                vec![Value::String("b".into())]
            ],
            "{query}"
        );
    }
    // An undefined name in the body is still rejected.
    let err = conn
        .query_with_params(
            "CALL () { LOAD CSV FROM $src AS row RETURN missing AS first } RETURN first",
            params,
        )
        .unwrap_err();
    assert!(err.to_string().contains("missing"), "{err}");
}

/// A LOAD CSV row's fields are Strings, so arithmetic over one is the
/// compile-time `Type mismatch` the reference reports during semantic
/// analysis: the rejection arrives as a syntax error before the file is
/// opened (a database with no LOAD CSV root would otherwise answer
/// `file unavailable`), for the `WITH HEADERS` field read and the
/// headerless element read; reads that convert or concatenate still run.
#[test]
fn arithmetic_over_a_load_csv_field_is_a_compile_time_type_mismatch() {
    let denied = Database::open(":memory:").unwrap();
    for query in [
        "LOAD CSV WITH HEADERS FROM 'rows.csv' AS row \
         MATCH (o:Order) WHERE o.OrderId = row.OrderId RETURN o, 1 / row.field1",
        "LOAD CSV WITH HEADERS FROM 'rows.csv' AS row RETURN row.a - 1",
        "LOAD CSV FROM 'rows.csv' AS row RETURN 1 / row[0]",
    ] {
        let error = denied.connect().unwrap().query(query).unwrap_err();
        assert!(
            matches!(error.unlocated(), Error::Syntax(text) if text.contains("but was String")),
            "{query}: {error}"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.csv");
    fs::write(&path, "n\n4\n").unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();
    let params = BTreeMap::from([("src".into(), Value::String(local_file_url(&path).into()))]);
    for (query, expected) in [
        (
            "LOAD CSV WITH HEADERS FROM $src AS row RETURN toInteger(row.n) / 2 AS r",
            Value::Int(2),
        ),
        (
            "LOAD CSV WITH HEADERS FROM $src AS row RETURN row.n + 1 AS r",
            Value::String("41".into()),
        ),
    ] {
        let rows = conn
            .query_with_params(query, params.clone())
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .rows;
        assert_eq!(rows, vec![vec![expected]], "{query}");
    }
}

#[test]
fn malformed_utf8_bytes_read_as_replacement_characters() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    fs::write(
        dir.path().join("invalid_utf8.csv"),
        b"id,name\n1,\xff\xfe\n2,ok\n",
    )
    .unwrap();
    let replacement = "\u{FFFD}\u{FFFD}";
    assert_eq!(
        csv(&db, "invalid_utf8.csv").unwrap(),
        vec![
            vec![strings(&["id", "name"])],
            vec![strings(&["1", replacement])],
            vec![strings(&["2", "ok"])],
        ]
    );

    let mut conn = db.connect().unwrap();
    let rows = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'invalid_utf8.csv' AS r \
             RETURN r.id AS id, r.name AS name ORDER BY id",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![string("1"), string(replacement)],
            vec![string("2"), string("ok")],
        ]
    );

    fs::write(dir.path().join("truncated.csv"), b"a\nb\xe2\x82\n").unwrap();
    assert_eq!(
        csv(&db, "truncated.csv").unwrap(),
        vec![vec![strings(&["a"])], vec![strings(&["b\u{FFFD}"])],]
    );
}

/// `LOAD CSV` honors Neo4j's default backslash quote escaping inside quoted
/// fields (`\"` → `"`, `\\` → `\`, other `\x` literal, unquoted `\` literal)
/// alongside RFC 4180 `""` doubling, in headers, list rows, multiline fields,
/// and custom field terminators.
#[test]
fn backslash_escaped_quotes_and_backslashes_inside_quoted_fields() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("backslash.csv"), "id,name\n1,\"a\\\"b\"\n").unwrap();
    fs::write(
        dir.path().join("quotes.csv"),
        concat!(
            "name,x\n",
            "'Quotes 0',\"\"\n",
            "'Quotes 1',\"\\\"\"\n",
            "'Quotes 2',\"\"\"\"\n",
            "'Quotes 3',\"\\\"\\\"\"\n",
            "'Quotes 4',\"\"\"\"\"\"\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("edge.csv"),
        concat!(
            "id,\"col\\\"1\",\"col\\\\2\"\n",
            "1,\"a\\\\\",\"\\\\\\\"\"\n",
            "2,\"a\\nb\",\"f\\oo\"\n",
            "3,a\\\"b,c\\\\d\n",
            "4,\"line1\\\"\nline2\",\"\\\"mix\"\"ed\\\"\"\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("slash_delim.csv"),
        "1\\\"a\\\"b\"\\\"c\\\\\"\n",
    )
    .unwrap();

    let db = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    let mut conn = db.connect().unwrap();

    // Headerless list rows and `WITH HEADERS` map rows on the core fixture.
    assert_eq!(
        csv(&db, "file:///backslash.csv").unwrap(),
        vec![
            vec![strings(&["id", "name"])],
            vec![strings(&["1", "a\"b"])]
        ]
    );
    let headed = conn
        .query("LOAD CSV WITH HEADERS FROM 'file:///backslash.csv' AS r RETURN r.id, r.name")
        .unwrap()
        .rows;
    assert_eq!(headed, vec![vec![string("1"), string("a\"b")]]);

    // Both `\"` and `""` quoting styles work in the same file.
    let quotes = conn
        .query("LOAD CSV WITH HEADERS FROM 'quotes.csv' AS line RETURN line.x")
        .unwrap()
        .rows;
    assert_eq!(
        quotes,
        vec![
            vec![string("")],
            vec![string("\"")],
            vec![string("\"")],
            vec![string("\"\"")],
            vec![string("\"\"")],
        ]
    );

    // Escaped backslashes, trailing `\\` before closing `"`, non-escape `\x`,
    // unquoted backslashes, multiline with `\"`, mixed `\"`+`""`, and quoted headers.
    let edge = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'edge.csv' AS r \
             RETURN r.id, r['col\"1'], r['col\\\\2']",
        )
        .unwrap()
        .rows;
    assert_eq!(
        edge,
        vec![
            vec![string("1"), string("a\\"), string("\\\"")],
            vec![string("2"), string("a\\nb"), string("f\\oo")],
            vec![string("3"), string("a\\\"b"), string("c\\\\d")],
            vec![string("4"), string("line1\"\nline2"), string("\"mix\"ed\"")],
        ]
    );

    // Even `FIELDTERMINATOR '\\'` splits unquoted fields on `\` while keeping
    // `\"` and `\\` escapes inside quoted fields.
    let slash_delim = conn
        .query("LOAD CSV FROM 'slash_delim.csv' AS r FIELDTERMINATOR '\\\\' RETURN r")
        .unwrap()
        .rows;
    assert_eq!(slash_delim, vec![vec![strings(&["1", "a\"b", "c\\"])]]);
}
