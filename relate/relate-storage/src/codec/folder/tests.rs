//! Folder codec host tests (ADR-0834) over an in-process line codec, on
//! Native and Memory VFS: the round trip, stable ids, the byte-identical
//! skip, the fail-closed rules, and journal crash recovery.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use relate_core::{Error, Value};
use relate_executor::Graph;

use super::FolderCodec;
use crate::vfs::read_to_vec;
use crate::{
    atomic_write, CodecOpenConfig, MemoryVfs, OpenMode, SnapshotCodecKind, StoreTarget, Vfs,
};
use fixtures::*;

mod check;
mod fixtures;
mod incremental;
mod journal;
mod patch;
mod select;

#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn roundtrip(vfs: Arc<dyn Vfs>) {
    seed(&*vfs);
    let tap = Tap::new(vfs);
    let target = on_vfs(tap.clone(), lines());
    let graph = open(&target);
    assert_eq!(graph.all_node_ids_at(u64::MAX).len(), 3);
    let ada = graph.node_at(id_of(&graph, "Ada"), u64::MAX).unwrap();
    assert_eq!(ada.labels(), &vec!["Person".to_string()]);
    let rels = graph.all_rel_ids_at(u64::MAX);
    assert_eq!(rels.len(), 1);
    let knows = graph.rel_at(rels[0], u64::MAX).unwrap();
    assert_eq!(
        (knows.start, knows.end),
        (id_of(&graph, "Ada"), id_of(&graph, "Grace"))
    );

    crate::checkpoint(&target, &graph, None).unwrap();
    let published = tap.take_published();
    assert!(
        published.keys().all(|path| path.starts_with(".relate/")),
        "an unchanged graph writes no folder file: {published:?}"
    );
    let sidecar = sidecar(&*target.vfs());
    assert_eq!(sidecar["codec"], "folder");
    assert_eq!(sidecar["codec_name"], "lines");
    assert_eq!(sidecar["codec_version"], "1.0.0");
    assert_eq!(sidecar["node_ids"]["ada"], id_of(&graph, "Ada"));
    assert!(sidecar["files"].get("notes.txt").is_none());

    let before = names_by_id(&graph);
    set_name(&graph, id_of(&graph, "Lin"), "Linus");
    crate::checkpoint(&target, &graph, None).unwrap();
    let published = tap.take_published();
    assert_eq!(published.get("sub/b.fake"), Some(&1));
    assert!(
        !published.contains_key("a.fake"),
        "identical bytes are skipped: {published:?}"
    );
    assert_eq!(
        text(&*target.vfs(), "sub/b.fake"),
        "node grace Person Grace\nnode lin Person Linus\n"
    );
    assert_eq!(text(&*target.vfs(), "a.fake"), A);
    assert_eq!(text(&*target.vfs(), "notes.txt"), "not the codec's");

    let reopened = open(&target);
    let mut expected = before;
    expected.insert(id_of(&graph, "Linus"), "Linus".to_string());
    assert_eq!(names_by_id(&reopened), expected, "ids stay with their keys");
}

#[test]
fn folder_roundtrip_memory_vfs() {
    roundtrip(Arc::new(MemoryVfs::new()));
}

#[test]
fn folder_roundtrip_native_vfs() {
    let dir = tempfile::tempdir().unwrap();
    roundtrip(Arc::new(crate::NativeVfs::new(dir.path().to_path_buf())));
}

