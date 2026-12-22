//! Golden-store compatibility fixtures (ADR-0114 §3).
//!
//! `testdata/stores/` holds one versioned set per generating release
//! (`v0.8.0`, `v0.16.0`, …): a Parquet Native directory, a JSON Native
//! directory, and a single-file `.cl` bundle, each with a checkpoint plus a
//! WAL tail. The golden tests below open every committed set: they copy a
//! fixture into a temporary directory (a fixture is never opened in place),
//! open it, assert its exact contents through Cypher, checkpoint, verify
//! the format markers survived, and reopen to assert the same contents
//! again.
//!
//! The ignored [`write_golden_stores`] generator wrote the `v0.8.0` set
//! once, from tag `v0.8.0`; a set is never regenerated in place, so a later
//! release adds a new set next to it. See `testdata/stores/README.md`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use relate::{Connection, Database, OpenOptions, Value};
use relate_storage::{
    is_bundle_path, read_to_vec, SnapshotCodecKind, Vfs, LEGACY_LOCK_MARKER, LEGACY_ROOT_ROLE,
    LEGACY_WAL_ROLE, LOCK_MARKER, MAGIC, ROOT_ROLE, WAL_ROLE,
};
use relate_test_support::copy_dir_all;
use relate_test_support::vfs_walk::walk_vfs;

use common::store::store_vfs;

/// Committed before the generator's checkpoint: the schema, the databases,
/// and the base graph every golden store shares.
///
/// The `CREATE DATABASE` entries ran under pre-ADR-0116 theater semantics
/// at the generating tag; a current binary ignores their `PutDatabase`
/// rows on load (ADR-0116 §8), so this generator must not be re-run with
/// a current binary -- a new set comes from a new tag instead.
const PRE_CHECKPOINT: &[&str] = &[
    "CREATE INDEX person_name FOR (n:Person) ON (n.name)",
    "CREATE VECTOR INDEX person_embedding FOR (n:Person) ON (n.embedding) \
     OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'cosine'}}",
    "CREATE FULLTEXT INDEX person_bio FOR (n:Person) ON EACH [n.bio]",
    "CREATE CONSTRAINT person_email_unique FOR (n:Person) REQUIRE n.email IS UNIQUE",
    "CREATE CONSTRAINT person_name_exists FOR (n:Person) REQUIRE n.name IS NOT NULL",
    "CREATE DATABASE analytics",
    "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 5",
    "CREATE (n:Person:Scientist {name: 'Ada', email: 'ada@example.com', \
     born: date('1815-12-10'), age: 36, score: 9.5, active: true, \
     tags: ['math', 'computing'], meeting: datetime('1815-12-10T08:00:00+01:00'), \
     tenure: duration('P1Y2M'), alarm: localtime('07:30:00'), \
     home: point({x: 1.5, y: -2.25}), bio: 'first programmer', \
     embedding: vector([0.5, 0.25, 1.0], 3, FLOAT32)})",
    "CREATE (n:Person {name: 'Charles', email: 'charles@example.com', \
     born: date('1791-12-26'), age: 44, score: 8.25, active: false, \
     tags: ['engines'], bio: 'difference engine', \
     embedding: vector([0.1, 0.9, 0.0], 3, FLOAT32)})",
    "MATCH (a:Person {name: 'Ada'}), (c:Person {name: 'Charles'}) \
     CREATE (a)-[r:KNOWS {since: 1833, weight: 0.75}]->(c)",
];

/// Committed after the checkpoint: the WAL tail. Together these cover the
/// record kinds a later format reader must still decode.
const WAL_TAIL: &[&str] = &[
    "CREATE DATABASE staging",
    "CREATE INDEX tail_scratch FOR (n:Scratch) ON (n.k)",
    "DROP INDEX tail_scratch",
    "CREATE (t:Tail {x: 1, y: 2})",
    "MATCH (t:Tail) SET t.z = 3",
    "MATCH (t:Tail) REMOVE t.y",
    "MATCH (t:Tail) SET t:Extra:Marked",
    "MATCH (t:Tail) REMOVE t:Marked",
    "MATCH (t:Tail) CREATE (t)-[r:LINK {w: 1}]->(t)",
    "MATCH ()-[r:LINK]->() SET r.w = 2",
    "MATCH ()-[r:LINK]->() DELETE r",
    "MATCH (t:Tail) DELETE t",
];

