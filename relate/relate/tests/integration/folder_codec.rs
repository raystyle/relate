//! End-to-end: a folder of foreign files is a live writable store through
//! `OpenOptions.folder_codec` (ADR-0834). An in-process codec reads
//! `name: <key> <name>` and `rel: <start> <TYPE> <end> [w]` lines from
//! `*.names` files; the host owns the sidecar, the ids, the guards and the
//! journal.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;

use relate::folder_codec::{
    CheckAnswer, CodecError, CodecErrorKind, CodecGraph, CodecInfo, CodecNode, CodecOntology,
    CodecRel, CodecResolveError, CodecState, DecodeInput, Decoded, EncodeInput, EncodeNode,
    EncodeRel, Encoded, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    NodeKey,
};
use relate::{Database, Error, OpenOptions, SnapshotCodecKind, Value};
use relate_model::CypherValue;
use relate_test_support::fs_snapshot::{snapshot_tree, EntrySnapshot};

use crate::common;
use common::rows::{first_column, row, run};
use common::values::string;

/// `name: <key> <name>` and `rel: <start> <TYPE> <end> [w]` lines;
/// `stall`, when set, holds the next encode it arms until released.
#[derive(Debug, Default)]
struct Names {
    stall: Option<Arc<Stall>>,
}

/// One armed encode held until released: `armed` takes the next encode,
/// which reports `entered` and waits for `released`.
#[derive(Debug, Default)]
struct Stall {
    state: Mutex<(bool, bool, bool)>,
    changed: Condvar,
}

impl Stall {
    fn arm(&self) {
        self.state.lock().unwrap().0 = true;
    }

    /// Hold the encode the stall is armed for, if any.
    fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        if !std::mem::take(&mut state.0) {
            return;
        }
        state.1 = true;
        self.changed.notify_all();
        while !state.2 {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn wait_entered(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn release(&self) {
        self.state.lock().unwrap().2 = true;
        self.changed.notify_all();
    }

    /// Release the held encode once `limit` passes, unless released first.
    fn release_within(&self, limit: Duration) {
        let state = self.state.lock().unwrap();
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, limit, |state| !state.2)
            .unwrap();
        state.2 = true;
        self.changed.notify_all();
    }
}

impl FolderCodec for Names {
    fn info(&self) -> &CodecInfo {
        static INFO: LazyLock<CodecInfo> = LazyLock::new(|| CodecInfo::new("names", "0.1.0"));
        &INFO
    }

