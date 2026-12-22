use std::fs;
use std::sync::{Arc, Mutex};

use relate::{CsvRemote, Database, Error, OpenOptions, RemoteFailure, Value};

use crate::common;
use common::fixtures::local_file_url;
use common::load_csv::{
    assert_local_files_not_enabled, assert_remote_not_enabled, csv, open_without_root, options,
};
use common::values::string;

/// A host fetcher with a canned answer that records the URLs it was asked for.
#[derive(Debug)]
struct CannedRemote {
    answer: Result<Vec<u8>, RemoteFailure>,
    urls: Mutex<Vec<String>>,
}

impl CannedRemote {
    fn new(answer: Result<Vec<u8>, RemoteFailure>) -> Arc<Self> {
        Arc::new(Self {
            answer,
            urls: Mutex::new(Vec::new()),
        })
    }

    fn serving(body: &str) -> Arc<Self> {
        Self::new(Ok(body.as_bytes().to_vec()))
    }

    fn urls(&self) -> Vec<String> {
        self.urls.lock().unwrap().clone()
    }
}

impl CsvRemote for CannedRemote {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, RemoteFailure> {
        self.urls.lock().unwrap().push(url.to_owned());
        self.answer.clone()
    }
}

#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn remote_options(remote: &Arc<CannedRemote>) -> OpenOptions {
    OpenOptions {
        load_csv_remote: Some(remote.clone()),
        mode: relate::OpenMode::Writable,
        ..OpenOptions::default()
    }
}

#[test]
fn remote_sources_are_denied_unless_the_host_supplies_a_fetcher() {
    let dir = tempfile::tempdir().unwrap();
    // Neither the default open nor an open with a local root enables them.
    let plain = Database::open(":memory:").unwrap();
    assert_remote_not_enabled(&plain, "https://example.org/people.csv");
    assert_remote_not_enabled(&plain, "http://example.org/people.csv");
    let rooted = Database::open_with(":memory:", options(dir.path(), None)).unwrap();
    assert_remote_not_enabled(&rooted, "https://example.org/people.csv");
}

#[test]
fn a_host_fetcher_serves_http_sources_through_a_query() {
    let remote = CannedRemote::serving("name,age\nAda,36\nLin,41\n");
    let db = Database::open_with(":memory:", remote_options(&remote)).unwrap();
    let mut conn = db.connect().unwrap();

    // The same URL twice in one statement is one request, and the fragment
    // never reaches the host.
    let result = conn
        .query(
            "UNWIND [1, 2] AS i \
             LOAD CSV WITH HEADERS FROM 'https://example.org/people.csv?sig=1#top' AS row \
             RETURN i, row.name AS name ORDER BY i, name",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 4);
    assert_eq!(result.rows[0][1], Value::String("Ada".into()));
    assert_eq!(
        remote.urls(),
        vec!["https://example.org/people.csv?sig=1".to_owned()]
    );

    // A later statement is a new snapshot: it asks the host again.
    conn.query("LOAD CSV FROM 'https://example.org/people.csv?sig=1' AS row RETURN count(*)")
        .unwrap();
    assert_eq!(remote.urls().len(), 2);
}

#[test]
fn a_leading_utf8_bom_in_a_remote_body_is_not_part_of_the_first_header() {
    let remote = CannedRemote::new(Ok(b"\xEF\xBB\xBFid\n1\n2\n".to_vec()));
    let db = Database::open_with(":memory:", remote_options(&remote)).unwrap();
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("LOAD CSV WITH HEADERS FROM 'https://example.org/bom.csv' AS r RETURN r.id AS i")
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![string("1")], vec![string("2")]]);
}

#[test]
fn a_remote_body_with_malformed_utf8_reads_as_replacement_characters() {
    let remote = CannedRemote::new(Ok(b"id,name\n1,\xff\xfe\n2,ok\n".to_vec()));
    let db = Database::open_with(":memory:", remote_options(&remote)).unwrap();
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query(
            "LOAD CSV WITH HEADERS FROM 'https://example.org/bad.csv' AS r \
             RETURN r.id AS id, r.name AS name ORDER BY id",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![string("1"), string("\u{FFFD}\u{FFFD}")],
            vec![string("2"), string("ok")],
        ]
    );
}

#[test]
fn host_failures_surface_as_generic_typed_errors() {
    for (failure, message) in [
        (
            RemoteFailure::Status(404),
            "LOAD CSV remote source returned HTTP 404",
        ),
        (RemoteFailure::Timeout, "LOAD CSV remote source timed out"),
        (RemoteFailure::Redirect, "LOAD CSV remote redirect refused"),
        (
            RemoteFailure::Unreachable,
            "LOAD CSV remote source unreachable",
        ),
        (
            RemoteFailure::ExceededLimit,
            "LOAD CSV file exceeds byte limit: the per-file cap is 8 MiB (8388608 \
             bytes); split the file, raise it with --load-csv-max-bytes or \
             RELATE_LOAD_CSV_MAX_BYTES (up to 64 MiB), or build a new store with \
             relate import",
        ),
    ] {
        let remote = CannedRemote::new(Err(failure));
        let db = Database::open_with(":memory:", remote_options(&remote)).unwrap();
        let error = csv(&db, "https://private-host.example/secret/people.csv").unwrap_err();
        assert_eq!(error, Error::execution(message));
        assert!(!error.to_string().contains("private-host"), "{error}");
    }
}

#[test]
fn a_remote_fetcher_enables_neither_local_files_nor_credentials_in_urls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private.csv");
    fs::write(&path, "secret\n").unwrap();
    let remote = CannedRemote::serving("x\n");
    let db = open_without_root(remote_options(&remote));

    assert_local_files_not_enabled(&db, path.to_str().unwrap());
    assert_local_files_not_enabled(&db, &local_file_url(&path));
    let error = csv(&db, "https://user:hunter2@example.org/people.csv").unwrap_err();
    assert_eq!(
        error,
        Error::execution("LOAD CSV remote URL must not carry credentials")
    );
    assert!(!error.to_string().contains("hunter2"));
    assert!(remote.urls().is_empty());
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_local_root_and_a_remote_fetcher_work_side_by_side() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("rows.csv"), "local\n").unwrap();
    let remote = CannedRemote::serving("remote\n");
    let db = Database::open_with(
        ":memory:",
        OpenOptions {
            load_csv_remote: Some(remote.clone()),
            ..options(dir.path(), None)
        },
    )
    .unwrap();
    let local = csv(&db, "rows.csv").unwrap();
    let remote_rows = csv(&db, "https://example.org/rows.csv").unwrap();
    assert_eq!(local.len(), 1);
    assert_eq!(remote_rows.len(), 1);
    assert_eq!(remote.urls().len(), 1);
}