/// Every committed versioned set, oldest first (the shared list).
const SETS: &[&str] = relate_test_support::GOLDEN_STORE_SETS;

/// One fixture store: a subdirectory (or file) of a versioned set. The store
/// kind is derived from the path — a `.cl` subpath is a single-file bundle,
/// a subdirectory a Native directory store.
struct GoldenStore {
    /// Versioned set directory below `testdata/stores/`.
    set: &'static str,
    /// Path below the versioned set directory.
    subpath: &'static str,
    /// Snapshot codec the store was written with.
    codec: SnapshotCodecKind,
}

impl GoldenStore {
    /// The committed fixture (never opened in place).
    fn fixture(&self) -> PathBuf {
        relate_test_support::golden_store(self.set, self.subpath)
    }

    /// Whether a read-only open serves the store (ADR-0136): the pre-rename
    /// directory fixtures still carry the legacy lock markers, so a
    /// read-only open refuses them until one writable open adopts the
    /// spelling (ADR-0738) — a refusal writes nothing, which the read-only
    /// pin's byte comparison still holds — while a bundle carries no
    /// markers and opens.
    fn opens_read_only(&self) -> bool {
        is_bundle_path(Path::new(self.subpath))
    }
}

/// Every committed fixture store, each set's stores in one list — the one
/// table the roundtrip tests and the read-only pin both derive from, so the
/// (subpath, codec) pairing is stated once. The Parquet layouts exist only
/// with the `parquet` feature.
fn golden_stores() -> Vec<GoldenStore> {
    let layouts = [
        ("json", SnapshotCodecKind::Json),
        #[cfg(feature = "parquet")]
        ("parquet", SnapshotCodecKind::Parquet),
        #[cfg(feature = "parquet")]
        ("graph.cl", SnapshotCodecKind::Parquet),
    ];
    stores_of(&layouts)
}

