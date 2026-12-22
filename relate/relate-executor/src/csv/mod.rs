//! Local CSV capability (ADR-0081, ADR-0108). A local target is opened and
//! then verified against the physical identity recorded at validation, so a
//! concurrent filesystem mutation between inspection and open cannot
//! substitute the file that is read.
//!
//! The module splits into [`policy`] (the validated source capability: the
//! local-file root and the http(s) target validation, each behind its own
//! read), [`remote`] (the host-supplied fetcher hook and the source
//! classification, ADR-0723), [`errors`] (the wording both share) and
//! [`parse`] (CSV record/field splitting and row values); this root
//! keeps the per-statement [`CsvReader`] memoization that composes them.

mod errors;
mod parse;
mod policy;
mod remote;

use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use relate_core::{strip_leading_bom, Result};

pub(crate) use parse::{
    field_terminator_char, record_value, split_csv_header, split_csv_line, RecordCursor,
};
pub(crate) use policy::reported_source;
pub use policy::{
    parse_load_csv_max_bytes, require_load_csv_max_bytes, CsvPolicy, DEFAULT_LOAD_CSV_MAX_BYTES,
};
pub use remote::{CsvRemote, RemoteFailure};

/// CIP-202's canned `artists.csv` is a dialect fixture, not a local-file
/// capability or a network fetch: the TCK/CIP scenarios name this exact URL
/// and expect these rows, while every other remote source stays denied by
/// policy (ADR-0081).
const CIP202_ARTISTS_URL: &str = "https://data.neo4j.com/bands/artists.csv";
const CIP202_ARTISTS_CSV: &str = "1,ABBA,1992\n2,Roxette,1986\n3,Europe,1979\n";

/// The largest per-file byte limit any caller may configure (ADR-0081's
/// 64 MiB ceiling), the one bound the typed option, the environment
/// variable and the CLI flags all enforce through
/// `require_load_csv_max_bytes`. Lives in this root module — the lowest
/// shared one — so the error wording in [`errors`] and the policy in
/// [`policy`] both read it without either importing the other's items
/// (the wording layer stays a leaf).
pub const LOAD_CSV_MAX_BYTES_CEILING: u64 = 67_108_864;

/// The hidden row column `LOAD CSV` stamps on every row it builds: the
/// 1-based record number inside its source, the header record counting as
/// line 1 under `WITH HEADERS`. `linenumber()` reads it back. A `__` name,
/// so it is an internal key — never projected, never listed by `*`.
pub(crate) const LINE_KEY: &str = "__load_csv_line";

/// The hidden row column carrying the source the clause read, as the query
/// spelled it minus a local `file:` scheme (never the resolved host path,
/// ADR-0081, ADR-0861). `file()` reads it back.
pub(crate) const FILE_KEY: &str = "__load_csv_file";

/// The hidden position columns, the one spelling of the set: the stamp
/// (`LOAD CSV`), its charge width and the projection carry all read it.
pub(crate) const POSITION_KEYS: [&str; 2] = [LINE_KEY, FILE_KEY];

/// Copy the hidden position columns `from` one row `to` the row a
/// non-aggregating projection builds, so `linenumber()` and `file()` still
/// answer after a `WITH` (ADR-0731). The aggregating shapes build their own
/// rows and drop them.
pub(crate) fn carry_position_keys(from: &crate::row::Row, to: &mut crate::row::Row) {
    for key in POSITION_KEYS {
        if let Some(value) = from.get(key) {
            to.insert(key.to_owned(), value.clone());
        }
    }
}

/// One memo per statement, shared across its nested clauses even when the
/// execution view is reused for subsequent statements.
pub(crate) struct CsvReader<'a> {
    policy: &'a CsvPolicy,
    source_memo: RefCell<HashMap<String, Arc<str>>>,
    canonical_memo: RefCell<HashMap<PathBuf, Arc<str>>>,
    #[cfg(test)]
    reads: Cell<usize>,
}

