use super::*;
use crate::Manifest;
use std::sync::Arc;

const LEGACY_MANIFEST: &str = r#"{"format_version":3,"next_node_id":0,"next_rel_id":0}"#;

#[test]
fn manifest_without_codec_decodes_as_parquet() {
    let manifest: Manifest = serde_json::from_str(LEGACY_MANIFEST).unwrap();
    assert_eq!(manifest.codec, SnapshotCodecKind::Parquet);
    let envelope: Envelope = serde_json::from_str(LEGACY_MANIFEST).unwrap();
    assert_eq!(envelope.codec, SnapshotCodecKind::Parquet);
}

#[test]
fn new_store_default_is_the_compiled_codec() {
    let expected = if cfg!(parquet_codec) {
        SnapshotCodecKind::Parquet
    } else {
        SnapshotCodecKind::Json
    };
    assert_eq!(SnapshotCodecKind::default(), expected);
    assert_eq!(crate::memory_store().snapshot_codec(), expected);
    let dir = tempfile::tempdir().unwrap();
    let target = crate::parse_uri(dir.path().join("db").to_str().unwrap()).unwrap();
    assert_eq!(target.snapshot_codec(), expected);
}

#[test]
fn cl_bundle_roundtrips_with_json_codec() {
    use relate_executor::RedoOp;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.rl");
    let uri = path.to_str().unwrap();
    let target = crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Json)).unwrap();
    assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Json);
    let (graph, mut wal) = crate::open_store::<relate_executor::Graph>(&target).unwrap();
    let create = |id: i64, label: &str| RedoOp::CreateNode {
        id,
        labels: Arc::new(vec![label.into()]),
        properties: std::sync::Arc::new(relate_core::PropertyMap::new()),
    };
    let first = vec![create(0, "Checkpointed")];
    wal.append_commit(1, &first).unwrap();
    graph.apply_redo(first, 1).unwrap();
    crate::checkpoint_with_lsn(&target, &graph, wal.lsn, None).unwrap();
    let cut = wal.rotate().unwrap();
    wal.recycle(cut).unwrap();
    wal.append_commit(2, &[create(1, "Replayed")]).unwrap();
    drop((wal, graph, target));

    assert!(path.is_file());
    let target = crate::parse_uri(uri).unwrap();
    assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Json);
    assert!(snapshot::object_exists(&target, json::GRAPH_JSON).unwrap());
    let (loaded, reopened) = crate::open_store::<relate_executor::Graph>(&target).unwrap();
    assert_eq!(reopened.lsn, 2);
    assert_eq!(loaded.live_node_count(), 2);
    assert_eq!(loaded.node(0).unwrap().labels(), ["Checkpointed"]);
    assert_eq!(loaded.node(1).unwrap().labels(), ["Replayed"]);
}

#[test]
fn a_root_envelope_naming_the_markdown_codec_is_refused() {
    // The markdown codec's manifest home is the `.relate/` sidecar
    // (ADR-0406 §3): a root manifest.json naming it is a never-written
    // state and fails closed like the mixed cases.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("manifest.json"), r#"{"codec":"markdown"}"#).unwrap();
    let error = crate::parse_uri(dir.path().to_str().unwrap())
        .expect_err("a root envelope naming markdown must not open");
    assert!(
        error.to_string().contains("mixed snapshot codecs"),
        "{error}"
    );
}