/// `stores` of every set, oldest set first.
fn stores_of(stores: &[(&'static str, SnapshotCodecKind)]) -> Vec<GoldenStore> {
    SETS.iter()
        .flat_map(|&set| {
            stores.iter().map(move |&(subpath, codec)| GoldenStore {
                set,
                subpath,
                codec,
            })
        })
        .collect()
}

/// The fixture stores at `subpath`, one per set.
fn golden_at(subpath: &'static str) -> Vec<GoldenStore> {
    let stores: Vec<GoldenStore> = golden_stores()
        .into_iter()
        .filter(|store| store.subpath == subpath)
        .collect();
    assert!(!stores.is_empty(), "no golden store at {subpath}");
    stores
}

/// Write one versioned set into `$RELATE_GOLDEN_STORES_OUT`. Run from
/// a detached worktree at the generating tag, never against a tree with
/// unrelated edits, and never into a directory that already holds a set:
///
/// The statement lists below are the `v0.8.0` set's, including its
/// pre-ADR-0116 `CREATE DATABASE` theater rows, which a later binary
/// rejects (ADR-0116 §1); a set from a later tag takes that tag's own
/// statement list. `testdata/stores/README.md` records each set's recipe.
///
/// ```sh
/// RELATE_GOLDEN_STORES_OUT=<repo>/testdata/stores/vX.Y.Z \
///   cargo test -p relate --test golden_stores write_golden_stores \
///   -- --ignored --exact --nocapture
/// ```
#[test]
#[ignore = "fixture generator; needs RELATE_GOLDEN_STORES_OUT"]
fn write_golden_stores() {
    let out = std::env::var("RELATE_GOLDEN_STORES_OUT")
        .expect("RELATE_GOLDEN_STORES_OUT must name the output directory");
    let root = Path::new(&out);
    if root.exists() && root.read_dir().unwrap().next().is_some() {
        panic!("{out} is not empty; a golden set is never regenerated in place");
    }
    std::fs::create_dir_all(root).unwrap();
    #[cfg(feature = "parquet")]
    write_store(&root.join("parquet"), Some(SnapshotCodecKind::Parquet));
    write_store(&root.join("json"), Some(SnapshotCodecKind::Json));
    #[cfg(feature = "parquet")]
    write_store(&root.join("graph.cl"), None);
}

/// Write one store: schema + base graph, a checkpoint, then the WAL tail,
/// and drop without checkpointing so the tail stays WAL-only.
fn write_store(path: &Path, codec: Option<SnapshotCodecKind>) {
    let db = Database::open_with(
        path.to_str().unwrap(),
        OpenOptions {
            checkpoint_interval: Some(Duration::ZERO),
            snapshot_codec: codec,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    for query in PRE_CHECKPOINT {
        conn.query(query).unwrap();
    }
    db.checkpoint().unwrap();
    for query in WAL_TAIL {
        conn.query(query).unwrap();
    }
    drop(conn);
    db.leak_without_checkpoint();
}

#[cfg(feature = "parquet")]
#[test]
fn golden_store_parquet_directory_opens_checkpoints_and_reopens() {
    for store in golden_at("parquet") {
        run_golden(&store);
    }
}

#[test]
fn golden_store_json_directory_opens_checkpoints_and_reopens() {
    for store in golden_at("json") {
        run_golden(&store);
    }
}

#[cfg(feature = "parquet")]
#[test]
fn golden_store_graph_bundle_opens_checkpoints_and_reopens() {
    for store in golden_at("graph.cl") {
        run_golden(&store);
    }
}

/// A read-only open never rewrites a store, whatever format it was
/// written in (ADR-0127 §7, ADR-0136): every committed fixture — each
/// with a checkpoint, a WAL tail and an older format marker — is opened
/// read-only, queried and closed, and its bytes (manifest, shards, WAL
/// segments, or the whole `.cl` file) are identical afterwards. Every
/// surface (CLI `--read-only`, Python `read_only=True`, the C ABI's
/// `relate_database_open_read_only`, WASM, `serve`) opens through
/// `OpenMode::ReadOnly`, so this is the one pin they share.
#[test]
fn a_read_only_open_of_every_golden_store_leaves_its_bytes_identical() {
    for store in golden_stores() {
        let (set, subpath) = (store.set, store.subpath);
        let tmp = tempfile::tempdir().unwrap();
        let working = tmp.path().join(subpath);
        copy_fixture(&store.fixture(), &working);
        let before = store_file_bytes(&working);
        let opened = Database::open_with(
            working.to_str().unwrap(),
            OpenOptions {
                snapshot_codec: Some(store.codec),
                ..OpenOptions::with_mode(relate::OpenMode::ReadOnly)
            },
        );
        match (opened, store.opens_read_only()) {
            (Ok(db), true) => {
                let mut conn = db.connect().unwrap();
                conn.query("MATCH (n) RETURN count(n) AS n").unwrap();
            }
            (Err(relate::Error::Storage(_)), false) => {}
            (opened, opens) => panic!(
                "{set}/{subpath}: a read-only open {} serve the store, got {:?}",
                if opens { "must" } else { "must not" },
                opened.map(|_| ())
            ),
        }
        assert_eq!(
            store_file_bytes(&working),
            before,
            "{set}/{subpath}: a read-only open changed the store"
        );
    }
}

/// A directory store whose `manifest.json` is gone while its snapshot parts
/// remain is damaged, never empty: a writable open refuses it and deletes
/// nothing, so the next open can still be repaired by restoring the manifest.
/// The synthetic case lives with the snapshot loader; this applies the same
/// input to every committed Parquet directory store
/// (the JSON codec's directory is one `graph.json` that loads without one).
#[cfg(feature = "parquet")]
#[test]
fn a_golden_directory_store_without_its_manifest_is_refused_and_kept() {
    for store in golden_at("parquet") {
        let fixture = store.fixture();
        let (set, subpath) = (store.set, store.subpath);
        assert!(
            fixture.join("manifest.json").is_file(),
            "{set}/{subpath}: a Parquet directory fixture carries its manifest"
        );
        let tmp = tempfile::tempdir().unwrap();
        let working = tmp.path().join(subpath);
        copy_fixture(&fixture, &working);
        std::fs::remove_file(working.join("manifest.json")).unwrap();
        // Only the data files are compared: lock markers and the derived
        // schema mirror are adopted or rewritten by any open (ADR-0738).
        let data = |files: BTreeMap<String, Vec<u8>>| {
            files
                .into_iter()
                .filter(|(path, _)| {
                    path.starts_with("nodes/")
                        || path.starts_with("relationships/")
                        || (path.starts_with("wal/") && path.ends_with(".log"))
                })
                .collect::<BTreeMap<_, _>>()
        };
        let before = data(store_file_bytes(&working));
        assert!(
            !before.is_empty(),
            "{set}/{subpath}: no data files to compare"
        );
        let opened = Database::open_with(
            working.to_str().unwrap(),
            OpenOptions {
                snapshot_codec: Some(store.codec),
                ..OpenOptions::default()
            },
        );
        assert!(
            matches!(opened, Err(relate::Error::Storage(_))),
            "{set}/{subpath}: a writable open of parts without a manifest must refuse, got {:?}",
            opened.map(|_| ())
        );
        assert_eq!(
            data(store_file_bytes(&working)),
            before,
            "{set}/{subpath}: the refused open changed the store"
        );
    }
}

fn run_golden(store: &GoldenStore) {
    let fixture = store.fixture();
    assert!(
        fixture.exists(),
        "fixture {} is missing; see testdata/stores/README.md for its generating release",
        fixture.display()
    );
    let tmp = tempfile::tempdir().unwrap();
    let working = tmp.path().join(store.subpath);
    copy_fixture(&fixture, &working);

    assert_legacy_markers(&working);
    assert_fixture_wal_tail(&working);

    {
        let db = Database::open(working.to_str().unwrap()).unwrap();
        let mut conn = db.connect().unwrap();
        assert_contents(&mut conn);
        db.checkpoint().unwrap();
    }

    assert_adopted_markers(&working);

    // LABS-132: re-checkpointing a golden store is byte-stable.
    assert_recheckpoint_byte_stable(&working, store);

    assert_upgraded_format(&working, store, &fixture);

    let db = Database::open(working.to_str().unwrap()).unwrap();
    let mut conn = db.connect().unwrap();
    assert_contents(&mut conn);
}

/// The frozen fixtures keep their historical bytes: a Native directory
/// carries the pre-rename lock markers and no stray `*.tmp` file (a bundle
/// carries no markers at all).
fn assert_legacy_markers(working: &Path) {
    // A bundle locks the host file itself; only a Native directory carries
    // marker files. The frozen fixtures keep their historical bytes —
    // the pre-rename marker spelling and role bytes (ADR-0738); the
    // first writable open below adopts them, pinned after the open.
    if !is_bundle_path(working) {
        assert_eq!(
            std::fs::read(working.join(LEGACY_LOCK_MARKER)).unwrap(),
            LEGACY_ROOT_ROLE
        );
        assert_eq!(
            std::fs::read(working.join("wal").join(LEGACY_LOCK_MARKER)).unwrap(),
            LEGACY_WAL_ROLE
        );
        let mut tmp_files = Vec::new();
        collect_tmp_files(working, &mut tmp_files);
        assert!(tmp_files.is_empty(), "stray *.tmp files: {tmp_files:?}");
    }
}

/// The untouched fixture copy carries a WAL tail of every record kind the
/// golden contents need, every segment still a pre-ADR-0735 `MDBWAL01`.
fn assert_fixture_wal_tail(working: &Path) {
    let vfs = store_vfs(working);
    let checkpoint_lsn = manifest_checkpoint_lsn(&*vfs);
    // The untouched fixture copy: every segment is a pre-ADR-0735 MDBWAL01.
    let scan = scan_wal(&*vfs, checkpoint_lsn, &[b"MDBWAL01"]);
    assert!(scan.segments > 0, "fixture must carry a WAL tail");
    assert!(
        scan.tail_records > 0,
        "fixture must carry records above checkpoint_lsn {checkpoint_lsn}"
    );
    for required in [
        "CreateNode",
        "CreateRel",
        "SetNodeProp",
        "RemoveNodeProp",
        "SetRelProp",
        "AddLabels",
        "RemoveLabels",
        "DeleteNode",
        "DeleteRel",
        "PutDatabase",
    ] {
        assert!(
            scan.tail_ops.contains(required),
            "WAL tail is missing a {required} record"
        );
    }
    assert!(
        [
            "CreateIndex",
            "DropIndex",
            "CreateConstraint",
            "DropConstraint"
        ]
        .iter()
        .any(|kind| scan.tail_ops.contains(*kind)),
        "WAL tail is missing an index/constraint record"
    );
}

/// ADR-0738: the first writable open adopted the frozen fixtures' legacy
/// markers — renamed in place, the typed roles retyped, nothing left at the
/// legacy spelling (a bundle carries none).
fn assert_adopted_markers(working: &Path) {
    if !is_bundle_path(working) {
        assert_eq!(std::fs::read(working.join(LOCK_MARKER)).unwrap(), ROOT_ROLE);
        assert_eq!(
            std::fs::read(working.join("wal").join(LOCK_MARKER)).unwrap(),
            WAL_ROLE
        );
        assert!(!working.join(LEGACY_LOCK_MARKER).exists());
        assert!(!working.join("wal").join(LEGACY_LOCK_MARKER).exists());
    }
}

/// The state after the first checkpoint: the wide encoding, no ontology
/// anywhere, only the fixed namespaces, and the WAL magics the open left.
fn assert_upgraded_format(working: &Path, store: &GoldenStore, fixture: &Path) {
    // The first checkpoint upgraded the legacy golden to the wide
    // encoding (ADR-0553) — one re-encode, then steady; the fixture's WAL
    // segment stays MDBWAL01 and new segments take the current magic.
    let vfs = store_vfs(working);
    let manifest = read_to_vec(&*vfs, "manifest.json").unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    // LABS-132: no ontology anywhere in a re-checkpointed golden store —
    // no `ontology_path` in the manifest, whichever codec wrote it (and,
    // for the JSON codec, no `ontology` field in graph.json below).
    assert!(
        manifest.get("ontology_path").is_none(),
        "{} manifest carries no ontology_path: {manifest}",
        store.set
    );
    // ADR-0116 §8: the checkpoint image carries only the fixed namespaces
    // (a v0.8.0 fixture's `analytics`/`staging` theater rows are dropped on
    // load).
    let theater = match store.codec {
        SnapshotCodecKind::Parquet => {
            assert_eq!(manifest["format_version"], 9);
            manifest["theater"].clone()
        }
        SnapshotCodecKind::Json => {
            let graph = read_to_vec(&*vfs, "graph.json").unwrap();
            let graph: serde_json::Value = serde_json::from_slice(&graph).unwrap();
            assert_eq!(graph["value_encoding"], 4);
            assert!(
                graph.get("ontology").is_none(),
                "{} graph.json carries no ontology field: {graph}",
                store.set
            );
            graph["theater"].clone()
        }
        // No golden fixture can exist for a codec that postdates it: the
        // markdown codec (ADR-0406) is new, so the versioned store
        // fixtures only ever enumerate Parquet and JSON.
        SnapshotCodecKind::Markdown
        | SnapshotCodecKind::Rkyv
        | SnapshotCodecKind::Vortex
        | SnapshotCodecKind::Folder => {
            unreachable!(
                "no versioned golden store can exist for a codec that postdates the fixtures; \
             fixtures are Parquet/JSON only"
            )
        }
    };
    // And no `ontology/` document objects in the store (the prefix family
    // exists only when a v4 manifest published one, ADR-0120 §5). The
    // absent case is spelled explicitly, so a listing failure fails the
    // assert instead of folding into the absent verdict.
    assert!(
        !vfs.exists("ontology").unwrap() || vfs.list_dir("ontology").unwrap().is_empty(),
        "{} holds ontology/ objects",
        fixture.display()
    );
    let mut names: Vec<String> = theater["databases"]
        .as_object()
        .expect("checkpoint theater carries a databases map")
        .keys()
        .cloned()
        .collect();
    names.sort();
    assert_eq!(names, ["neo4j", "system", "system_ontologies"]);
    // After the open: the fixture's own segment keeps MDBWAL01 (WAL segments
    // are never rewritten); a segment the open created carries the current
    // magic.
    let scan = scan_wal(&*vfs, u64::MAX, &[b"MDBWAL01", MAGIC]);
    assert!(scan.segments > 0);
    drop(vfs);
}

/// The exact graph and catalog every golden store holds after recovery:
/// the graph's counts/labels/property kinds, the catalog rows (defaults
/// included), and the fixed namespaces.
fn assert_contents(conn: &mut Connection) {
    assert_graph_contents(conn);
    assert_catalog_rows(conn);
    assert_fixed_namespaces(conn);
}

/// The graph itself: node/relationship counts, the WAL tail's absence,
/// label sets, and one equality predicate per property kind.
fn assert_graph_contents(conn: &mut Connection) {
    let r = conn.query("MATCH (n) RETURN count(n)").unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(2)]]);
    let r = conn.query("MATCH ()-[r]->() RETURN count(r)").unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    // The WAL tail created and deleted :Tail; nothing of it survives.
    let r = conn.query("MATCH (t:Tail) RETURN count(t)").unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(0)]]);

    // Label sets.
    let r = conn
        .query("MATCH (n:Person:Scientist) RETURN n.name")
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::String("Ada".into())]]);
    let r = conn
        .query("MATCH (n:Person) WHERE NOT n:Scientist RETURN n.name")
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::String("Charles".into())]]);

    // Every property kind, compared with an equality predicate.
    for query in [
        "MATCH (n:Person {name: 'Ada'}) RETURN n.name = 'Ada'",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.email = 'ada@example.com'",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.born = date('1815-12-10')",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.age = 36",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.score = 9.5",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.active = true",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.tags = ['math', 'computing']",
        "MATCH (n:Person {name: 'Ada'}) \
         RETURN n.meeting = datetime('1815-12-10T08:00:00+01:00')",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.tenure = duration('P1Y2M')",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.alarm = localtime('07:30:00')",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.home = point({x: 1.5, y: -2.25})",
        "MATCH (n:Person {name: 'Ada'}) RETURN n.bio = 'first programmer'",
        "MATCH (n:Person {name: 'Ada'}) \
         RETURN n.embedding = vector([0.5, 0.25, 1.0], 3, FLOAT32)",
        "MATCH (n:Person {name: 'Charles'}) RETURN n.born = date('1791-12-26')",
        "MATCH (n:Person {name: 'Charles'}) RETURN n.active = false",
        "MATCH (n:Person {name: 'Charles'}) RETURN n.tags = ['engines']",
        "MATCH (n:Person {name: 'Charles'}) \
         RETURN n.embedding = vector([0.1, 0.9, 0.0], 3, FLOAT32)",
        "MATCH ()-[r:KNOWS]->() RETURN r.since = 1833 AND r.weight = 0.75",
    ] {
        let r = conn.query(query).unwrap();
        assert_eq!(r.rows, vec![vec![Value::Bool(true)]], "{query}");
    }
}

