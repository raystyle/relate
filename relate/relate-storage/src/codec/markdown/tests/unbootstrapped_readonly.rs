//! Read-only loading of never-bootstrapped markdown vaults (zero disk
//! mutations): native URI admission, evidence probing, error preservation,
//! caller-supplied VFS read-only open, and deferred bootstrap publication on
//! writable opens.

use std::path::Path;
use std::sync::Arc;

use relate_test_support::fs_snapshot::snapshot_tree;
use relate_test_support::markdown_vault::seed_markdown_wikilink_vault;
use relate_test_support::write_file;

use super::{open_markdown, read_manifest};
use crate::{
    open_store_readonly, parse_uri_opening, parse_uri_opening_with_config, CodecOpenConfig,
    MarkdownBodyProperties, MemoryVfs, OpenMode, SnapshotCodecKind, StoreTarget, Vfs,
    LEGACY_LOCK_MARKER, LOCK_MARKER,
};

#[test]
fn unbootstrapped_native_vault_opens_readonly_with_zero_disk_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    let before = snapshot_tree(&vault);

    let target = parse_uri_opening(vault.to_str().unwrap(), None, None, true).unwrap();
    assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Markdown);
    assert!(target.wal_is_memory());
    assert!(target.filesystem_dir().is_some());

    let (graph, wal) = open_store_readonly::<relate_executor::Graph>(&target).unwrap();
    assert_eq!(graph.live_node_count(), 2);
    assert_eq!(wal.lsn, 0);
    drop((graph, wal, target));

    assert_eq!(
        snapshot_tree(&vault),
        before,
        "read-only open of an unbootstrapped vault must create nothing on disk"
    );
}

#[test]
fn unbootstrapped_vault_evidence_admits_ontology_files_and_store_config() {
    type VaultSetup = fn(&Path);
    let cases: [(&str, VaultSetup); 4] = [
        ("ontology.yaml", |root| {
            write_file(
                &root.join("ontology.yaml"),
                b"version: \"1\"\nnodes: []\nrelationships: []\n",
            );
        }),
        ("ontology.json", |root| {
            write_file(
                &root.join("ontology.json"),
                br#"{"version":"1","nodes":[],"relationships":[]}"#,
            );
        }),
        ("relate.yaml folder.ontology", |root| {
            write_file(
                &root.join("relate.yaml"),
                b"version: 1\nfolder:\n  ontology: schema/custom.yaml\n",
            );
            write_file(
                &root.join("schema/custom.yaml"),
                b"version: \"1\"\nnodes: []\nrelationships: []\n",
            );
        }),
        ("relate.yaml markdown.ontology", |root| {
            write_file(
                &root.join("relate.yaml"),
                b"version: 1\nmarkdown:\n  ontology: schema/custom.yaml\n",
            );
            write_file(
                &root.join("schema/custom.yaml"),
                b"version: \"1\"\nnodes: []\nrelationships: []\n",
            );
        }),
    ];
    for (label, setup) in cases {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        setup(&vault);
        let before = snapshot_tree(&vault);

        let target = parse_uri_opening(vault.to_str().unwrap(), None, None, true)
            .unwrap_or_else(|e| panic!("{label} should admit unbootstrapped read-only open: {e}"));
        assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Markdown);
        assert!(target.wal_is_memory());
        assert_eq!(snapshot_tree(&vault), before, "{label} wrote to disk");
    }
}

#[test]
fn explicit_markdown_request_admits_empty_dir_readonly_without_writes() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("empty_vault");
    std::fs::create_dir_all(&vault).unwrap();

    let target = parse_uri_opening(
        vault.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
        true,
    )
    .unwrap();
    assert_eq!(target.snapshot_codec(), SnapshotCodecKind::Markdown);
    assert!(target.wal_is_memory());

    let (graph, _wal) = open_store_readonly::<relate_executor::Graph>(&target).unwrap();
    assert_eq!(graph.live_node_count(), 0);
    assert!(snapshot_tree(&vault).is_empty());
}

fn assert_readonly_requires_existing_db(path: &Path, wal_dir: Option<&Path>) {
    let err = parse_uri_opening(
        path.to_str().unwrap(),
        wal_dir.map(Path::to_path_buf),
        None,
        true,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("read-only open requires an existing database at"),
        "{err}"
    );
}