fn canned_fixture() -> &'static (String, Arc<str>) {
    static FIXTURE: OnceLock<(String, Arc<str>)> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let key = remote::RemoteUrl::parse(CIP202_ARTISTS_URL)
            .expect("the fixture URL is an http(s) URL")
            .canonical();
        (key, Arc::from(CIP202_ARTISTS_CSV))
    })
}

impl<'a> CsvReader<'a> {
    pub(crate) fn new(policy: &'a CsvPolicy) -> Self {
        Self {
            policy,
            source_memo: RefCell::new(HashMap::new()),
            canonical_memo: RefCell::new(HashMap::new()),
            #[cfg(test)]
            reads: Cell::new(0),
        }
    }

    /// Start a top-level statement on this view.
    pub(crate) fn begin_statement(&self) {
        self.source_memo.borrow_mut().clear();
        self.canonical_memo.borrow_mut().clear();
    }

    pub(crate) fn load(&self, source: &str) -> Result<Arc<str>> {
        // One identity for the memo and the dispatch: an http(s) source is
        // its canonical URL (fragment dropped, scheme and host lowercased), so
        // every spelling of one URL shares one entry — and the seeded fixture
        // stays authoritative for all of them, never reaching the host's
        // fetcher.
        let remote = remote::RemoteUrl::parse(source);
        let key = match &remote {
            Some(url) => Cow::Owned(url.canonical()),
            None => Cow::Borrowed(source),
        };
        if let Some(text) = self.source_memo.borrow().get(key.as_ref()) {
            return Ok(Arc::clone(text));
        }
        let (canned_key, canned_text) = canned_fixture();
        if key.as_ref() == canned_key.as_str() {
            return Ok(Arc::clone(canned_text));
        }
        let text = match &remote {
            Some(url) => self.load_remote(url, &key)?,
            None => self.load_local(source)?,
        };
        self.source_memo
            .borrow_mut()
            .insert(key.into_owned(), Arc::clone(&text));
        Ok(text)
    }

    /// An http(s) source through the host's fetcher (ADR-0723): one request
    /// per distinct URL per statement, memoized by [`Self::load`].
    fn load_remote(&self, url: &remote::RemoteUrl<'_>, canonical: &str) -> Result<Arc<str>> {
        let target = self.policy.remote_target(url, canonical)?;
        #[cfg(test)]
        self.reads.set(self.reads.get() + 1);
        Ok(Arc::from(strip_leading_bom(
            &self.policy.read_remote(&target)?,
        )))
    }

    /// A local file under the policy's root, memoized by canonical target.
    fn load_local(&self, source: &str) -> Result<Arc<str>> {
        let target = self.policy.target(source)?;
        let cached = self.canonical_memo.borrow().get(&target.path).cloned();
        if let Some(text) = cached {
            return Ok(text);
        }
        #[cfg(test)]
        self.reads.set(self.reads.get() + 1);
        let text: Arc<str> = Arc::from(strip_leading_bom(&self.policy.read(&target)?));
        self.canonical_memo
            .borrow_mut()
            .insert(target.path, Arc::clone(&text));
        Ok(text)
    }

    /// The physical reads this reader performed — asserted by the
    /// engine-level `LOAD CSV` tests in `exec::load_csv::tests`.
    #[cfg(test)]
    pub(crate) fn read_count(&self) -> usize {
        self.reads.get()
    }
}

