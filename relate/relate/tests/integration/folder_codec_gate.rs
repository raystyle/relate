//! The folder commit gate (ADR-0837 §1): a codec that refuses at commit
//! judges the writes pending since the last checkpoint — never the whole
//! folder — and reads only the files it names; a total or
//! checkpoint-refusing codec commits unchecked. An in-process codec keeps
//! one person per `<name>.person` file, keyed by its path.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relate::folder_codec::{
    CheckAnswer, CodecError, CodecErrorKind, CodecGraph, CodecInfo, CodecNode, CodecOntology,
    CodecState, DecodeInput, Decoded, EncodeInput, EncodeNode, Encoded, FolderCodec,
    FolderCodecError, FolderFile, FolderPatch, GraphDelta, NodeKey, RefusalPoint,
};
use relate::{Database, Error, Heartbeat, OpenOptions, RedoOp};
use relate_model::CypherValue;

/// What the codec was asked: every check's paths, files and delta node
/// ids, and how many encodes ran.
#[derive(Debug, Default)]
struct Calls {
    checks: Vec<(Vec<String>, Vec<String>, Vec<i64>)>,
    encodes: usize,
}

#[derive(Debug)]
struct People {
    info: CodecInfo,
    calls: Mutex<Calls>,
    /// How long the next check sleeps, holding the store's turn.
    stall: Mutex<Option<Duration>>,
    /// Set once a stalled check started.
    stalled: AtomicBool,
}

impl People {
    fn new(refusal: RefusalPoint) -> Arc<Self> {
        Arc::new(Self {
            info: CodecInfo {
                refusal_point: refusal,
                ..CodecInfo::new("people", "0.1.0")
            },
            calls: Mutex::default(),
            stall: Mutex::default(),
            stalled: AtomicBool::new(false),
        })
    }

    /// Stall the next check for `period`.
    fn stall_next_check(&self, period: Duration) {
        *self.stall.lock().unwrap() = Some(period);
    }

    /// Wait until a stalled check started.
    fn wait_stalled(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.stalled.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "the stalled check started");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn checks(&self) -> Vec<(Vec<String>, Vec<String>, Vec<i64>)> {
        self.calls.lock().unwrap().checks.clone()
    }

    fn encodes(&self) -> usize {
        self.calls.lock().unwrap().encodes
    }
}

fn unsupported(message: String) -> FolderCodecError {
    CodecError::unsupported(message).into()
}

/// The file a person lives in: `<name>.person`.
fn path_of(node: &EncodeNode) -> Result<String, FolderCodecError> {
    match node.props.get("name") {
        Some(CypherValue::Str(name)) if !name.is_empty() && !name.contains('/') => {
            Ok(format!("{name}.person"))
        }
        _ => Err(unsupported(format!(
            "person {} needs a plain string name",
            node.id
        ))),
    }
}

fn shared_name(path: &str) -> FolderCodecError {
    unsupported(format!("two people share the file '{path}'"))
}