    fn select(
        &self,
        paths: &[String],
        _: Option<&CodecOntology>,
    ) -> std::result::Result<Vec<String>, FolderCodecError> {
        Ok(paths
            .iter()
            .filter(|path| path.ends_with(".names"))
            .cloned()
            .collect())
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let files = input.files;
        let mut graph = CodecGraph::default();
        for file in files {
            let malformed = || CodecError::malformed(file.path.clone());
            for line in std::str::from_utf8(&file.bytes)
                .map_err(|_| malformed())?
                .lines()
            {
                if let Some(rel) = line.strip_prefix("rel: ") {
                    let (start, rel_type, end, weight) =
                        match rel.split(' ').collect::<Vec<_>>().as_slice() {
                            [start, rel_type, end] => (*start, *rel_type, *end, None),
                            [start, rel_type, end, w] => (
                                *start,
                                *rel_type,
                                *end,
                                Some(w.parse().map_err(|_| malformed())?),
                            ),
                            _ => return Err(malformed().into()),
                        };
                    graph.rels.push(CodecRel {
                        rel_type: rel_type.to_string(),
                        start: start.to_string(),
                        end: end.to_string(),
                        props: weight
                            .map(|w| ("w".to_string(), CypherValue::Int(w)))
                            .into_iter()
                            .collect(),
                    });
                    continue;
                }
                let (key, name) = line
                    .strip_prefix("name: ")
                    .and_then(|rest| rest.split_once(' '))
                    .ok_or_else(malformed)?;
                graph.nodes.push(CodecNode {
                    key: key.to_string(),
                    labels: vec!["Name".to_string()],
                    props: [("name".to_string(), CypherValue::Str(name.to_string()))]
                        .into_iter()
                        .collect(),
                });
            }
        }
        Ok(Decoded {
            graph,
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        let (files, graph) = (input.files, input.graph);
        if let Some(stall) = &self.stall {
            stall.hold();
        }
        let mut keys = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut key_of: BTreeMap<i64, String> = BTreeMap::new();
        for node in &graph.nodes {
            let key = node.key.clone().unwrap_or_else(|| {
                let key = format!("k{}", node.id);
                keys.push(NodeKey {
                    id: node.id,
                    key: key.clone(),
                });
                key
            });
            let name = name_of(node)?;
            lines.push(format!("name: {key} {name}\n"));
            key_of.insert(node.id, key);
        }
        lines.sort();
        let mut rels: Vec<_> = graph.rels.iter().collect();
        rels.sort_by_key(|rel| std::cmp::Reverse(rel.id));
        for rel in rels {
            let w = weight_of(rel)?.map_or_else(String::new, |w| format!(" {w}"));
            let key = |id| {
                key_of
                    .get(&id)
                    .ok_or_else(|| unsupported("a relationship names an unkeyed node"))
            };
            let (start, end) = (key(rel.start)?, key(rel.end)?);
            lines.push(format!("rel: {start} {} {end}{w}\n", rel.rel_type));
        }
        let path = files
            .first()
            .map_or("all.names".to_string(), |file| file.path.clone());
        Ok(Encoded {
            patch: FolderPatch {
                writes: vec![FolderFile {
                    path,
                    bytes: lines.concat().into_bytes(),
                }],
                deletes: Vec::new(),
                keys,
            },
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        delta: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        for node in &delta.nodes {
            name_of(node)?;
        }
        for rel in &delta.rels {
            weight_of(rel)?;
        }
        Ok(CheckAnswer::Admit)
    }
}

fn name_of(node: &EncodeNode) -> Result<&str, FolderCodecError> {
    match node.props.get("name") {
        Some(CypherValue::Str(name)) => Ok(name),
        _ => Err(unsupported("a name needs a string name")),
    }
}

fn weight_of(rel: &EncodeRel) -> Result<Option<i64>, FolderCodecError> {
    match rel.props.get("w") {
        Some(CypherValue::Int(w)) => Ok(Some(*w)),
        None => Ok(None),
        Some(_) => Err(unsupported("w must be an integer")),
    }
}

fn unsupported(message: &str) -> FolderCodecError {
    CodecError::unsupported(message).into()
}

fn opts() -> OpenOptions {
    OpenOptions {
        checkpoint_interval: Some(std::time::Duration::ZERO),
        folder_codec: Some(Arc::new(Names::default())),
        ..OpenOptions::default()
    }
}

fn seed(dir: &Path) {
    std::fs::write(dir.join("all.names"), "name: a Ada\nname: g Grace\n").unwrap();
}

fn id_of(db: &Database, name: &str) -> Value {
    let mut conn = db.connect().unwrap();
    row(
        &mut conn,
        &format!("MATCH (n:Name {{name: '{name}'}}) RETURN id(n) AS id"),
    )
    .remove(0)
}

#[test]
fn folder_codec_store_round_trips_through_the_database() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    {
        let db = Database::open_with(uri, opts()).unwrap();
        let mut conn = db.connect().unwrap();
        assert_eq!(
            row(&mut conn, "MATCH (n:Name) RETURN count(n) AS n"),
            vec![Value::Int(2)]
        );
        conn.query("MATCH (n:Name {name: 'Grace'}) SET n.name = 'Hopper'")
            .unwrap();
        conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
        db.checkpoint().unwrap();
    }
    let text = std::fs::read_to_string(dir.path().join("all.names")).unwrap();
    assert!(
        text.starts_with("name: a Ada\nname: g Hopper\nname: k"),
        "{text}"
    );
    assert!(text.ends_with(" Mary\n"), "{text}");
    assert!(dir
        .path()
        .join(SnapshotCodecKind::Folder.checkpoint_image())
        .is_file());

    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (n:Name) WITH n.name AS name ORDER BY name RETURN collect(name) AS names"
        ),
        vec![Value::List(Arc::new(vec![
            string("Ada"),
            string("Hopper"),
            string("Mary")
        ]))]
    );
}

#[test]
fn folder_codec_wal_replay_lands_on_stable_ids() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    db.checkpoint().unwrap();
    let grace = id_of(&db, "Grace");
    {
        let mut conn = db.connect().unwrap();
        conn.query("MATCH (n:Name {name: 'Grace'}) SET n.name = 'Hopper'")
            .unwrap();
        conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    }
    let mary = id_of(&db, "Mary");
    db.leak_without_checkpoint();