/// The catalog rows: the pre-checkpoint schema with the tail's scratch
/// index dropped again, led by the two default lookup indexes every store
/// carries.
fn assert_catalog_rows(conn: &mut Connection) {
    // Catalog rows: the pre-checkpoint schema, with the tail's scratch
    // index dropped again.
    let rows = schema_rows(
        conn,
        "SHOW INDEXES YIELD name, type, labelsOrTypes, properties \
         RETURN name, type, labelsOrTypes, properties",
    );
    assert_eq!(
        rows,
        vec![
            // The two default lookup indexes every store carries (live
            // Neo4j 2026.10.1's stable engine-generated names); a LOOKUP
            // row has no label/property tokens.
            (
                "index_1b9dcc97".to_string(),
                "LOOKUP".to_string(),
                vec![],
                vec![],
            ),
            (
                "index_460996c0".to_string(),
                "LOOKUP".to_string(),
                vec![],
                vec![],
            ),
            (
                "person_bio".to_string(),
                "FULLTEXT".to_string(),
                vec!["Person".to_string()],
                vec!["bio".to_string()],
            ),
            (
                "person_email_unique".to_string(),
                "RANGE".to_string(),
                vec!["Person".to_string()],
                vec!["email".to_string()],
            ),
            (
                "person_embedding".to_string(),
                "VECTOR".to_string(),
                vec!["Person".to_string()],
                vec!["embedding".to_string()],
            ),
            (
                "person_name".to_string(),
                "RANGE".to_string(),
                vec!["Person".to_string()],
                vec!["name".to_string()],
            ),
        ]
    );

    let rows = schema_rows(
        conn,
        "SHOW CONSTRAINTS YIELD name, type, labelsOrTypes, properties \
         RETURN name, type, labelsOrTypes, properties",
    );
    assert_eq!(
        rows,
        vec![
            (
                "person_email_unique".to_string(),
                "NODE_PROPERTY_UNIQUENESS".to_string(),
                vec!["Person".to_string()],
                vec!["email".to_string()],
            ),
            (
                "person_name_exists".to_string(),
                "NODE_PROPERTY_EXISTENCE".to_string(),
                vec!["Person".to_string()],
                vec!["name".to_string()],
            ),
        ]
    );
}