#[test]
fn folder_native_uri_open_records_the_codec_and_reopens_with_it() {
    let dir = tempfile::tempdir().unwrap();
    seed(&crate::NativeVfs::new(dir.path().to_path_buf()));
    let uri = relate_test_support::uri(dir.path());
    let config = || Some(CodecOpenConfig::Folder(super::FolderOpen::new(lines())));
    let open_uri = |config| {
        crate::parse_uri_opening_with_config(uri, None, None, false, config)
            .and_then(|target| Ok((crate::open_store::<Graph>(&target)?.0, target)))
    };
    {
        let target = crate::parse_uri_opening_with_config(
            uri,
            None,
            Some(SnapshotCodecKind::Folder),
            false,
            config(),
        )
        .unwrap();
        assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Folder);
        let (graph, wal) = crate::open_store::<Graph>(&target).unwrap();
        crate::checkpoint_with_lsn(&target, &graph, wal.lsn + 3, None).unwrap();
        assert_eq!(
            crate::published_checkpoint_lsn(&target).unwrap(),
            wal.lsn + 3
        );
    }
    assert!(dir.path().join(".relate/wal").is_dir());

    let (graph, target) = open_uri(config()).unwrap();
    assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Folder);
    assert_eq!(graph.all_node_ids_at(u64::MAX).len(), 3);
    drop(target);

    let err = refused(open_uri(None));
    assert!(
        err.to_string()
            .contains("folder store written by codec 'lines'; open it with that codec"),
        "{err}"
    );
    let other = Some(CodecOpenConfig::Folder(super::FolderOpen::new(Arc::new(
        LineCodec::new().named("other"),
    ))));
    let err = refused(open_uri(other));
    assert!(
        err.to_string()
            .contains("written by codec 'lines', not 'other'"),
        "{err}"
    );
    let err = refused(crate::parse_uri_opening_with_config(
        uri,
        None,
        Some(SnapshotCodecKind::Markdown),
        false,
        None,
    ));
    assert!(err.to_string().contains("snapshot codec mismatch"), "{err}");
}

#[test]
fn a_codec_error_aborts_the_checkpoint_with_the_folder_untouched() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let sidecar = read_to_vec(&*vfs, ".relate/manifest.json").unwrap();
    graph.begin_write().unwrap();
    graph
        .set_property_node(id_of(&graph, "Ada"), "age", Value::Int(36))
        .unwrap();
    graph.commit_write();
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(matches!(err, Error::CodecRefused { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("folder codec 'lines': unsupported: node"),
        "{err}"
    );
    assert_eq!(text(&*vfs, "a.fake"), A);
    assert_eq!(text(&*vfs, "sub/b.fake"), B);
    assert_eq!(
        read_to_vec(&*vfs, ".relate/manifest.json").unwrap(),
        sidecar
    );
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
}

#[test]
fn an_external_edit_while_open_refuses_the_checkpoint() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    atomic_write(&*vfs, "a.fake", b"node ada Person Ada-edited\n").unwrap();
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains(
            "folder codec 'lines': the folder changed on disk while the database was open"
        ),
        "{err}"
    );
    assert_eq!(text(&*vfs, "a.fake"), "node ada Person Ada-edited\n");
}

const ONTOLOGY: &str = r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: lines
version: "1"
nodes:
  person:
    label: Person
    properties:
      name: { type: STRING }
relationships: {}
"#;