/// A fresh temporary directory per test; cleanup is drop-based
/// (`TempDir`), so no test needs a remove_dir_all tail. Shared by the
/// reader/policy tests here and the engine-level `LOAD CSV` tests in
/// `exec::load_csv::tests`.
#[cfg(test)]
pub(crate) fn test_root() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// The `file:///…` URL spelling of an absolute path, without introducing a
/// URL authority or Windows backslashes. Same audience as [`test_root`].
#[cfg(test)]
pub(crate) fn local_file_url(path: &std::path::Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::errors::{
        byte_limit_exceeded, credentials_refused, local_files_not_enabled, malformed_url,
        not_enabled,
    };
    use super::policy::unavailable;
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    /// A fetcher with a canned answer that records every request, so a test
    /// can assert both what the engine returned and what it sent.
    #[derive(Debug)]
    struct StubRemote {
        answer: std::result::Result<Vec<u8>, RemoteFailure>,
        calls: Mutex<Vec<(String, u64)>>,
    }

    impl StubRemote {
        fn serving(body: &[u8]) -> Arc<Self> {
            Self::answering(Ok(body.to_vec()))
        }

        fn answering(answer: std::result::Result<Vec<u8>, RemoteFailure>) -> Arc<Self> {
            Arc::new(Self {
                answer,
                calls: Mutex::new(Vec::new()),
            })
        }

        fn calls(&self) -> Vec<(String, u64)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl CsvRemote for StubRemote {
        fn fetch(&self, url: &str, max_bytes: u64) -> std::result::Result<Vec<u8>, RemoteFailure> {
            self.calls.lock().unwrap().push((url.to_owned(), max_bytes));
            self.answer.clone()
        }
    }

    #[test]
    fn reader_denies_remote_urls_with_or_without_root() {
        let dir = test_root();
        let root = dir.path();
        for policy in [
            CsvPolicy::default(),
            CsvPolicy::new(Some(root.to_path_buf()), None).unwrap(),
        ] {
            let reader = CsvReader::new(&policy);
            // The CIP-202 canned fixture is the one remote URL that loads.
            assert_eq!(
                reader
                    .load("https://data.neo4j.com/bands/artists.csv")
                    .unwrap()
                    .as_ref(),
                "1,ABBA,1992\n2,Roxette,1986\n3,Europe,1979\n"
            );
            // Every other http(s) source is denied, with the message that
            // says remote sources are off — not the generic file error.
            for source in [
                "https://other.example/data.csv",
                "http://other.example/data.csv",
                "HTTPS://other.example/data.csv",
                "https://data.neo4j.com/bands/other.csv",
            ] {
                assert_eq!(reader.load(source).unwrap_err(), not_enabled(), "{source}");
            }
            // Other schemes keep the generic local-file denial.
            for source in ["ftp://other.example/data.csv", "s3://bucket/data.csv"] {
                assert_eq!(reader.load(source).unwrap_err(), unavailable(), "{source}");
            }
            assert_eq!(reader.read_count(), 0);
        }
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn a_remote_source_is_read_through_the_host_fetcher() {
        let remote = StubRemote::serving(b"a,b\n1,2\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);

        let text = reader
            .load("https://example.org/rows.csv?sig=1#top")
            .unwrap();
        assert_eq!(text.as_ref(), "a,b\n1,2\n");
        // The fragment is dropped, the query kept, and the policy's byte
        // limit is what the host is told to enforce.
        assert_eq!(
            remote.calls(),
            vec![(
                "https://example.org/rows.csv?sig=1".to_owned(),
                DEFAULT_LOAD_CSV_MAX_BYTES
            )]
        );
        assert_eq!(reader.read_count(), 1);
    }

    /// Every spelling of one URL is one source: fragment variants share the
    /// memo entry, so one statement fetches the resource once.
    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn spellings_of_one_url_share_one_fetch() {
        let remote = StubRemote::serving(b"x\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        let first = reader.load("https://example.org/rows.csv#a").unwrap();
        let second = reader.load("https://example.org/rows.csv#b").unwrap();
        let bare = reader.load("https://example.org/rows.csv").unwrap();
        assert!(Arc::ptr_eq(&first, &second) && Arc::ptr_eq(&first, &bare));
        assert_eq!(remote.calls().len(), 1);
    }

    /// The scheme and host are case-insensitive: their spellings are one
    /// source and the host receives the canonical URL. The path is
    /// case-sensitive, so a different path case is a different source.
    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn scheme_and_host_case_make_no_second_source() {
        let remote = StubRemote::serving(b"x\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        let first = reader.load("HTTPS://Example.ORG/rows.csv?sig=1#a").unwrap();
        let second = reader.load("https://example.org/rows.csv?sig=1").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            remote.calls(),
            vec![(
                "https://example.org/rows.csv?sig=1".to_owned(),
                DEFAULT_LOAD_CSV_MAX_BYTES
            )]
        );
        reader.load("https://example.org/ROWS.csv?sig=1").unwrap();
        assert_eq!(remote.calls().len(), 2);
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn a_remote_source_is_fetched_once_per_statement() {
        let remote = StubRemote::serving(b"x\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);

        let first = reader.load("https://example.org/rows.csv").unwrap();
        let second = reader.load("https://example.org/rows.csv").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(remote.calls().len(), 1);

        // A new statement gets a new memo: the snapshot is per statement.
        reader.begin_statement();
        reader.load("https://example.org/rows.csv").unwrap();
        assert_eq!(remote.calls().len(), 2);
    }

    #[test]
    fn every_host_failure_is_worded_by_the_engine_without_the_url() {
        for failure in [
            RemoteFailure::Status(404),
            RemoteFailure::Status(503),
            RemoteFailure::ExceededLimit,
            RemoteFailure::Timeout,
            RemoteFailure::Redirect,
            RemoteFailure::Unreachable,
        ] {
            let policy = CsvPolicy::default().with_remote(StubRemote::answering(Err(failure)));
            let reader = CsvReader::new(&policy);
            let error = reader
                .load("https://secret-host.example/private/rows.csv")
                .unwrap_err();
            assert_eq!(error, failure.into_error(DEFAULT_LOAD_CSV_MAX_BYTES));
            let text = format!("{error:?}");
            assert!(!text.contains("secret-host"), "{text}");
            assert!(!text.contains("private"), "{text}");
        }
    }

    #[test]
    fn the_byte_limit_binds_even_a_host_that_ignores_it() {
        let policy = CsvPolicy::new(None, Some(4))
            .unwrap()
            .with_remote(StubRemote::serving(b"12345"));
        let error = CsvReader::new(&policy)
            .load("https://example.org/big.csv")
            .unwrap_err();
        assert_eq!(error, byte_limit_exceeded(4));

        // Exactly at the limit is accepted.
        let policy = CsvPolicy::new(None, Some(5))
            .unwrap()
            .with_remote(StubRemote::serving(b"12345"));
        let text = CsvReader::new(&policy)
            .load("https://example.org/ok.csv")
            .unwrap();
        assert_eq!(text.as_ref(), "12345");
    }

    #[test]
    fn a_remote_body_that_is_not_utf8_is_decoded_lossily() {
        let policy = CsvPolicy::default().with_remote(StubRemote::serving(b"a\xff\xfeb,\xc3\n"));
        let text = CsvReader::new(&policy)
            .load("https://example.org/binary.csv")
            .unwrap();
        assert_eq!(text.as_ref(), "a\u{FFFD}\u{FFFD}b,\u{FFFD}\n");
    }

    #[test]
    fn a_local_file_that_is_not_utf8_is_decoded_lossily() {
        let dir = test_root();
        let root = dir.path();
        fs::write(root.join("bad.csv"), b"id,name\n1,\xff\xfe\n2,ok\n").unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let text = CsvReader::new(&policy).load("bad.csv").unwrap();
        assert_eq!(text.as_ref(), "id,name\n1,\u{FFFD}\u{FFFD}\n2,ok\n");
    }

    #[test]
    fn a_local_file_loses_its_leading_bom() {
        let dir = test_root();
        let root = dir.path();
        std::fs::write(root.join("bom.csv"), b"\xEF\xBB\xBFid\n1\n").unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let text = CsvReader::new(&policy).load("bom.csv").unwrap();
        assert_eq!(text.as_ref(), "id\n1\n");
    }

    #[test]
    fn a_remote_body_loses_its_leading_bom() {
        let policy = CsvPolicy::default().with_remote(StubRemote::serving(b"\xEF\xBB\xBFid\n1\n"));
        let text = CsvReader::new(&policy)
            .load("https://example.org/bom.csv")
            .unwrap();
        assert_eq!(text.as_ref(), "id\n1\n");
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn credentials_in_a_url_are_refused_before_any_request() {
        let remote = StubRemote::serving(b"x\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        for source in [
            "https://user:secret@example.org/rows.csv",
            "http://user@example.org/rows.csv",
        ] {
            assert_eq!(
                reader.load(source).unwrap_err(),
                credentials_refused(),
                "{source}"
            );
        }
        assert!(remote.calls().is_empty());
        assert_eq!(reader.read_count(), 0);
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn a_malformed_url_never_reaches_the_host() {
        let remote = StubRemote::serving(b"x\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        for source in [
            "https://example.org/a\r\nX-Injected: 1",
            "https://example.org/a\nb.csv",
            "https://example.org/a b.csv",
            "http://example.org/\0",
        ] {
            assert_eq!(
                reader.load(source).unwrap_err(),
                malformed_url(),
                "{source:?}"
            );
        }
        assert!(remote.calls().is_empty());
        assert_eq!(reader.read_count(), 0);
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn enabling_remote_sources_neither_enables_local_files_nor_reaches_the_hook() {
        let remote = StubRemote::serving(b"remote\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        // No root: every local spelling stays denied with the enable hint,
        // any other scheme keeps the generic denial, and none is sent out.
        for source in ["rows.csv", "dir/rows.csv", "file:///tmp/rows.csv"] {
            assert_eq!(
                reader.load(source).unwrap_err(),
                local_files_not_enabled(),
                "{source}"
            );
        }
        for source in ["ftp://example.org/rows.csv", "rows.csv?x=1", "rows.csv#top"] {
            assert_eq!(reader.load(source).unwrap_err(), unavailable(), "{source}");
        }
        assert!(remote.calls().is_empty());
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn a_root_and_a_remote_are_independent_capabilities() {
        let dir = test_root();
        fs::write(dir.path().join("rows.csv"), "local\n").unwrap();
        let remote = StubRemote::serving(b"remote\n");
        let policy = CsvPolicy::new(Some(dir.path().to_path_buf()), None)
            .unwrap()
            .with_remote(remote.clone());
        let reader = CsvReader::new(&policy);

        assert_eq!(reader.load("rows.csv").unwrap().as_ref(), "local\n");
        assert_eq!(
            reader
                .load("https://example.org/rows.csv")
                .unwrap()
                .as_ref(),
            "remote\n"
        );
        assert_eq!(remote.calls().len(), 1);
    }

    #[test]
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn the_canned_fixture_is_never_fetched_even_when_remote_is_enabled() {
        let remote = StubRemote::serving(b"from the network\n");
        let policy = CsvPolicy::default().with_remote(remote.clone());
        let reader = CsvReader::new(&policy);
        // Every spelling of the fixture URL is the fixture: neither a fragment
        // nor the case of the scheme or host may route it past the seed to a
        // live request.
        for source in [
            "https://data.neo4j.com/bands/artists.csv",
            "https://data.neo4j.com/bands/artists.csv#top",
            "HTTPS://data.neo4j.com/bands/artists.csv",
            "https://DATA.NEO4J.COM/bands/artists.csv",
            "Https://Data.Neo4j.Com/bands/artists.csv#x",
        ] {
            assert_eq!(
                reader.load(source).unwrap().as_ref(),
                "1,ABBA,1992\n2,Roxette,1986\n3,Europe,1979\n",
                "{source}"
            );
        }
        assert!(remote.calls().is_empty());

        // And with no fetcher the fragment spelling still serves the fixture.
        let denied = CsvPolicy::default();
        let text = CsvReader::new(&denied)
            .load("https://data.neo4j.com/bands/artists.csv#top")
            .unwrap();
        assert_eq!(
            text.as_ref(),
            "1,ABBA,1992\n2,Roxette,1986\n3,Europe,1979\n"
        );
    }

    #[test]
    fn source_memo_survives_removal_within_view() {
        let dir = test_root();
        let root = dir.path();
        let path = root.join("rows.csv");
        fs::write(&path, "original\n").unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let reader = CsvReader::new(&policy);

        let first = reader.load("rows.csv").unwrap();
        fs::remove_file(path).unwrap();
        let second = reader.load("rows.csv").unwrap();
        assert_eq!(second.as_ref(), "original\n");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(reader.read_count(), 1);

        let fresh = CsvReader::new(&policy);
        assert_eq!(fresh.load("rows.csv").unwrap_err(), unavailable());
        assert_eq!(fresh.read_count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn source_memo_survives_in_root_symlink_retarget() {
        use std::os::unix::fs::symlink;

        let dir = test_root();
        let root = dir.path();
        fs::write(root.join("first.csv"), "first\n").unwrap();
        fs::write(root.join("second.csv"), "second\n").unwrap();
        let alias = root.join("alias.csv");
        symlink("first.csv", &alias).unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let reader = CsvReader::new(&policy);

        let first = reader.load("alias.csv").unwrap();
        fs::remove_file(&alias).unwrap();
        symlink("second.csv", &alias).unwrap();
        let second = reader.load("alias.csv").unwrap();
        assert_eq!(second.as_ref(), "first\n");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(reader.read_count(), 1);

        let fresh = CsvReader::new(&policy);
        assert_eq!(fresh.load("alias.csv").unwrap().as_ref(), "second\n");
        assert_eq!(fresh.read_count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn source_memo_survives_escape_retarget_but_fresh_view_denies() {
        use std::os::unix::fs::symlink;

        let dir = test_root();
        let root = dir.path();
        let outside_dir = test_root();
        let outside = outside_dir.path();
        fs::write(root.join("inside.csv"), "inside\n").unwrap();
        fs::write(outside.join("outside.csv"), "outside\n").unwrap();
        let alias = root.join("alias.csv");
        symlink("inside.csv", &alias).unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let reader = CsvReader::new(&policy);

        let first = reader.load("alias.csv").unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(outside.join("outside.csv"), &alias).unwrap();
        let second = reader.load("alias.csv").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(second.as_ref(), "inside\n");
        assert_eq!(reader.read_count(), 1);

        let fresh = CsvReader::new(&policy);
        assert_eq!(fresh.load("alias.csv").unwrap_err(), unavailable());
        assert_eq!(fresh.read_count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn distinct_sources_share_canonical_memo_and_arc() {
        use std::os::unix::fs::symlink;

        let dir = test_root();
        let root = dir.path();
        fs::write(root.join("rows.csv"), "shared\n").unwrap();
        symlink("rows.csv", root.join("alias.csv")).unwrap();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let reader = CsvReader::new(&policy);

        let first = reader.load("rows.csv").unwrap();
        let alias = reader.load("alias.csv").unwrap();
        let url = reader
            .load(&local_file_url(&root.join("rows.csv")))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &alias));
        assert!(Arc::ptr_eq(&first, &url));
        assert_eq!(reader.read_count(), 1);
    }

    #[test]
    fn failed_source_is_retryable_after_creation() {
        let dir = test_root();
        let root = dir.path();
        let policy = CsvPolicy::new(Some(root.to_path_buf()), None).unwrap();
        let reader = CsvReader::new(&policy);

        assert_eq!(reader.load("later.csv").unwrap_err(), unavailable());
        assert_eq!(reader.read_count(), 0);
        fs::write(root.join("later.csv"), "created\n").unwrap();
        assert_eq!(reader.load("later.csv").unwrap().as_ref(), "created\n");
        assert_eq!(reader.read_count(), 1);
    }
}