/// ADR-0116 §1/§8 with ADR-0830: the listing carries the two listed
/// fixed namespaces — `system_ontologies` is hidden, while the durable
/// theater catalog still carries its row (asserted at the theater check
/// above). The fixture's `CREATE DATABASE analytics`/
/// `CREATE DATABASE staging` theater rows (snapshot and WAL tail) are
/// ignored on load.
fn assert_fixed_namespaces(conn: &mut Connection) {
    // ADR-0116 §1/§8 with ADR-0830: the listing is the two listed fixed
    // namespaces; the hidden third stays in the durable catalog only.
    let r = conn
        .query(
            "SHOW DATABASES YIELD name, type, home, defaultLanguage \
             RETURN name, type, home, defaultLanguage",
        )
        .unwrap();
    let mut rows: Vec<(String, String, bool, String)> = r
        .rows
        .iter()
        .map(|row| {
            (
                row[0].as_string().unwrap().to_string(),
                row[1].as_string().unwrap().to_string(),
                row[2].as_bool().unwrap(),
                row[3].as_string().unwrap().to_string(),
            )
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            (
                "neo4j".to_string(),
                "standard".to_string(),
                true,
                "CYPHER 5".to_string(),
            ),
            (
                "system".to_string(),
                "system".to_string(),
                false,
                "CYPHER 25".to_string(),
            ),
        ]
    );
}