impl FolderCodec for People {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn select(
        &self,
        paths: &[String],
        _: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        Ok(paths
            .iter()
            .filter(|path| path.ends_with(".person"))
            .cloned()
            .collect())
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let files = input.files;
        let nodes = files
            .iter()
            .map(|file| CodecNode {
                key: file.path.clone(),
                labels: vec!["Person".to_string()],
                props: [(
                    "name".to_string(),
                    CypherValue::Str(file.path.trim_end_matches(".person").to_string()),
                )]
                .into_iter()
                .collect(),
            })
            .collect();
        Ok(Decoded {
            graph: CodecGraph {
                nodes,
                rels: Vec::new(),
            },
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        let (files, graph) = (input.files, input.graph);
        self.calls.lock().unwrap().encodes += 1;
        let mut patch = FolderPatch::default();
        let mut placed = BTreeSet::new();
        for node in &graph.nodes {
            let path = path_of(node)?;
            if !placed.insert(path.clone()) {
                return Err(shared_name(&path));
            }
            if node.key.as_deref() != Some(path.as_str()) {
                patch.keys.push(NodeKey {
                    id: node.id,
                    key: path.clone(),
                });
            }
            if !files.iter().any(|file| file.path == path) {
                patch.writes.push(FolderFile {
                    path,
                    bytes: Vec::new(),
                });
            }
        }
        patch.deletes = files
            .iter()
            .filter(|file| !placed.contains(&file.path))
            .map(|file| file.path.clone())
            .collect();
        Ok(Encoded {
            patch,
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        let stall = self.stall.lock().unwrap().take();
        if let Some(period) = stall {
            self.stalled.store(true, Ordering::Release);
            std::thread::sleep(period);
        }
        self.calls.lock().unwrap().checks.push((
            paths.to_vec(),
            files.iter().map(|file| file.path.clone()).collect(),
            delta.nodes.iter().map(|node| node.id).collect(),
        ));
        let mut placed = BTreeMap::new();
        for node in &delta.nodes {
            let path = path_of(node)?;
            if placed.insert(path.clone(), node.id).is_some() {
                return Err(shared_name(&path));
            }
        }
        let owned: BTreeSet<&str> = delta
            .nodes
            .iter()
            .filter_map(|node| node.key.as_deref())
            .chain(delta.deleted.iter().map(|node| node.key.as_str()))
            .collect();
        let unowned: Vec<String> = placed
            .into_keys()
            .filter(|path| !owned.contains(path.as_str()))
            .collect();
        if paths.is_empty() && !unowned.is_empty() {
            return Ok(CheckAnswer::Need(unowned));
        }
        match files.iter().find(|file| unowned.contains(&file.path)) {
            Some(file) => Err(shared_name(&file.path)),
            None => Ok(CheckAnswer::Admit),
        }
    }
}

fn opts(codec: &Arc<People>) -> OpenOptions {
    OpenOptions {
        checkpoint_interval: Some(Duration::ZERO),
        folder_codec: Some(Arc::clone(codec) as Arc<dyn FolderCodec>),
        ..OpenOptions::default()
    }
}

fn seed(dir: &Path, names: impl IntoIterator<Item = String>) {
    for name in names {
        std::fs::write(dir.join(format!("{name}.person")), "").unwrap();
    }
}

fn shared_file(err: Error, path: &str) {
    match &err {
        Error::CodecRefused { codec, error } => {
            assert_eq!(codec, "people");
            assert_eq!(error.kind, CodecErrorKind::Unsupported);
            assert_eq!(error.message, format!("two people share the file '{path}'"));
        }
        other => panic!("a typed codec refusal, got {other:?}"),
    }
}

#[test]
fn a_collision_split_across_two_commits_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'zed'})").unwrap();
    shared_file(
        conn.query("CREATE (:Person {name: 'zed'})").unwrap_err(),
        "zed.person",
    );
    let (_, _, delta) = codec.checks().pop().unwrap();
    assert_eq!(delta.len(), 2, "the first commit's node is still pending");
    assert_eq!(codec.encodes(), 0, "no commit encodes the folder");
}

#[test]
fn need_reads_only_the_files_the_codec_names() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada", "bob", "cy"].map(String::from));
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'eve'})").unwrap();
    let checks = codec.checks();
    assert_eq!(
        checks
            .iter()
            .map(|(paths, files, _)| (paths.clone(), files.clone()))
            .collect::<Vec<_>>(),
        [(vec![], vec![]), (vec!["eve.person".to_string()], vec![]),],
        "the named path is absent, so no file comes back"
    );

    std::fs::write(dir.path().join("bob.person"), "edited").unwrap();
    shared_file(
        conn.query("CREATE (:Person {name: 'ada'})").unwrap_err(),
        "ada.person",
    );
    let (paths, files, _) = codec.checks().pop().unwrap();
    assert_eq!(paths, ["ada.person", "eve.person"]);
    assert_eq!(
        files,
        ["ada.person"],
        "only the named file the folder holds is read"
    );

    std::fs::write(dir.path().join("cy.person"), "edited").unwrap();
    let err = conn.query("CREATE (:Person {name: 'cy'})").unwrap_err();
    assert!(
        err.to_string().contains(
            "folder codec 'people': the folder changed on disk while the database was open"
        ),
        "a named file is guarded: {err}"
    );
}

#[test]
fn the_pending_writes_survive_a_reopen_through_wal_replay() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let uri = relate_test_support::uri(dir.path());
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(uri, opts(&codec)).unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Person {name: 'zed'})")
        .unwrap();
    db.leak_without_checkpoint();

    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(uri, opts(&codec)).unwrap();
    shared_file(
        db.connect()
            .unwrap()
            .query("CREATE (:Person {name: 'zed'})")
            .unwrap_err(),
        "zed.person",
    );
}

#[test]
fn a_checkpoint_prunes_the_pending_writes_it_covers() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'zed'})").unwrap();
    db.checkpoint().unwrap();
    assert!(dir.path().join("zed.person").is_file());
    conn.query("CREATE (:Person {name: 'lin'})").unwrap();
    let (_, _, delta) = codec.checks().pop().unwrap();
    assert_eq!(delta.len(), 1, "the checkpointed node is no longer pending");
    shared_file(
        conn.query("CREATE (:Person {name: 'zed'})").unwrap_err(),
        "zed.person",
    );
}