    let db = Database::open_with(uri, opts()).unwrap();
    assert_eq!(id_of(&db, "Hopper"), grace);
    assert_eq!(id_of(&db, "Mary"), mary);
}

#[test]
fn folder_codec_external_edit_with_a_dirty_wal_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    db.checkpoint().unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Name {name: 'Mary'})")
        .unwrap();
    db.leak_without_checkpoint();
    std::fs::write(dir.path().join("all.names"), "name: a Augusta\n").unwrap();
    let err = Database::open_with(uri, opts()).err().unwrap();
    assert!(
        err.to_string()
            .contains("the folder changed on disk while uncheckpointed writes were pending"),
        "{err}"
    );
}

#[test]
fn folder_codec_store_refuses_an_open_without_its_codec() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    Database::open_with(uri, opts())
        .unwrap()
        .checkpoint()
        .unwrap();
    match Database::open_with(uri, OpenOptions::default())
        .err()
        .unwrap()
    {
        Error::CodecUnresolved(CodecResolveError::NoProvider { name, .. }) => {
            assert_eq!(name, "names")
        }
        other => panic!("{other}"),
    }
    let err = Database::open_with(
        uri,
        OpenOptions {
            snapshot_codec: Some(SnapshotCodecKind::Json),
            ..opts()
        },
    )
    .err()
    .unwrap();
    assert!(
        err.to_string()
            .contains("folder codec settings are set but the store's snapshot codec is json"),
        "{err}"
    );
}

/// A codec declaring `info`, never called: its open refuses first.
#[derive(Debug)]
struct Declaring(CodecInfo);

impl FolderCodec for Declaring {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn decode(&self, _: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        unreachable!("a refused open never decodes")
    }

    fn encode(&self, _: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        unreachable!("a refused open never encodes")
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        _: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        unreachable!("a refused open never checks")
    }
}

/// A supplied codec whose name its store's sidecar could not record —
/// off the codec-name grammar, or a built-in snapshot codec's other than
/// `markdown` — refuses the open naming it, before anything is written.
#[test]
fn folder_codec_named_off_the_grammar_refuses_the_open_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let before = snapshot_tree(dir.path());
    let uri = relate_test_support::uri(dir.path());
    for name in ["bad name", "", "json", "Markdown", "folder"] {
        let refused = Database::open_with(
            uri,
            OpenOptions {
                folder_codec: Some(Arc::new(Declaring(CodecInfo::new(name, "0.1.0")))),
                ..OpenOptions::default()
            },
        )
        .err()
        .unwrap();
        match refused {
            Error::CodecUnresolved(CodecResolveError::InvalidName { name: refused }) => {
                assert_eq!(refused, name)
            }
            other => panic!("{name:?}: {other}"),
        }
        assert_eq!(snapshot_tree(dir.path()), before, "{name:?} wrote");
    }
}