/// Sorted `(name, type, labelsOrTypes, properties)` rows of a SHOW
/// INDEXES / SHOW CONSTRAINTS query.
fn schema_rows(
    conn: &mut Connection,
    query: &str,
) -> Vec<(String, String, Vec<String>, Vec<String>)> {
    let r = conn.query(query).unwrap();
    let mut rows: Vec<(String, String, Vec<String>, Vec<String>)> = r
        .rows
        .iter()
        .map(|row| {
            (
                row[0].as_string().unwrap().to_string(),
                row[1].as_string().unwrap().to_string(),
                string_list(&row[2]),
                string_list(&row[3]),
            )
        })
        .collect();
    rows.sort();
    rows
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::List(items) => items
            .iter()
            .map(|item| item.as_string().unwrap().to_string())
            .collect(),
        // A LOOKUP index row carries no label/property tokens (NULL).
        Value::Null => Vec::new(),
        other => panic!("expected a string list, got {other:?}"),
    }
}

fn copy_fixture(fixture: &Path, working: &Path) {
    if fixture.is_dir() {
        copy_dir_all(fixture, working);
    } else {
        std::fs::copy(fixture, working).unwrap();
    }
}

fn collect_tmp_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            collect_tmp_files(&path, out);
        } else if entry.file_name().to_string_lossy().ends_with(".tmp") {
            out.push(path);
        }
    }
}