#[test]
fn non_vault_missing_and_regular_file_paths_keep_existing_readonly_errors() {
    let dir = tempfile::tempdir().unwrap();

    // Missing path.
    let missing = dir.path().join("missing");
    assert_readonly_requires_existing_db(&missing, None);

    // Regular file is never admitted as an unbootstrapped vault; it falls
    // through to the existing native read-only path unchanged (ENOTDIR on
    // Unix during legacy marker lstat, or the lease_readonly non-dir refusal).
    let file = dir.path().join("not_a_dir");
    write_file(&file, b"hello");
    let err = parse_uri_opening(file.to_str().unwrap(), None, None, true).unwrap_err();
    match &err {
        relate_core::Error::Io(_) => {}
        relate_core::Error::Storage(msg)
            if msg.contains("read-only open requires an existing database at") => {}
        other => panic!("unexpected error for regular file: {other:?}"),
    }

    // Empty dir without explicit markdown request.
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert_readonly_requires_existing_db(&empty, None);

    // Directory with only non-node entries: .txt, reserved view index.md, hidden .secret.md.
    let noise = dir.path().join("noise");
    write_file(&noise.join("notes.txt"), b"text");
    write_file(&noise.join("index.md"), b"# generated view");
    write_file(&noise.join(".hidden/note.md"), b"hidden");
    assert_readonly_requires_existing_db(&noise, None);
}

#[test]
fn classic_evidence_root_markdown_envelope_and_legacy_markers_preserve_errors() {
    let dir = tempfile::tempdir().unwrap();

    // Classic store evidence without a lock marker is not admitted as markdown.
    let classic = dir.path().join("classic");
    write_file(&classic.join("graph.json"), b"{}");
    write_file(&classic.join("Note.md"), b"---\nname: Note\n---\n");
    assert_readonly_requires_existing_db(&classic, None);
    let err = parse_uri_opening(
        classic.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
        true,
    )
    .unwrap_err();
    assert!(err.to_string().contains("mixed snapshot codecs"), "{err}");

    // Root manifest.json naming markdown is refused by resolve_codec.
    let bad_env = dir.path().join("bad_env");
    write_file(&bad_env.join("Note.md"), b"---\nname: Note\n---\n");
    write_file(
        &bad_env.join("manifest.json"),
        br#"{"codec":"markdown","version":1}"#,
    );
    let err = parse_uri_opening(bad_env.to_str().unwrap(), None, None, true).unwrap_err();
    assert!(
        err.to_string().contains("names the markdown codec"),
        "{err}"
    );

    // Legacy ownership marker preserves the ADR-0738 refusal.
    let legacy = dir.path().join("legacy");
    write_file(&legacy.join("Note.md"), b"---\nname: Note\n---\n");
    write_file(&legacy.join(LEGACY_LOCK_MARKER), b"root");
    let err = parse_uri_opening(legacy.to_str().unwrap(), None, None, true).unwrap_err();
    assert!(err.to_string().contains(LEGACY_LOCK_MARKER), "{err}");
}

#[test]
fn nested_unbootstrapped_vault_and_explicit_wal_dir_are_not_admitted() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("parent");
    let child = seed_markdown_wikilink_vault(&parent);
    write_file(&parent.join(LOCK_MARKER), b"root");

    let err = parse_uri_opening(child.to_str().unwrap(), None, None, true).unwrap_err();
    assert!(err.to_string().contains("nested"), "{err}");

    // Explicit wal_dir bypasses unbootstrapped admission.
    let standalone = seed_markdown_wikilink_vault(dir.path());
    assert_readonly_requires_existing_db(&standalone, Some(&dir.path().join("external_wal")));
}

#[cfg(unix)]
#[test]
fn symlinked_node_file_surfaces_vault_symlink_refusal_and_non_node_symlink_is_skipped() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    write_file(&outside.join("secret.md"), b"---\nname: Secret\n---\n");

    // A non-node symlink directory is skipped (never followed) and does not admit.
    let non_node = dir.path().join("non_node");
    std::fs::create_dir_all(&non_node).unwrap();
    symlink(&outside, non_node.join("linked_dir")).unwrap();
    assert_readonly_requires_existing_db(&non_node, None);

    // A symlink whose name is a node file (.md) counts as evidence so the walk
    // surfaces its typed symlink refusal.
    let node_link = dir.path().join("node_link");
    std::fs::create_dir_all(&node_link).unwrap();
    symlink(outside.join("secret.md"), node_link.join("Secret.md")).unwrap();
    let target = parse_uri_opening(node_link.to_str().unwrap(), None, None, true).unwrap();
    let err = open_store_readonly::<relate_executor::Graph>(&target)
        .err()
        .expect("symlinked node file must be refused by the vault walk");
    assert!(err.to_string().contains("symlink"), "{err}");
}

