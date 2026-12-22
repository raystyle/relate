//! End-to-end Rust API tests for ADR-0807: read-only and ephemeral opens of
//! never-bootstrapped markdown vaults load directly into memory with zero disk
//! mutations, while follow mode, clone, and legacy/safety guards keep their
//! documented contracts.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::common;
use common::rows::{column_strings, row, text};
use common::store::{preview_rows, write_store_config};
use common::values::string;
use common::vault::{committed_vault, vault_note, ONTOLOGY};
use relate::test_opts::writable;
use relate::{
    CloneOptions, Database, Error, OpenMode, OpenOptions, PreviewFeatures, SnapshotCodecKind, Value,
};
use relate_storage::{MemoryVfs, Vfs, LEGACY_LOCK_MARKER, LOCK_MARKER, WRITER_LEASE};
use relate_test_support::fs_snapshot::{snapshot_tree, EntrySnapshot};
use relate_test_support::markdown_vault::seed_markdown_wikilink_vault;
use relate_test_support::uri;

const LEGACY_ENGINE_DIR: &str = ".cypherlite";

fn assert_wikilink_vault_readable(db: &Database) {
    let mut conn = db.connect().unwrap();
    let names = conn
        .query("MATCH (p:Person) RETURN p.name AS name ORDER BY name")
        .unwrap();
    assert_eq!(names.rows, vec![vec![string("Ada")], vec![string("Grace")]]);

    let edges = conn
        .query("MATCH (a:Person)-[r:KNOWS]->(b:Person) RETURN a.name, b.name")
        .unwrap();
    assert_eq!(edges.rows, vec![vec![string("Ada"), string("Grace")]]);

    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'Ada'}) RETURN p.body AS body"
        ),
        vec![string("Analytical engine pioneer.")]
    );
}

fn assert_write_refused(db: &Database) {
    let err = db
        .connect()
        .unwrap()
        .execute("CREATE (:Person {name: 'Mary'})")
        .expect_err("read-only / ephemeral open must refuse writes");
    assert!(
        matches!(err, Error::Semantic(ref msg) if msg.contains("WriteOnReadOnlyAccessDatabase")),
        "expected WriteOnReadOnlyAccessDatabase, got: {err}"
    );
}

#[test]
fn unbootstrapped_vault_read_only_queries_refuses_writes_and_promote_with_zero_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    let before = snapshot_tree(&vault);

    let db = Database::open_read_only(uri(&vault)).unwrap();
    assert_wikilink_vault_readable(&db);
    assert_write_refused(&db);

    let checkpoint_err = db
        .checkpoint()
        .expect_err("read-only open must refuse checkpoint");
    assert!(
        matches!(
            checkpoint_err,
            Error::Semantic(ref msg) if msg.contains("WriteOnReadOnlyAccessDatabase")
        ),
        "expected WriteOnReadOnlyAccessDatabase on checkpoint, got: {checkpoint_err}"
    );

    let promote_err = db
        .promote()
        .expect_err("non-follow read-only open must refuse promote()");
    assert!(
        matches!(
            promote_err,
            Error::Semantic(ref msg)
                if msg.contains("promote cannot make a read-only open the writer")
        ),
        "expected promote refusal on promote(), got: {promote_err}"
    );

    drop(db);
    assert_eq!(
        snapshot_tree(&vault),
        before,
        "Database::open_read_only must leave zero disk mutations on an unbootstrapped vault"
    );
}

#[test]
fn unbootstrapped_vault_ephemeral_queries_refuses_writes_and_survives_source_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    let before = snapshot_tree(&vault);

    let db = Database::open_ephemeral(uri(&vault)).unwrap();
    assert_eq!(
        snapshot_tree(&vault),
        before,
        "Database::open_ephemeral must leave zero disk mutations while open"
    );
    assert_wikilink_vault_readable(&db);
    assert_write_refused(&db);

    // Deleting the entire source directory underneath must not affect the
    // in-memory ephemeral handle.
    fs::remove_dir_all(&vault).unwrap();
    assert!(!vault.exists());
    assert_wikilink_vault_readable(&db);
}