/// `(virtual path, bytes)` of every entry in a working copy, read through
/// the store's VFS so Native directories and `.cl` bundles enumerate the
/// same way (the shared test-support walk). The database must be closed
/// (a bundle VFS locks the host file).
fn store_file_bytes(working: &Path) -> BTreeMap<String, Vec<u8>> {
    let vfs = store_vfs(working);
    walk_vfs(&*vfs, "")
        .into_iter()
        .map(|path| {
            let bytes = read_to_vec(&*vfs, &path).unwrap();
            (path, bytes)
        })
        .collect()
}

/// LABS-132: re-checkpointing a golden store is byte-stable. Reopen,
/// checkpoint again, and compare every store file; the only tolerated
/// drift is the manifest's `bytes_per_node`/`bytes_per_rel` size
/// heuristics, which keep moving while the store settles.
fn assert_recheckpoint_byte_stable(working: &Path, store: &GoldenStore) {
    let before = store_file_bytes(working);
    {
        let db = Database::open(working.to_str().unwrap()).unwrap();
        db.checkpoint().unwrap();
    }
    let after = store_file_bytes(working);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "re-checkpointing {} changed the file set",
        store.subpath
    );
    for (name, bytes) in &before {
        let other = &after[name];
        if name == "manifest.json" {
            let strip_heuristics = |bytes: &[u8]| -> serde_json::Value {
                let mut manifest: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                let object = manifest.as_object_mut().unwrap();
                object.remove("bytes_per_node");
                object.remove("bytes_per_rel");
                manifest
            };
            assert_eq!(
                strip_heuristics(bytes),
                strip_heuristics(other),
                "re-checkpointing {} changed manifest.json",
                store.subpath
            );
        } else {
            assert_eq!(
                bytes, other,
                "re-checkpointing {} changed {name}",
                store.subpath
            );
        }
    }
}