#[test]
fn the_store_files_are_guarded_but_never_codec_data_or_patch_paths() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    atomic_write(
        &*vfs,
        "relate.yaml",
        b"version: 1\nfolder:\n  ontology: schema/onto.fake\n",
    )
    .unwrap();
    atomic_write(&*vfs, "schema/onto.fake", ONTOLOGY.as_bytes()).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let codec = Arc::new(LineCodec::new().seeing(Arc::clone(&seen)));
    let target = on_vfs(Arc::clone(&vfs), codec);
    let opened = crate::open_store_for_mode::<Graph>(
        &target,
        OpenMode::OpenOrCreate,
        Error::WAL_PAYLOAD_CAP_BYTES,
        &mut |_| {},
        &crate::OpenAdmission::Fresh,
    )
    .unwrap()
    .store;
    let committed = opened
        .committed
        .expect("the ontology applies like a vault's");
    assert!(committed.document.contains("\"lines\""));
    assert_eq!(opened.graph.all_node_ids_at(u64::MAX).len(), 3);
    let decoded = seen.lock().unwrap().pop().expect("decode got the ontology");
    assert_eq!(decoded["nodes"]["person"]["labels"]["identifier"], "Person");

    let graph = opened.graph;
    crate::checkpoint(&target, &graph, None).unwrap();
    assert!(
        seen.lock().unwrap().iter().any(|o| o["id"] == "lines"),
        "encode got the ontology"
    );
    let sidecar = sidecar(&*vfs);
    assert!(sidecar["files"].get("schema/onto.fake").is_some());
    assert!(sidecar["files"].get("relate.yaml").is_some());
    assert_eq!(text(&*vfs, "schema/onto.fake"), ONTOLOGY);

    atomic_write(
        &*vfs,
        "schema/onto.fake",
        ONTOLOGY.replace("lines", "edited").as_bytes(),
    )
    .unwrap();
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains("the folder changed on disk"),
        "an ontology edit while open refuses: {err}"
    );

    for (escape, needle) in [
        ("schema/onto.fake", "is one of the store's own files"),
        ("relate.yaml", "store-reserved"),
        ("ontology.yaml", "store-reserved"),
    ] {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        seed(&*vfs);
        atomic_write(
            &*vfs,
            "relate.yaml",
            b"version: 1\nfolder:\n  ontology: schema/onto.fake\n",
        )
        .unwrap();
        atomic_write(&*vfs, "schema/onto.fake", ONTOLOGY.as_bytes()).unwrap();
        let codec =
            LineCodec::new().rewrite(move |patch| patch.writes[0].path = escape.to_string());
        let target = on_vfs(Arc::clone(&vfs), Arc::new(codec));
        let graph = open(&target);
        let err = crate::checkpoint(&target, &graph, None).unwrap_err();
        assert!(err.to_string().contains(needle), "{escape}: {err}");
        assert_eq!(text(&*vfs, "schema/onto.fake"), ONTOLOGY);
    }
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn the_ontology_locator_names_its_file_under_the_path_fold() {
    let vfs: Arc<dyn Vfs> = CaseInsensitive::new(Arc::new(MemoryVfs::new()));
    seed(&*vfs);
    atomic_write(
        &*vfs,
        "relate.yaml",
        b"version: 1\nfolder:\n  ontology: Schema/Onto.fake\n",
    )
    .unwrap();
    atomic_write(&*vfs, "schema/onto.fake", ONTOLOGY.as_bytes()).unwrap();
    let codec = Arc::new(LineCodec::new());
    let target = on_vfs(Arc::clone(&vfs), codec.clone());
    let opened = crate::open_store_for_mode::<Graph>(
        &target,
        OpenMode::OpenOrCreate,
        Error::WAL_PAYLOAD_CAP_BYTES,
        &mut |_| {},
        &crate::OpenAdmission::Fresh,
    )
    .unwrap()
    .store;
    assert!(
        opened.committed.is_some(),
        "the locator's file is the ontology"
    );
    assert!(
        codec
            .offers()
            .iter()
            .flatten()
            .all(|path| path != "schema/onto.fake"),
        "the locator's file is the store's, never offered as data: {:?}",
        codec.offers()
    );
    assert_eq!(opened.graph.all_node_ids_at(u64::MAX).len(), 3);
    crate::checkpoint(&target, &opened.graph, None).unwrap();
    assert!(sidecar(&*vfs)["files"].get("schema/onto.fake").is_some());
}

#[test]
fn decode_refuses_duplicate_keys_and_dangling_endpoints() {
    for (body, needle) in [
        (
            "node ada Person Ada\nnode ada Person Eve\n",
            "two nodes share the key 'ada'",
        ),
        (
            "rel ada KNOWS nobody\nnode ada Person Ada\n",
            "names 'nobody'",
        ),
    ] {
        let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
        atomic_write(&*vfs, "a.fake", body.as_bytes()).unwrap();
        let target = on_vfs(vfs, lines());
        let err = refused(crate::open_store::<Graph>(&target));
        assert!(err.to_string().contains(needle), "{err}");
    }
}