#[test]
fn a_total_codec_commits_unchecked_and_keeps_pipelined_batches() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Total);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin_write_batch();
    conn.query("CREATE (:Person {name: 'eve'})").unwrap();
    conn.query("CREATE (:Person {name: 'lin'})").unwrap();
    assert!(
        conn.commit_write_batch().unwrap().is_some(),
        "the batch opened and commits once"
    );
    assert!(codec.checks().is_empty(), "no commit is checked");
    db.checkpoint().unwrap();
    assert!(dir.path().join("lin.person").is_file());
}

#[test]
fn a_checkpoint_codec_refuses_only_at_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Checkpoint);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'ada'})").unwrap();
    assert!(codec.checks().is_empty(), "no commit is checked");
    shared_file(db.checkpoint().unwrap_err(), "ada.person");
    drop(conn);
    db.leak_without_checkpoint();
}

/// The best of three timings of `commits` autocommit creates on a folder
/// of `files` people.
fn commit_time(files: usize, commits: usize) -> Duration {
    (0..3)
        .map(|_| {
            let dir = tempfile::tempdir().unwrap();
            seed(dir.path(), (0..files).map(|i| format!("p{i}")));
            let codec = People::new(RefusalPoint::Commit);
            let db =
                Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
            let mut conn = db.connect().unwrap();
            let started = Instant::now();
            for i in 0..commits {
                conn.query(&format!("CREATE (:Person {{name: 'new{i}'}})"))
                    .unwrap();
            }
            let elapsed = started.elapsed();
            assert_eq!(codec.encodes(), 0, "no commit encodes the folder");
            assert!(
                codec.checks().iter().all(|(_, files, _)| files.is_empty()),
                "no commit reads a folder file"
            );
            db.leak_without_checkpoint();
            elapsed
        })
        .min()
        .unwrap()
}

#[test]
fn per_commit_cost_does_not_scale_with_the_folder() {
    let small = commit_time(20, 60);
    let large = commit_time(2_000, 60);
    assert!(
        large < small * 3,
        "60 commits took {large:?} on 2000 files against {small:?} on 20"
    );
}

/// Commit `name` from another connection while its check stalls for
/// `period`, holding the store's turn, and run `waiter` once it does.
fn while_the_turn_is_held<T>(
    db: &Database,
    codec: &People,
    period: Duration,
    waiter: impl FnOnce() -> T,
) -> T {
    codec.stall_next_check(period);
    std::thread::scope(|scope| {
        let holder = scope.spawn(|| {
            db.connect()
                .unwrap()
                .query("CREATE (:Person {name: 'holder'})")
                .map(drop)
        });
        codec.wait_stalled();
        let out = waiter();
        holder.join().unwrap().unwrap();
        out
    })
}

#[test]
fn a_heartbeat_commit_ticks_while_its_gate_waits_for_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin().unwrap();
    conn.query("CREATE (:Person {name: 'eve'})").unwrap();
    let mut ticks = 0u32;
    let committed = while_the_turn_is_held(&db, &codec, Duration::from_millis(400), || {
        let mut tick = || ticks += 1;
        let heartbeat = Heartbeat::every(Duration::from_millis(10), &mut tick).unwrap();
        conn.commit_with_heartbeat(heartbeat)
    });
    // The holder's commit landed past the transaction's snapshot while it
    // waited: the gate answers the retryable conflict.
    assert!(matches!(committed, Err(Error::Conflict)), "{committed:?}");
    assert!(ticks > 0, "the gate's wait runs under the heartbeat");
}

#[test]
fn a_commit_waiting_for_the_turn_stops_on_its_statement_deadline() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.set_statement_timeout(Some(Duration::from_millis(100)));
    conn.begin().unwrap();
    conn.query("CREATE (:Person {name: 'eve'})").unwrap();
    let err = while_the_turn_is_held(&db, &codec, Duration::from_millis(600), || {
        conn.commit().unwrap_err()
    });
    assert!(matches!(err, Error::TimedOut { .. }), "{err:?}");
    assert!(!conn.in_transaction(), "the timed-out commit ended it");
}

fn person(id: i64) -> RedoOp {
    RedoOp::CreateNode {
        id,
        labels: Arc::new(vec!["Person".into()]),
        properties: relate_core::PropertyMap::share(BTreeMap::from([(
            "name".to_string(),
            relate_core::Value::String("rep".into()),
        )])),
    }
}

#[test]
fn a_replicated_record_applies_unchecked_and_joins_the_pending_writes() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    db.apply_replicated(7, vec![person(100)]).unwrap();
    assert!(codec.checks().is_empty(), "its source admitted the record");
    shared_file(
        db.connect()
            .unwrap()
            .query("CREATE (:Person {name: 'rep'})")
            .unwrap_err(),
        "rep.person",
    );
    let (_, _, delta) = codec.checks().pop().unwrap();
    assert!(delta.contains(&100), "the replicated node is pending");
}