#[test]
fn unbootstrapped_vault_follow_mode_fails_with_semantic_error_and_zero_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    let before = snapshot_tree(&vault);

    let err = Database::open_with(
        uri(&vault),
        OpenOptions {
            mode: OpenMode::Follow,
            ..OpenOptions::default()
        },
    )
    .err()
    .expect("OpenMode::Follow on an unbootstrapped vault must fail");
    assert!(
        matches!(err, Error::Semantic(ref msg) if msg.contains("WAL") && msg.contains("bootstrapped store")),
        "expected semantic error mentioning WAL / bootstrapped store, got: {err}"
    );
    assert_eq!(
        snapshot_tree(&vault),
        before,
        "refused OpenMode::Follow must leave zero disk mutations"
    );
}

fn assert_schema_installed(db: &Database, label: &str, mode: OpenMode) {
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (p:Person) RETURN p.title AS title"),
        vec![string("Ada")],
        "{label} ({mode:?}): node loaded"
    );
    let names = column_strings(
        &mut conn,
        "SHOW INDEXES YIELD name RETURN name ORDER BY name",
    );
    assert!(
        names.iter().any(|n| n == "title_range") && names.iter().any(|n| n == "embedding_vec"),
        "{label} ({mode:?}): expected committed indexes, got {names:?}"
    );
    let gt_text = text(
        &mut conn,
        "SHOW CURRENT GRAPH TYPE YIELD specification RETURN specification",
    );
    assert!(
        gt_text.contains("Person") && gt_text.contains("KNOWS"),
        "{label} ({mode:?}): expected graph type from ontology, got {gt_text}"
    );
}

fn assert_ontology_document_served(db: &Database, label: &str, mode: OpenMode) {
    let mut conn = db.connect().unwrap();
    let doc_text = text(
        &mut conn,
        "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
    );
    assert!(
        doc_text.contains("\"id\":\"vault-schema\""),
        "{label} ({mode:?}): expected vault-schema ontology, got {doc_text}"
    );
}

#[test]
fn unbootstrapped_vault_with_committed_ontology_loads_schema_in_readonly_and_ephemeral() {
    type VaultSetup = fn(&Path);
    let cases: [(&str, VaultSetup); 3] = [
        ("ontology.yaml", |vault| {
            committed_vault(vault, "ontology.yaml");
        }),
        ("ontology.json", |vault| {
            vault_note(vault, "Person", "Ada");
            let json = relate_ontology::render_ontology_document(
                ONTOLOGY.as_bytes(),
                relate_ontology::DocumentFormat::Json,
            )
            .unwrap();
            fs::write(vault.join("ontology.json"), json).unwrap();
        }),
        ("relate.yaml markdown.ontology", |vault| {
            committed_vault(vault, "schema/custom.yaml");
            write_store_config(
                vault,
                "version: 1\nmarkdown:\n  ontology: schema/custom.yaml\n",
            );
        }),
    ];

    for (label, setup) in cases {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        fs::create_dir_all(&vault).unwrap();
        setup(&vault);
        let before = snapshot_tree(&vault);

        for mode in [OpenMode::ReadOnly, OpenMode::Ephemeral] {
            type OntologyCheck = fn(&Database, &str, OpenMode);
            let checks: [(&str, Option<&str>, OntologyCheck); 2] = [
                ("plain", None, assert_schema_installed),
                ("preview", Some("ontology"), assert_ontology_document_served),
            ];
            for (phase, preview_spec, check) in checks {
                let preview = match preview_spec {
                    Some(spec) => PreviewFeatures::parse_named("test", spec).features(),
                    None => PreviewFeatures::default(),
                };
                let db = Database::open_with(
                    uri(&vault),
                    OpenOptions {
                        mode,
                        preview,
                        ..OpenOptions::default()
                    },
                )
                .unwrap_or_else(|e| panic!("{label} ({mode:?}) {phase} open failed: {e}"));
                check(&db, label, mode);
                drop(db);
                assert_eq!(
                    snapshot_tree(&vault),
                    before,
                    "{label} ({mode:?}) {phase} open mutated disk"
                );
            }
        }
    }
}

fn assert_clone_copy(
    vault: &Path,
    before: &BTreeMap<String, EntrySnapshot>,
    dst: &Path,
    label: &str,
) {
    Database::clone(uri(vault), uri(dst), CloneOptions::default()).unwrap();
    assert_eq!(
        snapshot_tree(vault),
        *before,
        "clone to {label} must not mutate unbootstrapped source"
    );
    let reader = Database::open_read_only(uri(dst)).unwrap();
    assert_wikilink_vault_readable(&reader);
    assert_eq!(preview_rows(&reader), ["relate.preview.ontology"]);
}