#[test]
fn created_nodes_take_the_codec_key_and_keep_their_ids() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    let graph = open(&target);
    graph.begin_write().unwrap();
    let id = graph
        .create_node(
            vec!["Person".into()],
            [("name".to_string(), Value::String("Mary".into()))].into(),
        )
        .unwrap();
    graph
        .create_rel(id_of(&graph, "Ada"), id, "MENTORS".into(), BTreeMap::new())
        .unwrap();
    graph.commit_write();
    crate::checkpoint(&target, &graph, None).unwrap();
    assert_eq!(text(&*vfs, "new.fake"), format!("node n{id} Person Mary\n"));
    assert_eq!(
        text(&*vfs, "a.fake"),
        format!("node ada Person Ada\nrel ada KNOWS grace\nrel ada MENTORS n{id}\n")
    );
    let reopened = open(&target);
    assert_eq!(names_by_id(&reopened), names_by_id(&graph));
    assert_eq!(
        reopened.all_rel_ids_at(u64::MAX),
        graph.all_rel_ids_at(u64::MAX)
    );

    graph.begin_write().unwrap();
    graph.delete_node(id, true).unwrap();
    graph.commit_write();
    crate::checkpoint(&target, &graph, None).unwrap();
    assert!(
        !vfs.exists("new.fake").unwrap(),
        "an emptied file is deleted"
    );
    assert_eq!(text(&*vfs, "a.fake"), A);
}

#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn journal_recovery_rolls_back_a_crashed_folder_checkpoint() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let tap = Tap::new(Arc::clone(&vfs));
    let target = on_vfs(tap.clone(), lines());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let sidecar = read_to_vec(&*vfs, ".relate/manifest.json").unwrap();

    set_name(&graph, id_of(&graph, "Ada"), "Augusta");
    set_name(&graph, id_of(&graph, "Grace"), "Hopper");
    tap.fail_rename("sub/b.fake");
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains("injected crash"), "{err}");
    assert_eq!(
        text(&*vfs, "a.fake"),
        "node ada Person Augusta\nrel ada KNOWS grace\n",
        "the crash landed after the first write"
    );
    assert!(vfs
        .exists(".relate/checkpoint-journal/intent.json")
        .unwrap());

    let reopened = open(&on_vfs(Arc::clone(&vfs), lines()));
    assert_eq!(
        text(&*vfs, "a.fake"),
        A,
        "the journal restores the old bytes"
    );
    assert_eq!(text(&*vfs, "sub/b.fake"), B);
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
    assert_eq!(
        read_to_vec(&*vfs, ".relate/manifest.json").unwrap(),
        sidecar
    );
    assert_eq!(id_of(&reopened, "Ada"), id_of(&graph, "Augusta"));
}

/// A store file spelled like one of the journal's own records — a root
/// `intent.json` or `preimage.json` — stages under the staged subtree,
/// never over the record: a crashed checkpoint that touched it rolls
/// back to its old bytes, and so does a touched hidden file.
#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn root_files_named_like_journal_records_roll_back() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    let old = [
        (".env", "node e Person E\n"),
        ("intent.json", "node i Person I\n"),
        ("preimage.json", "node p Person P\n"),
    ];
    for (path, text) in old {
        crate::atomic_write(&*vfs, path, text.as_bytes()).unwrap();
    }
    let codec =
        || -> Arc<dyn FolderCodec> { Arc::new(LineCodec::new().pick(|path| !path.contains('/'))) };
    let tap = Tap::new(Arc::clone(&vfs));
    let target = on_vfs(tap.clone(), codec());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    for name in ["E", "I", "P"] {
        set_name(&graph, id_of(&graph, name), &format!("{name}2"));
    }
    tap.fail_rename("preimage.json");
    let err = crate::checkpoint(&target, &graph, None).unwrap_err();
    assert!(err.to_string().contains("injected crash"), "{err}");
    assert_eq!(text(&*vfs, "intent.json"), "node i Person I2\n");

    open(&on_vfs(Arc::clone(&vfs), codec()));
    for (path, bytes) in old {
        assert_eq!(text(&*vfs, path), bytes, "{path} restored");
    }
    assert!(!vfs.exists(".relate/checkpoint-journal").unwrap());
}

#[test]
fn a_folder_store_never_opens_without_its_codec_on_a_vfs() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    crate::checkpoint(&target, &open(&target), None).unwrap();
    let bare =
        StoreTarget::from_vfs_with_codec(Arc::clone(&vfs), SnapshotCodecKind::Folder).unwrap();
    let err = refused(crate::open_store::<Graph>(&bare));
    assert!(err.to_string().contains("codec 'lines'"), "{err}");
    let markdown = StoreTarget::from_vfs_with_codec(vfs, SnapshotCodecKind::Markdown).unwrap();
    let err = refused(crate::open_store::<Graph>(&markdown));
    assert!(
        err.to_string()
            .contains("sidecar manifest names codec folder, not markdown"),
        "{err}"
    );
}