#[test]
fn folder_codec_wal_replay_reaches_a_parallel_rel_the_codec_reordered() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("all.names"),
        "name: a Ada\nname: g Grace\nrel: a KNOWS g\n",
    )
    .unwrap();
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query(
        "MATCH (a:Name {name: 'Ada'}), (g:Name {name: 'Grace'}) CREATE (a)-[:KNOWS {w: 1}]->(g)",
    )
    .unwrap();
    db.checkpoint().unwrap();
    let text = std::fs::read_to_string(dir.path().join("all.names")).unwrap();
    assert!(
        text.ends_with("rel: a KNOWS g 1\nrel: a KNOWS g\n"),
        "the codec writes the new parallel rel above the old one: {text}"
    );
    let old = row(
        &mut conn,
        "MATCH ()-[r:KNOWS]->() WHERE r.w IS NULL RETURN id(r) AS id",
    )
    .remove(0);
    let new = row(
        &mut conn,
        "MATCH ()-[r:KNOWS]->() WHERE r.w = 1 RETURN id(r) AS id",
    )
    .remove(0);
    let Value::Int(old_id) = old else {
        panic!("id(r) is an integer: {old:?}")
    };
    conn.query(&format!(
        "MATCH ()-[r:KNOWS]->() WHERE id(r) = {old_id} SET r.w = 5"
    ))
    .unwrap();
    drop(conn);
    db.leak_without_checkpoint();

    let db = Database::open_with(uri, opts()).unwrap();
    let rows = db
        .connect()
        .unwrap()
        .query("MATCH ()-[r:KNOWS]->() RETURN id(r) AS id, r.w AS w ORDER BY w")
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![new, Value::Int(1)],
            vec![Value::Int(old_id), Value::Int(5)]
        ],
        "the replayed write lands on the relationship it named"
    );
}

fn wal_bytes(dir: &Path) -> BTreeMap<String, EntrySnapshot> {
    snapshot_tree(&dir.join(SnapshotCodecKind::Folder.wal_dir()))
}

fn names(db: &Database) -> Vec<Value> {
    first_column(&run(
        &mut db.connect().unwrap(),
        "MATCH (n:Name) RETURN n.name AS name ORDER BY name",
    ))
}

fn assert_refused(err: Error) {
    match &err {
        Error::CodecRefused { codec, error } => {
            assert_eq!(codec, "names");
            assert_eq!(error.kind, CodecErrorKind::Unsupported);
            assert_eq!(error.message, "a name needs a string name");
        }
        other => panic!("a typed codec refusal, got {other:?}"),
    }
}

#[test]
fn a_refused_autocommit_never_reaches_the_wal_and_the_store_reopens() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    let before = wal_bytes(dir.path());
    assert_refused(
        conn.query("MATCH (n:Name {name: 'Ada'}) SET n.name = 7")
            .unwrap_err(),
    );
    assert_refused(conn.query("CREATE (:Name {name: 1})").unwrap_err());
    assert_eq!(wal_bytes(dir.path()), before, "nothing reached the WAL");
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("Mary")]
    );
    let files = std::fs::read_to_string(dir.path().join("all.names")).unwrap();
    assert_eq!(files, "name: a Ada\nname: g Grace\n", "no file was touched");
    drop(conn);
    db.leak_without_checkpoint();

    let db = Database::open_with(uri, opts()).unwrap();
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("Mary")]
    );
    db.checkpoint().unwrap();
}

#[test]
fn a_refused_transaction_rolls_back_and_the_next_one_commits() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin().unwrap();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    conn.query("MATCH (n:Name {name: 'Grace'}) SET n.name = 3")
        .unwrap();
    let before = wal_bytes(dir.path());
    assert_refused(conn.commit().unwrap_err());
    assert!(!conn.in_transaction());
    assert_eq!(wal_bytes(dir.path()), before);
    assert_eq!(names(&db), vec![string("Ada"), string("Grace")]);

    conn.begin().unwrap();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    assert!(conn.commit().unwrap().is_some());
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("Mary")]
    );
}

