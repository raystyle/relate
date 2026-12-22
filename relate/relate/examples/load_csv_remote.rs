//! Serve http(s) `LOAD CSV` sources through a host-supplied fetcher on an
//! in-memory database: denied until the host opts in (ADR-0723), and read
//! under the same byte limit as a local file.
//! Run: cargo run -p relate --example load_csv_remote

use std::sync::Arc;

use relate::{CsvRemote, Database, OpenOptions, RemoteFailure, Value};

/// A stand-in for the host's fetcher (ADR-0723): a real one issues a bounded
/// GET, stops reading at `max_bytes + 1` bytes and bounds its own time.
#[derive(Debug)]
struct StubRemote;

impl CsvRemote for StubRemote {
    fn fetch(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, RemoteFailure> {
        assert_eq!(url, "https://example.org/people.csv");
        let body = b"Ada\nLin\nGrace\n".to_vec();
        if body.len() as u64 > max_bytes {
            return Err(RemoteFailure::ExceededLimit);
        }
        Ok(body)
    }
}

fn main() -> relate::Result<()> {
    // Remote sources are a separate capability, denied unless the host
    // supplies a fetcher; the local root enables none of it.
    let source = "LOAD CSV FROM 'https://example.org/people.csv' AS row RETURN row[0] AS name";
    let plain = Database::open(":memory:")?;
    let denied = plain.connect()?.query(source).unwrap_err();
    assert!(denied
        .to_string()
        .contains("LOAD CSV remote sources are not enabled"));

    let remote = Database::open_with(
        ":memory:",
        OpenOptions {
            load_csv_remote: Some(Arc::new(StubRemote)),
            mode: relate::OpenMode::Writable,
            ..OpenOptions::default()
        },
    )?;
    let result = remote.connect()?.query(source)?;
    assert_eq!(result.rows.len(), 3);
    assert_eq!(result.rows[2][0], Value::String("Grace".into()));
    Ok(())
}