/// The snapshot bytes of a store no load ran for read its sidecar once,
/// by the cold reader: the same sum the loaded store reports.
#[test]
fn an_unloaded_store_counts_what_the_loaded_one_does() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let loaded = crate::snapshot_data_bytes(&target).unwrap();
    let unloaded = crate::snapshot_data_bytes(&on_vfs(Arc::clone(&vfs), lines())).unwrap();
    assert!(loaded > 0);
    assert_eq!(unloaded, loaded);
}

/// A reload loads into a fork of the folder state: the store's own —
/// what its gate and checkpoint read — stays as it was until the fork is
/// adopted.
#[test]
fn a_load_into_a_fork_leaves_the_store_state_until_adopted() {
    use crate::FolderTouch;
    use relate_engine_api::RedoOp;

    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let target = on_vfs(Arc::clone(&vfs), lines());
    let graph = open(&target);
    crate::checkpoint(&target, &graph, None).unwrap();
    let state = target.folder().unwrap();
    let written = RedoOp::CreateNode {
        id: 99,
        labels: Default::default(),
        properties: Default::default(),
    };
    state.record(
        &FolderTouch::of(&[written], |_| None).unwrap(),
        graph.commit_ts() + 1,
    );
    let keys = |open: &super::FolderOpen| open.last_load().unwrap().keys.len();
    let before = keys(state);
    atomic_write(&*vfs, "c.fake", b"node cy Person Cy\n").unwrap();

    let fork = target.with_forked_folder();
    open(&fork);
    assert_eq!(keys(state), before, "the store's load record is its own");
    assert!(
        state.pending_with(&FolderTouch::default()).contains(&99),
        "the store's pending set is untouched"
    );
    assert_eq!(keys(fork.folder().unwrap()), before + 1);

    target.adopt_folder(&fork);
    assert_eq!(keys(state), before + 1, "the adopted load is the store's");
    assert!(state.pending_with(&FolderTouch::default()).is_empty());
}

/// ADR-0877: a relationship's legacy identity is asked for only when the
/// sidecar holds no id under the host's — never on a store whose sidecar
/// the host wrote.
#[test]
#[expect(
    clippy::clone_on_ref_ptr,
    reason = "unsizing coercion blocks Arc::clone"
)]
fn a_legacy_identity_is_asked_for_only_on_a_miss() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let first = Arc::new(LineCodec::new());
    let target = on_vfs(Arc::clone(&vfs), first.clone());
    let graph = open(&target);
    assert_eq!(first.legacy_asks(), 1, "no sidecar yet: the one rel misses");
    crate::checkpoint(&target, &graph, None).unwrap();
    let again = Arc::new(LineCodec::new());
    open(&on_vfs(Arc::clone(&vfs), again.clone()));
    assert_eq!(again.legacy_asks(), 0, "the sidecar holds the host's id");
}

/// ADR-0837: a follower's record follows the checkpoints another writer
/// publishes — the pending writes a published cut covers drop, and a
/// replayed commit it covers is never recorded — so a follower's pending
/// set holds only what the files do not yet.
#[test]
fn a_follower_prunes_its_pending_writes_past_the_published_checkpoint() {
    use crate::FolderTouch;
    use relate_engine_api::RedoOp;

    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    let writer = on_vfs(Arc::clone(&vfs), lines());
    let written = open(&writer);
    crate::checkpoint(&writer, &written, None).unwrap();
    let follower = on_vfs(Arc::clone(&vfs), lines());
    open(&follower);
    let state = follower.folder().unwrap();
    let replay = |id: i64, ts: u64| {
        let op = RedoOp::CreateNode {
            id,
            labels: Default::default(),
            properties: Default::default(),
        };
        state.record(&FolderTouch::of(&[op], |_| None).unwrap(), ts)
    };
    for ts in 5..15 {
        replay(100 + ts as i64, ts);
    }
    let pending = || state.pending_with(&FolderTouch::default()).len();
    assert_eq!(pending(), 10);

    let published = |lsn: u64, ts: u64| {
        crate::checkpoint_at(&writer, &written, lsn, ts, None, &[]).unwrap();
        follower
            .follow_checkpoint(crate::published_checkpoint_lsn(&follower).unwrap())
            .unwrap();
    };
    published(7, 10);
    assert_eq!(pending(), 4, "only the writes past the cut at 10 stay");
    assert_eq!(replay(200, 9), 4, "a write the cut covers is not recorded");
    assert_eq!(replay(201, 15), 5);
    follower.follow_checkpoint(7).unwrap();
    assert_eq!(pending(), 5, "an unmoved checkpoint changes nothing");
    published(9, 20);
    assert_eq!(pending(), 0);
}