#[test]
fn a_transaction_over_a_moved_store_conflicts_at_its_folder_commit() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin().unwrap();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Name {name: 'Lin'})")
        .unwrap();
    assert!(matches!(conn.commit().unwrap_err(), Error::Conflict));
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("Lin")]
    );
}

#[test]
fn in_transactions_batches_validate_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let err = db
        .connect()
        .unwrap()
        .query(
            "UNWIND [1, 2, 3, 4] AS i CALL { WITH i \
             CREATE (:Name {name: CASE WHEN i = 3 THEN i ELSE 'n' + toString(i) END}) \
             } IN TRANSACTIONS OF 1 ROWS",
        )
        .unwrap_err();
    assert_refused(err);
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("n1"), string("n2")],
        "the batches before the refused one stand"
    );
    db.leak_without_checkpoint();
    let db = Database::open_with(uri, opts()).unwrap();
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("n1"), string("n2")]
    );
}

#[test]
fn concurrent_commits_to_a_folder_store_serialize() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    std::thread::scope(|scope| {
        for t in 0..4 {
            let db = &db;
            scope.spawn(move || {
                let mut conn = db.connect().unwrap();
                for i in 0..5 {
                    conn.query(&format!("CREATE (:Name {{name: 't{t}-{i}'}})"))
                        .unwrap();
                }
            });
        }
    });
    assert_eq!(names(&db).len(), 22);
    db.checkpoint().unwrap();
}

#[test]
fn a_pipelined_write_batch_on_a_folder_store_commits_per_statement() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    let mut other = db.connect().unwrap();
    conn.begin_write_batch();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    // A concurrent autocommit lands between the armed batch's statements:
    // each statement already committed on its own, so nothing conflicts.
    other.query("CREATE (:Name {name: 'Lin'})").unwrap();
    assert_refused(conn.query("CREATE (:Name {name: 2})").unwrap_err());
    conn.query("CREATE (:Name {name: 'Ivy'})").unwrap();
    assert!(!conn.in_transaction());
    assert!(
        conn.commit_write_batch().unwrap().is_none(),
        "no batch opened on a folder store"
    );
    assert_eq!(
        names(&db),
        vec![
            string("Ada"),
            string("Grace"),
            string("Ivy"),
            string("Lin"),
            string("Mary")
        ]
    );
}

const ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: names
version: "1"
nodes:
  name:
    label: Name
    properties:
      name: { type: STRING }
relationships: {}
"#;

#[test]
fn an_ontology_edit_while_open_refuses_the_next_commit() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    std::fs::write(dir.path().join("ontology.yaml"), ONTOLOGY).unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        "version: 1\npreview: [ontology]\n",
    )
    .unwrap();
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    let document = row(
        &mut conn,
        "CALL db.ontology.get() YIELD ontology RETURN ontology",
    )
    .remove(0);
    assert!(
        document.as_string().unwrap().contains("id: names"),
        "the committed ontology applies like a vault's: {document:?}"
    );
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    std::fs::write(
        dir.path().join("ontology.yaml"),
        ONTOLOGY.replace("id: names", "id: edited"),
    )
    .unwrap();
    let before = wal_bytes(dir.path());
    let err = conn.query("CREATE (:Name {name: 'Lin'})").unwrap_err();
    assert!(
        err.to_string()
            .contains("the folder changed on disk while the database was open"),
        "{err}"
    );
    assert_eq!(wal_bytes(dir.path()), before);
}