#[test]
fn read_envelope_refuses_a_root_envelope_naming_markdown_itself() {
    // The refusal lives in the one typed envelope reader, so every
    // caller — codec resolution, the cold `store_info` read, the LSN
    // reader — inherits the same error; a classic envelope still reads
    // through, proving the refusal is typed, not a blanket parse
    // failure.
    let target = crate::memory_store();
    crate::atomic_write(&*target.vfs(), "manifest.json", br#"{"codec":"markdown"}"#).unwrap();
    let error =
        read_envelope(&target).expect_err("a root envelope naming markdown must not read as one");
    assert_eq!(
        error,
        root_envelope_names_sidecar_codec(SnapshotCodecKind::Markdown)
    );
    crate::atomic_write(&*target.vfs(), "manifest.json", br#"{"codec":"json"}"#).unwrap();
    let envelope = read_envelope(&target)
        .expect("a classic root envelope still reads")
        .expect("the envelope is present");
    assert_eq!(envelope.codec, SnapshotCodecKind::Json);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn root_envelope_names_classic_separates_absence_errors_and_unrelated_manifests() {
    // No manifest.json at all: a benign absence, no classic evidence.
    let empty = tempfile::tempdir().unwrap();
    assert!(!root_envelope_names_classic(empty.path()));

    // A vault folder's own unrelated manifest.json — no `codec` member,
    // or one naming the markdown codec — is not engine evidence.
    for bytes in [
        br#"{"name":"my vault"}"#.as_slice(),
        br#"{"codec":"markdown"}"#.as_slice(),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("manifest.json"), bytes).unwrap();
        assert!(
            !root_envelope_names_classic(dir.path()),
            "unrelated manifest.json {bytes:?} must not be classic evidence"
        );
    }

    // An engine envelope naming a classic codec is evidence.
    let classic = tempfile::tempdir().unwrap();
    std::fs::write(
        classic.path().join("manifest.json"),
        r#"{"codec":"parquet","checkpoint_lsn":4}"#,
    )
    .unwrap();
    assert!(root_envelope_names_classic(classic.path()));

    // A manifest.json that cannot be read (here: a directory where the
    // file would be) is classic evidence, fail-closed: the pre-lease
    // guard refuses to create WAL engine state beside a manifest.json
    // it could not read, never folding the read error into "no
    // evidence".
    let unreadable = tempfile::tempdir().unwrap();
    std::fs::create_dir(unreadable.path().join("manifest.json")).unwrap();
    assert!(root_envelope_names_classic(unreadable.path()));

    // An oversized manifest.json is bounded before any byte is read
    // (the metadata-first policy its siblings apply) and fails closed
    // exactly like the unreadable one — never an unbounded read on the
    // open path.
    let oversized = tempfile::tempdir().unwrap();
    let mut bytes = vec![b' '; crate::snapshot::MAX_JSON_OBJECT as usize + 1];
    let prefix = br#"{"codec":"par""#;
    bytes[..prefix.len()].copy_from_slice(prefix);
    std::fs::write(oversized.path().join("manifest.json"), bytes).unwrap();
    assert!(root_envelope_names_classic(oversized.path()));
}

/// An evidence object whose stat fails for a reason other than absence — here
/// a symlink that loops onto itself, deterministic whatever the user — fails
/// the probe naming the path; it never reads as "no classic store". A
/// genuinely missing object, and a path under a `.rl` bundle file (its store
/// root is the file itself), still mean no evidence.
#[cfg(unix)]
#[test]
fn an_evidence_object_that_cannot_be_inspected_fails_the_probe_naming_its_path() {
    // Every root-layout object a probe stats: the envelope-only codecs'
    // payload objects and the Parquet families, derived from the vocabulary.
    let mut objects: Vec<&str> = SnapshotCodecKind::ALL
        .into_iter()
        // Every root-layout codec but Parquet (its families come from `Kind`
        // below): a codec added to the vocabulary is covered by construction.
        .filter(|kind| !kind.is_folder_store() && !matches!(kind, SnapshotCodecKind::Parquet))
        .flat_map(|kind| kind.checkpoint_objects().iter().copied())
        .filter(|object| *object != crate::snapshot::MANIFEST_JSON)
        .collect();
    objects.extend(
        crate::snapshot::Kind::ALL
            .into_iter()
            .flat_map(|kind| [kind.legacy_names()[0], kind.dir()]),
    );
    for object in objects {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join(object);
        std::os::unix::fs::symlink(&broken, &broken).unwrap();
        let error = has_classic_store_evidence_at(dir.path()).unwrap_err();
        let text = error.to_string();
        assert!(matches!(error, relate_core::Error::Storage(_)), "{text}");
        assert!(text.contains(object), "{object}: {text}");
        assert!(text.contains("cannot inspect store evidence"), "{text}");
    }
}

/// The two path-level callers carry the probe's error out of the open: a
/// read-only open and an explicit markdown request (the pre-lease guard)
/// both fail naming the evidence path instead of treating the directory as a
/// store with no classic evidence.
#[cfg(unix)]
#[test]
fn an_uninspectable_evidence_object_fails_the_open_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let broken = store.join(json::GRAPH_JSON);
    std::os::unix::fs::symlink(&broken, &broken).unwrap();
    for (mode, requested) in [
        (crate::OpenMode::ReadOnly, None),
        (
            crate::OpenMode::OpenOrCreate,
            Some(SnapshotCodecKind::Markdown),
        ),
    ] {
        let error = crate::open_uri::open_native_uri(&store, None, requested, mode, None)
            .err()
            .unwrap_or_else(|| panic!("{mode:?} opened a store with an uninspectable object"));
        let text = error.to_string();
        assert!(matches!(error, relate_core::Error::Storage(_)), "{text}");
        assert!(text.contains(json::GRAPH_JSON), "{mode:?}: {text}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_missing_evidence_object_still_means_no_classic_store() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!has_classic_store_evidence_at(dir.path()).unwrap());

    // A `.rl` bundle's store root is the file itself: every object path
    // under it is NotADirectory, a benign absence, never an open error.
    let bundle = dir.path().join("store.rl");
    std::fs::write(&bundle, b"not a directory").unwrap();
    assert!(!has_classic_store_evidence_at(&bundle).unwrap());

    // Real evidence still answers true.
    std::fs::write(dir.path().join(json::GRAPH_JSON), b"{}").unwrap();
    assert!(has_classic_store_evidence_at(dir.path()).unwrap());
}

#[test]
fn a_markdown_sidecar_beside_other_evidence_is_refused() {
    // The evidence set check (one codec per directory): a markdown
    // sidecar beside `graph.json` names two codecs and fails.
    use crate::codec::sidecar::{ENGINE_DIR, MANIFEST};
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(ENGINE_DIR)).unwrap();
    std::fs::write(dir.path().join(MANIFEST), r#"{"codec":"markdown"}"#).unwrap();
    std::fs::write(dir.path().join("graph.json"), "{}").unwrap();
    let error = crate::parse_uri(dir.path().to_str().unwrap())
        .expect_err("a markdown sidecar beside graph.json must not open");
    assert!(
        error
            .to_string()
            .contains("mixed snapshot codecs: directory has both markdown and json evidence"),
        "{error}"
    );
}

#[cfg(not(parquet_codec))]
mod without_parquet {
    use super::*;

    const UNAVAILABLE: &str =
        "parquet snapshot codec is not compiled into this build (enable the \"parquet\" feature)";

    fn assert_unavailable(error: Error) {
        assert_eq!(error, Error::Storage(UNAVAILABLE.into()));
        assert_eq!(
            error,
            crate::codec::codec_unavailable(crate::SnapshotCodecKind::Parquet)
        );
    }

    #[test]
    fn opening_a_parquet_directory_fails_closed() {
        let manifest_only = tempfile::tempdir().unwrap();
        std::fs::write(manifest_only.path().join("manifest.json"), LEGACY_MANIFEST).unwrap();
        let shards_only = tempfile::tempdir().unwrap();
        std::fs::create_dir(shards_only.path().join("nodes")).unwrap();
        let legacy_file = tempfile::tempdir().unwrap();
        std::fs::write(legacy_file.path().join("nodes.parquet"), b"PAR1").unwrap();
        for dir in [&shards_only, &legacy_file] {
            std::fs::write(dir.path().join(crate::LOCK_MARKER), crate::ROOT_ROLE).unwrap();
        }
        for dir in [&manifest_only, &shards_only, &legacy_file] {
            let error = crate::parse_uri(dir.path().to_str().unwrap())
                .expect_err("parquet store must not open");
            assert_unavailable(error);
        }
    }

    #[test]
    fn opening_a_parquet_bundle_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("graph.rl");
        let bundle = crate::BundleVfs::open_or_create(&path).unwrap();
        crate::atomic_write(&bundle, "manifest.json", LEGACY_MANIFEST.as_bytes()).unwrap();
        drop(bundle);
        let error =
            crate::parse_uri(path.to_str().unwrap()).expect_err("parquet bundle must not open");
        assert_unavailable(error);
    }

    #[test]
    fn explicit_parquet_request_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db");
        let bundle = dir.path().join("graph.rl");
        for uri in [":memory:", db.to_str().unwrap(), bundle.to_str().unwrap()] {
            let error = crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Parquet))
                .expect_err("explicit parquet must not open");
            assert_unavailable(error);
        }
        assert!(!db.exists());
        assert!(!bundle.exists());
    }

    #[test]
    fn explicit_parquet_memory_store_fails_closed() {
        let error = crate::memory_store_with_codec(SnapshotCodecKind::Parquet)
            .expect_err("parquet memory store must not open");
        assert_unavailable(error);
    }
}