#[test]
fn unbootstrapped_readonly_vault_accepts_markdown_body_config_without_explicit_codec() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    let before = snapshot_tree(&vault);

    let bodies = MarkdownBodyProperties::parse("summary").unwrap();
    let target = parse_uri_opening_with_config(
        vault.to_str().unwrap(),
        None,
        None,
        true,
        Some(CodecOpenConfig::MarkdownBodies(bodies)),
    )
    .unwrap();
    let (graph, _wal) = open_store_readonly::<relate_executor::Graph>(&target).unwrap();
    assert_eq!(graph.live_node_count(), 2);
    assert_eq!(snapshot_tree(&vault), before);
}

#[test]
fn caller_supplied_vfs_opens_unbootstrapped_markdown_readonly_without_mutations() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    crate::vfs::atomic_write(&*vfs, "Person/Ada.md", b"---\nname: Ada\n---\nHello").unwrap();

    let target = StoreTarget::from_vfs_with_codec_opening(
        Arc::clone(&vfs),
        SnapshotCodecKind::Markdown,
        OpenMode::ReadOnly,
        None,
    )
    .unwrap();
    assert!(target.wal_is_memory());

    let (graph, wal) = open_store_readonly::<relate_executor::Graph>(&target).unwrap();
    assert_eq!(graph.live_node_count(), 1);
    assert_eq!(wal.lsn, 0);
    assert_eq!(
        vfs.list_dir("").unwrap(),
        vec!["Person".to_string()],
        "read-only VFS open must leave zero new top-level entries on the caller's VFS"
    );
}

#[test]
fn caller_supplied_vfs_bootstrapped_markdown_without_wal_opens_as_an_empty_log() {
    // A caller VFS holding a published markdown sidecar manifest and nothing
    // under its WAL prefix (`wal`; the sidecar's native `.relate/wal` is not
    // what a caller-supplied VFS reads) is a bootstrapped store with no WAL
    // segment — never an unbootstrapped vault — so it opens as an empty log at
    // the checkpoint (ADR-0884) rather than attaching an empty virtual WAL.
    // A VFS lists a missing directory as empty, so the two are one case here.
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    drop(open_markdown(&vault).unwrap());
    let durable_vfs: Arc<dyn Vfs> = Arc::new(crate::NativeVfs::new(vault));
    let target = StoreTarget::from_vfs_with_codec_opening(
        Arc::clone(&durable_vfs),
        SnapshotCodecKind::Markdown,
        OpenMode::ReadOnly,
        None,
    )
    .unwrap();
    assert!(!target.wal_is_memory());
    // A bootstrapped vault has a published manifest, so a missing WAL is an
    // empty log at the checkpoint (ADR-0884), not an unbootstrapped store.
    open_store_readonly::<relate_executor::Graph>(&target)
        .expect("bootstrapped durable markdown VFS without WAL opens as an empty log");

    // Likewise, a VFS holding WAL segments under `.relate/wal` (native layout)
    // is not unbootstrapped and must not silently attach an empty virtual WAL.
    let native_wal_vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    crate::vfs::atomic_write(&*native_wal_vfs, "Person/Ada.md", b"---\nname: Ada\n---\n").unwrap();
    crate::Wal::open(
        Arc::clone(&native_wal_vfs),
        crate::codec::sidecar::WAL_DIR,
        0,
    )
    .unwrap();
    let target = StoreTarget::from_vfs_with_codec_opening(
        Arc::clone(&native_wal_vfs),
        SnapshotCodecKind::Markdown,
        OpenMode::ReadOnly,
        None,
    )
    .unwrap();
    let err = open_store_readonly::<relate_executor::Graph>(&target)
        .err()
        .expect("markdown VFS with .relate/wal segments must not attach a virtual empty WAL");
    assert!(
        err.to_string()
            .contains("read-only open requires an existing WAL"),
        "{err}"
    );
}

#[test]
fn writable_open_still_publishes_bootstrap_manifest_via_deferred_action() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());

    let (target, graph) = open_markdown(&vault).unwrap();
    assert_eq!(graph.live_node_count(), 2);
    assert!(
        read_manifest(&target).unwrap().is_some(),
        "writable open must still publish the bootstrap sidecar manifest"
    );
}