#[test]
fn refresh_folder_refreshes_cached_ontology_when_adopting_another_writers_manifest() {
    use relate_core::tokens::WorkspaceCharge;
    use relate_core::CancelToken;

    let ontology_doc = |id: &str| {
        format!(
            "schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\nid: {id}\nversion: \"1\"\nnodes:\n  person:\n    label: Person\n    properties:\n      name: {{ type: STRING, key: true }}\n"
        )
    };

    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    seed(&*vfs);
    atomic_write(&*vfs, "ontology.yaml", ontology_doc("ont-v1").as_bytes()).unwrap();

    let writer_seen = Arc::new(Mutex::new(Vec::new()));
    let writer = on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::new().seeing(Arc::clone(&writer_seen))),
    );
    let written = open(&writer);
    crate::checkpoint_at(&writer, &written, 1, 10, None, &[]).unwrap();

    let follower_seen = Arc::new(Mutex::new(Vec::new()));
    let follower = on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::new().seeing(Arc::clone(&follower_seen))),
    );
    open(&follower);
    follower_seen.lock().unwrap().clear();

    atomic_write(&*vfs, "ontology.yaml", ontology_doc("ont-v2").as_bytes()).unwrap();
    let writer2 = on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::new().seeing(Arc::clone(&writer_seen))),
    );
    let written2 = open(&writer2);
    crate::checkpoint_at(&writer2, &written2, 2, 20, None, &[]).unwrap();

    follower
        .follow_checkpoint(crate::published_checkpoint_lsn(&follower).unwrap())
        .unwrap();
    crate::check_folder_commit(
        &follower,
        &crate::PendingWrites {
            nodes: &[],
            rels: &[],
            deleted: &[],
        },
        &CancelToken::new(),
        &mut WorkspaceCharge::empty(),
    )
    .unwrap();
    let seen = std::mem::take(&mut *follower_seen.lock().unwrap());
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["id"], "ont-v2");

    vfs.remove_file("ontology.yaml").unwrap();
    let writer3 = on_vfs(
        Arc::clone(&vfs),
        Arc::new(LineCodec::new().seeing(Arc::clone(&writer_seen))),
    );
    let written3 = open(&writer3);
    crate::checkpoint_at(&writer3, &written3, 3, 30, None, &[]).unwrap();

    follower.refresh_folder().unwrap();
    crate::check_folder_commit(
        &follower,
        &crate::PendingWrites {
            nodes: &[],
            rels: &[],
            deleted: &[],
        },
        &CancelToken::new(),
        &mut WorkspaceCharge::empty(),
    )
    .unwrap();
    assert!(follower_seen.lock().unwrap().is_empty());
}

#[test]
fn rel_identity_roundtrips_and_rejects_legacy_shape() {
    use super::identity::RelIdentity;

    let encoded = RelIdentity::encode("Person/Ada \"1\"", "KNOWS,WELL", "Person/[Grace]", 3);
    let parsed = RelIdentity::parse(&encoded).unwrap();
    assert_eq!(
        parsed,
        RelIdentity {
            start: "Person/Ada \"1\"".to_string(),
            rel_type: "KNOWS,WELL".to_string(),
            end: "Person/[Grace]".to_string(),
            ordinal: 3,
        }
    );
    assert_eq!(RelIdentity::parse("legacy\u{1}KNOWS\u{1}end\u{1}{}"), None);
}