#[test]
fn clone_from_unbootstrapped_vault_to_bundle_and_directory_leaves_source_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_markdown_wikilink_vault(dir.path());
    fs::write(vault.join("ontology.yaml"), ONTOLOGY).unwrap();
    let config = "version: 1\npreview:\n  - ontology\n";
    write_store_config(&vault, config);
    let before = snapshot_tree(&vault);

    // 1. Clone to a native directory (markdown destination carries committed files).
    let dst_dir = dir.path().join("cloned-dir");
    assert_clone_copy(&vault, &before, &dst_dir, "directory");
    assert_eq!(
        fs::read(dst_dir.join("ontology.yaml")).unwrap(),
        ONTOLOGY.as_bytes(),
        "directory clone carries committed ontology.yaml verbatim"
    );
    assert_eq!(
        fs::read(dst_dir.join(relate_core::STORE_CONFIG_FILE)).unwrap(),
        config.as_bytes(),
        "directory clone carries relate.yaml verbatim"
    );

    // 2. Clone to a `.rl` bundle.
    let dst_bundle = dir.path().join("cloned.rl");
    assert_clone_copy(&vault, &before, &dst_bundle, ".rl bundle");
    assert!(dst_bundle.is_file());
}

#[test]
fn explicit_markdown_codec_admits_empty_dir_readonly_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let db = Database::open_with(
        uri(&empty),
        OpenOptions {
            mode: OpenMode::ReadOnly,
            snapshot_codec: Some(SnapshotCodecKind::Markdown),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        row(&mut db.connect().unwrap(), "MATCH (n) RETURN count(n) AS c"),
        vec![Value::Int(0)]
    );
    drop(db);
    assert!(
        snapshot_tree(&empty).is_empty(),
        "explicit markdown read-only open on empty dir must create nothing"
    );
}

#[test]
fn implicit_readonly_refuses_empty_dir_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    assert_readonly_refused_without_mutations(
        &empty,
        None,
        "read-only open requires an existing database at",
        "empty dir without explicit markdown codec",
    );
}

#[test]
fn implicit_readonly_refuses_non_markdown_dir_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let non_md = dir.path().join("non_md");
    fs::create_dir_all(&non_md).unwrap();
    fs::write(non_md.join("readme.txt"), "just text").unwrap();
    fs::write(non_md.join("data.json"), r#"{"hello":"world"}"#).unwrap();
    assert_readonly_refused_without_mutations(
        &non_md,
        None,
        "read-only open requires an existing database at",
        "non-markdown dir",
    );
}

fn assert_readonly_refused_without_mutations(
    dir: &Path,
    codec: Option<SnapshotCodecKind>,
    expected_phrase: &str,
    context: &str,
) {
    let before = snapshot_tree(dir);
    let err = Database::open_with(
        uri(dir),
        OpenOptions {
            mode: OpenMode::ReadOnly,
            snapshot_codec: codec,
            ..OpenOptions::default()
        },
    )
    .err()
    .unwrap_or_else(|| panic!("{context} must be refused"));
    assert!(
        matches!(&err, Error::Storage(msg) if msg.contains(expected_phrase)),
        "expected Storage error for {context} containing {expected_phrase:?}, got: {err:?}"
    );
    assert_eq!(snapshot_tree(dir), before);
}

#[test]
fn legacy_sidecar_dir_is_refused_readonly_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_sidecar = dir.path().join("legacy_sidecar");
    {
        vault_note(&legacy_sidecar, "Person", "Ada");
        let db = Database::open_with(
            uri(&legacy_sidecar),
            OpenOptions {
                snapshot_codec: Some(SnapshotCodecKind::Markdown),
                ..OpenOptions::default()
            },
        )
        .unwrap();
        db.checkpoint().unwrap();
    }
    let engine_dir = SnapshotCodecKind::Markdown
        .engine_dir()
        .expect("markdown codec declares an engine dir");
    fs::rename(
        legacy_sidecar.join(engine_dir),
        legacy_sidecar.join(LEGACY_ENGINE_DIR),
    )
    .unwrap();
    assert_readonly_refused_without_mutations(
        &legacy_sidecar,
        None,
        LEGACY_ENGINE_DIR,
        "legacy .cypherlite/ sidecar",
    );
}

#[test]
fn legacy_lock_marker_is_refused_readonly_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_lock = dir.path().join("legacy_lock");
    vault_note(&legacy_lock, "Person", "Ada");
    fs::write(legacy_lock.join(LEGACY_LOCK_MARKER), b"root").unwrap();
    assert_readonly_refused_without_mutations(
        &legacy_lock,
        None,
        LEGACY_LOCK_MARKER,
        "legacy .cypherlite.lock marker",
    );
}