#[test]
fn a_commit_past_the_pending_bound_asks_for_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(codec.encodes(), 0, "nothing has checkpointed yet");
    conn.query("UNWIND range(1, 1100) AS i CREATE (:Person {name: 'p' + toString(i)})")
        .unwrap();
    // The checkpoint the commit asked for runs in the background. Wait for
    // it to begin encoding without committing meanwhile (a commit's check
    // re-sends the whole pending set, so polling with commits slows the
    // very checkpoint being waited on); the deadline only bounds a hang.
    let deadline = Instant::now() + Duration::from_secs(120);
    while codec.encodes() == 0 {
        assert!(
            Instant::now() < deadline,
            "the commit past the bound never scheduled a checkpoint"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // `checkpoint` waits out the one in flight, so the folder is settled
    // when it returns.
    db.checkpoint().unwrap();
    assert!(dir.path().join("p1100.person").is_file());
}

#[test]
fn a_check_charges_the_pending_writes_it_reads_to_the_workspace_budget() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let options = OpenOptions {
        concurrent_logical_workspace_limit: Some(8 << 20),
        ..opts(&codec)
    };
    let db = Database::open_with(relate_test_support::uri(dir.path()), options).unwrap();
    let mut conn = db.connect().unwrap();
    let create = |conn: &mut relate::Connection, i: usize| {
        conn.query(&format!(
            "CREATE (:Person {{name: 'big{i}', blob: '{}'}})",
            "x".repeat(256 << 10)
        ))
    };
    // Each commit writes one node of a constant size; its check reads
    // every node pending since the checkpoint, so the charge grows with
    // the pending set until the budget refuses it.
    let (refused, err) = (0..64)
        .find_map(|i| create(&mut conn, i).err().map(|err| (i, err)))
        .expect("the growing check crosses the budget");
    assert!(refused > 1, "a lone commit fits the budget");
    assert!(
        matches!(
            err,
            Error::ResourceLimit {
                retryable: true,
                ..
            }
        ),
        "a retryable workspace refusal: {err:?}"
    );
    db.checkpoint().unwrap();
    create(&mut conn, 1001).expect("the checkpoint pruned what the check reads");
}

/// ADR-0837, ADR-0440: a follower's folder record stays at its own load
/// while the writer checkpoints; promoted, it reads the folder as the
/// last checkpoint left it — the writer's new file is a known file of
/// the store, and the nodes that checkpoint covers are no longer pending.
#[test]
fn a_promoted_follower_checks_against_the_last_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let uri = relate_test_support::uri(dir.path());
    let codec = People::new(RefusalPoint::Commit);
    let writer = Database::open_with(uri, opts(&codec)).unwrap();
    let follower = Database::open_with(
        uri,
        OpenOptions {
            mode: relate::OpenMode::Follow,
            ..opts(&codec)
        },
    )
    .unwrap();
    writer
        .connect()
        .unwrap()
        .query("CREATE (:Person {name: 'zed'})")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let count = || {
        follower
            .connect()
            .unwrap()
            .query("MATCH (p:Person {name: 'zed'}) RETURN count(p) AS n")
            .unwrap()
            .rows
    };
    while count() != [[relate::Value::Int(1)]] {
        assert!(Instant::now() < deadline, "the follower applied the commit");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The follower was caught up, so the checkpoint reloads nothing: its
    // record still holds its own load.
    writer.checkpoint().unwrap();
    assert!(dir.path().join("zed.person").is_file());
    writer.leak_without_checkpoint();
    follower.promote().unwrap();

    let mut conn = follower.connect().unwrap();
    conn.query("CREATE (:Person {name: 'eve'})")
        .expect("the checkpointed node is neither pending nor an unread file");
    let (_, _, delta) = codec.checks().pop().unwrap();
    assert_eq!(delta.len(), 1, "only the new commit's node is pending");
    shared_file(
        conn.query("CREATE (:Person {name: 'zed'})").unwrap_err(),
        "zed.person",
    );
    follower.checkpoint().unwrap();
    assert!(dir.path().join("eve.person").is_file());
}

/// ADR-0837 §1: a commit that writes no node or relationship — a schema
/// op — has nothing for the codec to judge: it commits without a check,
/// whatever is pending.
#[test]
fn a_commit_writing_no_element_is_not_checked() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), ["ada".to_string()]);
    let codec = People::new(RefusalPoint::Commit);
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts(&codec)).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'zed'})").unwrap();
    let checked = codec.checks().len();
    conn.query("CREATE INDEX person_name FOR (p:Person) ON (p.name)")
        .unwrap();
    assert_eq!(codec.checks().len(), checked, "the index op is not checked");
    conn.query("CREATE (:Person {name: 'eve'})").unwrap();
    let (_, _, delta) = codec.checks().pop().unwrap();
    assert_eq!(delta.len(), 2, "the pending writes are as they were");
}