#[test]
fn a_bare_rkyv_archive_refuses_an_explicit_markdown_request_at_the_guard() {
    // The guard's rows derive from the codec vocabulary, so the rkyv
    // row can no longer be silently absent: a directory carrying a
    // bare archive (no envelope, nothing else) refuses an explicit
    // markdown request at the pre-lease guard — before any WAL engine
    // state is created inside it — instead of at codec resolution,
    // after the lease has already materialized `.relate/wal`.
    // (`rkyv_evidence_refuses_a_mixed_store` pins the resolver's
    // evidence-set coherence over a full archive beside a JSON store;
    // this is the path-level guard's own rkyv row, and it needs no
    // rkyv feature — the row probes the object's presence.)
    use crate::codec::sidecar::ENGINE_DIR;
    use crate::codec::GRAPH_RKYV;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(GRAPH_RKYV), b"archive").unwrap();
    let error = crate::parse_uri_with_options(
        dir.path().to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .expect_err("an explicit markdown open over a bare archive must refuse at the guard");
    assert!(
        error
            .to_string()
            .contains("an explicit markdown open would create WAL engine state"),
        "{error}"
    );
    // The refusal fired before the lease: no WAL engine state exists.
    assert!(!dir.path().join(ENGINE_DIR).exists());
    assert!(!dir.path().join("wal").exists());
}