/// ADR-0837 §1: a store-level ontology commit writes no node or
/// relationship, so the codec has nothing to judge and the gate reads no
/// file — an external edit to the store's own files is the next
/// checkpoint's guard to catch, as for every file a check does not read.
#[test]
fn a_store_ontology_commit_writes_no_element_and_is_not_checked() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    std::fs::write(dir.path().join("relate.yaml"), "version: 1\n").unwrap();
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    std::fs::write(dir.path().join("relate.yaml"), "version: 1\npreview: []\n").unwrap();
    db.commit_ontology_set(ONTOLOGY.to_string())
        .expect("an ontology op has nothing to check");
    assert!(db.ontology_document().unwrap().is_some());
    let err = db.checkpoint().unwrap_err();
    assert!(
        err.to_string()
            .contains("the folder changed on disk while the database was open"),
        "{err}"
    );
    db.leak_without_checkpoint();
}

#[test]
fn loaded_files_that_break_the_graph_type_refuse_the_open_by_codec_key() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let refused = |ontology: &str| {
        std::fs::write(dir.path().join("ontology.yaml"), ontology).unwrap();
        let err = match Database::open_with(uri, opts()) {
            Ok(_) => panic!("the open refuses"),
            Err(err) => err.to_string(),
        };
        assert_eq!(
            std::fs::read_to_string(dir.path().join("all.names")).unwrap(),
            "name: a Ada\nname: g Grace\nrel: a KNOWS g 3\n",
            "a refused open leaves the files as it found them"
        );
        err
    };
    std::fs::write(
        dir.path().join("all.names"),
        "name: a Ada\nname: g Grace\nrel: a KNOWS g 3\n",
    )
    .unwrap();

    let err = refused(&ONTOLOGY.replace("{ type: STRING }", "{ type: INTEGER }"));
    assert!(
        err.contains("folder codec 'names': open: the loaded node 'a' violates the store's graph type: property 'name' :: INTEGER")
            && err.contains("to be of type `INTEGER`"),
        "{err}"
    );

    let knows = ONTOLOGY.replace(
        "relationships: {}\n",
        "relationships:\n  knows:\n    type: KNOWS\n    from: { node: name }\n    to: { node: name }\n    properties:\n      w: { type: STRING }\n",
    );
    let err = refused(&knows);
    assert!(
        err.contains("the loaded relationship '(a)-[:KNOWS]->(g)' violates the store's graph type: property 'w' :: STRING"),
        "{err}"
    );

    std::fs::write(
        dir.path().join("ontology.yaml"),
        knows.replace("w: { type: STRING }", "w: { type: INTEGER }"),
    )
    .unwrap();
    let db = Database::open_with(uri, opts()).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH ()-[r:KNOWS]->() RETURN r.w AS w"),
        vec![Value::Int(3)]
    );
}

#[test]
fn a_commit_waiting_on_a_checkpoints_folder_io_stops_at_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path());
    let uri = relate_test_support::uri(dir.path());
    let stall = Arc::new(Stall::default());
    let codec = Names {
        stall: Some(Arc::clone(&stall)),
    };
    let db = Database::open_with(
        uri,
        OpenOptions {
            folder_codec: Some(Arc::new(codec)),
            ..opts()
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Name {name: 'Mary'})").unwrap();
    stall.arm();
    std::thread::scope(|scope| {
        // The checkpoint holds the folder's I/O while its encode stalls;
        // a releaser bounds the stall, so a commit that waited it out
        // would commit late instead of hanging the test.
        let checkpoint = scope.spawn(|| db.checkpoint());
        stall.wait_entered();
        scope.spawn(|| stall.release_within(Duration::from_secs(5)));
        let before = wal_bytes(dir.path());
        conn.set_statement_timeout(Some(Duration::from_millis(200)));
        let err = conn.query("CREATE (:Name {name: 'Lin'})").unwrap_err();
        assert!(matches!(err, Error::TimedOut { .. }), "{err:?}");
        assert_eq!(wal_bytes(dir.path()), before, "nothing reached the WAL");
        stall.release();
        checkpoint.join().unwrap().unwrap();
    });
    assert_eq!(
        names(&db),
        vec![string("Ada"), string("Grace"), string("Mary")]
    );
}