#[test]
fn classic_graph_json_alongside_markdown_is_refused_readonly_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let classic_mix = dir.path().join("classic_mix");
    vault_note(&classic_mix, "Person", "Ada");
    fs::write(classic_mix.join("graph.json"), "{}").unwrap();
    assert_readonly_refused_without_mutations(
        &classic_mix,
        None,
        "read-only open requires an existing database at",
        "classic graph.json alongside .md",
    );
    assert_readonly_refused_without_mutations(
        &classic_mix,
        Some(SnapshotCodecKind::Markdown),
        "mixed snapshot codecs",
        "explicit markdown with graph.json",
    );
}

#[cfg(unix)]
#[test]
fn symlinked_markdown_file_is_refused_readonly_without_mutations() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    vault_note(&outside, "Person", "Secret");

    let symlink_vault = dir.path().join("symlink_vault");
    fs::create_dir_all(&symlink_vault).unwrap();
    symlink(
        outside.join("Person/Secret.md"),
        symlink_vault.join("Secret.md"),
    )
    .unwrap();
    assert_readonly_refused_without_mutations(
        &symlink_vault,
        None,
        "symlink",
        "symlinked .md file",
    );
}

#[test]
fn nested_markdown_dir_inside_bootstrapped_db_is_refused_readonly_without_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let parent_db = dir.path().join("parent_db");
    {
        let db = Database::open_with(uri(&parent_db), writable()).unwrap();
        db.connect().unwrap().execute("CREATE (:Root)").unwrap();
    }
    let nested = parent_db.join("nested_vault");
    vault_note(&nested, "Person", "Ada");
    assert_readonly_refused_without_mutations(
        &nested,
        None,
        "nested under persistent storage identity",
        "nested .md dir inside a bootstrapped DB",
    );
}

#[test]
fn repo_docs_adr_vault_opens_readonly_and_ephemeral_without_mutating_docs() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    assert!(
        docs.join("ontology.yaml").is_file(),
        "expected repo docs/ontology.yaml at {}",
        docs.display()
    );
    let engine_markers = [
        SnapshotCodecKind::Markdown
            .engine_dir()
            .expect("markdown codec declares an engine dir"),
        LOCK_MARKER,
        WRITER_LEASE,
    ];
    let assert_no_engine_markers = |phase: &str| {
        for marker in engine_markers {
            assert!(
                !docs.join(marker).exists(),
                "{phase}: docs/{marker} must not exist"
            );
        }
    };
    assert_no_engine_markers("before open");

    let ro = Database::open_read_only(uri(&docs)).unwrap();
    let ro_count = {
        let mut conn = ro.connect().unwrap();
        let count = common::rows::count(&mut conn, "MATCH (a:adr) RETURN count(a) AS c");
        assert!(count > 0, "expected ADR nodes in docs/, got {count}");
        count
    };
    assert_write_refused(&ro);
    drop(ro);

    let eph = Database::open_ephemeral(uri(&docs)).unwrap();
    {
        let mut conn = eph.connect().unwrap();
        assert_eq!(
            common::rows::count(&mut conn, "MATCH (a:adr) RETURN count(a) AS c"),
            ro_count
        );
    }
    drop(eph);

    assert_no_engine_markers("after read-only / ephemeral open");
}

#[test]
fn caller_supplied_vfs_opens_unbootstrapped_markdown_readonly_without_mutations() {
    let vfs: Arc<dyn Vfs> = Arc::new(MemoryVfs::new());
    relate_storage::atomic_write(&*vfs, "Person/Ada.md", b"---\nname: Ada\n---\nHello").unwrap();

    let db = Database::open_vfs(
        Arc::clone(&vfs),
        OpenOptions {
            mode: OpenMode::ReadOnly,
            snapshot_codec: Some(SnapshotCodecKind::Markdown),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (p:Person) RETURN p.name AS name"),
        vec![string("Ada")]
    );
    assert_write_refused(&db);
    drop((conn, db));

    let checkpoint_image = SnapshotCodecKind::Markdown.checkpoint_image();
    assert!(
        !vfs.exists(checkpoint_image).unwrap(),
        "read-only open_vfs must not create {checkpoint_image}"
    );
    assert_eq!(
        vfs.list_dir("").unwrap(),
        vec!["Person".to_string()],
        "read-only open_vfs must leave zero new top-level entries in VFS"
    );
}