fn manifest_checkpoint_lsn(vfs: &dyn Vfs) -> u64 {
    let bytes = read_to_vec(vfs, "manifest.json").unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    manifest["checkpoint_lsn"].as_u64().unwrap()
}

/// `(segment name, bytes)` pairs of every WAL segment in the working copy.
fn wal_segments(vfs: &dyn Vfs) -> Vec<(String, Vec<u8>)> {
    let mut names = vfs.list_dir("wal").unwrap();
    names.retain(|name| name.ends_with(".log"));
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let bytes = read_to_vec(vfs, &format!("wal/{name}")).unwrap();
            (name, bytes)
        })
        .collect()
}

struct WalScan {
    segments: usize,
    /// Count of records above the snapshot's checkpoint LSN.
    tail_records: usize,
    /// `op` tags of records above the snapshot's checkpoint LSN.
    tail_ops: BTreeSet<String>,
}

/// Read every WAL segment by hand: 8-byte magic, then `crc32-le + len-le +
/// JSON payload` frames. Every frame must pass its CRC and parse as JSON.
fn scan_wal(vfs: &dyn Vfs, checkpoint_lsn: u64, magics: &[&[u8; 8]]) -> WalScan {
    let segments = wal_segments(vfs);
    let mut scan = WalScan {
        segments: segments.len(),
        tail_records: 0,
        tail_ops: BTreeSet::new(),
    };
    for (name, bytes) in &segments {
        assert!(
            bytes.len() >= 8 && magics.iter().any(|m| &bytes[..8] == *m),
            "WAL segment {name} does not start with one of the expected magics {magics:?}"
        );
        let mut offset = 8;
        while offset < bytes.len() {
            assert!(
                offset + 8 <= bytes.len(),
                "truncated frame header in {name}"
            );
            let crc = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            let len = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
            offset += 8;
            let end = offset + len as usize;
            assert!(end <= bytes.len(), "truncated frame payload in {name}");
            let payload = &bytes[offset..end];
            assert_eq!(
                crc32fast::hash(payload),
                crc,
                "WAL frame CRC mismatch in {name}"
            );
            let record: serde_json::Value = serde_json::from_slice(payload)
                .unwrap_or_else(|e| panic!("WAL frame in {name} is not JSON: {e}"));
            let lsn = record["lsn"].as_u64().unwrap();
            if lsn > checkpoint_lsn {
                scan.tail_records += 1;
                for op in record["ops"].as_array().unwrap() {
                    scan.tail_ops.insert(op["op"].as_str().unwrap().to_string());
                }
            }
            offset = end;
        }
    }
    scan
}
