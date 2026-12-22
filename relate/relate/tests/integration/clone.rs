//! Clone across the full dir/`.rl` matrix (ADR-0156, ADR-0282).

use std::fs;
use std::path::{Path, PathBuf};

use relate::test_opts::{count, read_only, set_fail_after_dest, writable};
use relate::{CloneOptions, Database, Error, OpenOptions, SnapshotCodecKind, Value};

use crate::common;
use common::store::{preview_rows, store_codec, write_store_config};
use relate_test_support::fs_snapshot::snapshot_tree;
use relate_test_support::{uri, walk_tree, ClearOnDrop};

fn seed_source(dir: &Path) -> PathBuf {
    let src = dir.join("src");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE ()").unwrap();
    drop(writer);
    src
}

/// Seed a directory source and clone it into a `.rl` bundle; returns
/// `(src, bundle)`.
fn seeded_bundle(dir: &Path) -> (PathBuf, PathBuf) {
    let src = seed_source(dir);
    let bundle = dir.join("backup.rl");
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    (src, bundle)
}

/// A fail-injected clone of `src` into `dst` fails after creating the
/// destination and removes what it created (ADR-0161).
fn assert_failed_clone_cleans_up(src: &Path, dst: &Path) {
    set_fail_after_dest(true);
    let err = Database::clone(uri(src), uri(dst), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("clone failed after creating the destination")),
        "{err}"
    );
    assert!(!dst.exists(), "failed clone left {dst:?}");
}

fn files(root: &Path) -> Vec<(String, u64)> {
    walk_tree(root, |path, rel| {
        (
            rel.to_owned(),
            std::fs::symlink_metadata(path).unwrap().len(),
        )
    })
}

fn person_names(db: &Database) -> Vec<Vec<Value>> {
    db.connect()
        .unwrap()
        .query("MATCH (n:Person) RETURN n.name ORDER BY n.name")
        .unwrap()
        .rows
}

#[test]
fn clone_beside_a_writer_is_a_frozen_cut() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Seed {name: 'ada'})")
        .unwrap();
    let before = files(&src);

    Database::clone(uri(&src), uri(&dst), CloneOptions::default()).unwrap();
    assert_eq!(files(&src), before, "clone wrote the source");

    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Later)")
        .unwrap();

    let cloned = Database::open_with(uri(&dst), read_only()).unwrap();
    assert_eq!(count(&cloned, "Seed"), 1);
    assert_eq!(count(&cloned, "Later"), 0);
    drop(cloned);

    let cloned = Database::open_with(uri(&dst), writable()).unwrap();
    cloned
        .connect()
        .unwrap()
        .execute("CREATE (:Clone)")
        .unwrap();
    assert_eq!(count(&cloned, "Clone"), 1);
    assert_eq!(count(&writer, "Clone"), 0);
    assert!(dst.join("wal").join("00000001.log").is_file());
}

#[test]
fn clone_reads_an_external_wal_and_writes_dest_wal() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let wal = dir.path().join("external-wal");
    let dst = dir.path().join("dst");
    let opts = OpenOptions {
        wal_dir: Some(wal.clone()),
        ..writable()
    };
    let writer = Database::open_with(uri(&src), opts).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    let source_files = files(&src);
    let wal_files = files(&wal);

    Database::clone(
        uri(&src),
        uri(&dst),
        CloneOptions {
            wal_dir: Some(wal.clone()),
            ..CloneOptions::default()
        },
    )
    .unwrap();

    assert_eq!(files(&src), source_files);
    assert_eq!(files(&wal), wal_files);
    assert!(dst.join("wal").join("00000001.log").is_file());
    assert_ne!(dst.join("wal"), wal);
    let cloned = Database::open_with(uri(&dst), read_only()).unwrap();
    assert_eq!(count(&cloned, "Seed"), 1);
}

#[test]
fn clone_rejects_memory_and_existing_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_source(dir.path());

    let out = dir.path().join("out");
    let err = Database::clone(":memory:", uri(&out), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("native directory or .rl bundle")),
        "{err}"
    );
    assert!(!out.exists());

    let err = Database::clone(uri(&src), ":memory:", CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("native directory or .rl bundle")),
        "{err}"
    );

    std::fs::create_dir(&out).unwrap();
    let err = Database::clone(uri(&src), uri(&out), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::DestinationExists { .. } if err.to_string().contains("already exists")),
        "{err}"
    );

    let err = Database::clone(uri(&src), uri(&src), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("source database")),
        "{err}"
    );
}

#[test]
fn clone_refuses_a_destination_under_a_missing_parent_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_source(dir.path());

    // The fail-closed pre-check cannot canonicalize a missing ancestor;
    // the refusal names the missing parent instead of relaying a bare OS
    // "No such file or directory".
    let dst = dir.path().join("missing").join("nested").join("dst");
    let err = Database::clone(uri(&src), uri(&dst), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("clone destination parent does not exist")),
        "{err}"
    );
    assert!(!dst.exists());
}

#[test]
fn failed_clone_removes_the_destination_it_created() {
    let _clear = ClearOnDrop::new(|| set_fail_after_dest(false));
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    let before = files(&src);

    assert_failed_clone_cleans_up(&src, &dst);
    assert_eq!(files(&src), before);
}

#[test]
fn dir_to_bundle_to_dir_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let bundle = dir.path().join("backup.rl");
    let restored = dir.path().join("restored");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer
        .connect()
        .unwrap()
        .execute("CREATE (a:Person {name: 'ada'})-[:KNOWS]->(b:Person {name: 'bob'})")
        .unwrap();

    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    assert!(bundle.is_file());

    // Capture the cut before the extra commit: the clone is frozen and
    // later commits are not followed.
    let expected = person_names(&writer);
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Person {name: 'cy'})")
        .unwrap();

    Database::clone(uri(&bundle), uri(&restored), CloneOptions::default()).unwrap();
    assert!(restored.is_dir());
    assert!(restored.join("wal").join("00000001.log").is_file());

    let db = Database::open_with(uri(&restored), read_only()).unwrap();
    assert_eq!(person_names(&db), expected);
    let rows = db
        .connect()
        .unwrap()
        .query("MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name")
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![vec![
            Value::String("ada".into()),
            Value::String("bob".into())
        ]]
    );
    drop(db);

    // The restored directory is a writable database of its own.
    let db = Database::open_with(uri(&restored), writable()).unwrap();
    db.connect()
        .unwrap()
        .execute("CREATE (:Person {name: 'dot'})")
        .unwrap();
    assert_eq!(count(&db, "Person"), 3);
    assert_eq!(count(&writer, "Person"), 3);
}

#[test]
fn bundle_to_bundle_copy() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let bundle = dir.path().join("backup.rl");
    let copy = dir.path().join("copy.rl");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    drop(writer);

    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    Database::clone(uri(&bundle), uri(&copy), CloneOptions::default()).unwrap();
    assert!(copy.is_file());
    let db = Database::open_with(uri(&copy), read_only()).unwrap();
    assert_eq!(count(&db, "Seed"), 1);
}

/// dir -> `.rl` -> dir keeps each hop's codec and the data (ADR-0282,
/// ADR-0163). The source is opened with `open_codec` (`None` is the build
/// default); each clone hop takes its `to_snapshot_format` override, and
/// each destination must record that hop's override or, absent one, the
/// previous hop's codec.
fn assert_clone_round_trip(
    open_codec: Option<SnapshotCodecKind>,
    to_bundle: Option<SnapshotCodecKind>,
    from_bundle: Option<SnapshotCodecKind>,
) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let bundle = dir.path().join("backup.rl");
    let restored = dir.path().join("restored");
    let source_codec = open_codec.unwrap_or_default();
    let bundle_codec = to_bundle.unwrap_or(source_codec);
    let restored_codec = from_bundle.unwrap_or(bundle_codec);
    let writer = Database::open_with(
        uri(&src),
        OpenOptions {
            snapshot_codec: open_codec,
            ..writable()
        },
    )
    .unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    writer.checkpoint().unwrap();
    assert_eq!(store_codec(&src), source_codec);
    drop(writer);

    Database::clone(
        uri(&src),
        uri(&bundle),
        CloneOptions {
            to_snapshot_format: to_bundle,
            ..CloneOptions::default()
        },
    )
    .unwrap();
    assert_eq!(store_codec(&bundle), bundle_codec);

    Database::clone(
        uri(&bundle),
        uri(&restored),
        CloneOptions {
            to_snapshot_format: from_bundle,
            ..CloneOptions::default()
        },
    )
    .unwrap();
    assert_eq!(store_codec(&restored), restored_codec);
    let db = Database::open_with(uri(&restored), read_only()).unwrap();
    assert_eq!(count(&db, "Seed"), 1);
}

#[test]
fn clone_preserves_the_json_codec_both_ways() {
    assert_clone_round_trip(Some(SnapshotCodecKind::Json), None, None);
}

#[cfg(feature = "parquet")]
#[test]
fn clone_preserves_the_default_parquet_codec_both_ways() {
    assert_clone_round_trip(None, None, None);
}

#[cfg(feature = "parquet")]
#[test]
fn clone_transcodes_json_to_parquet_and_back() {
    assert_clone_round_trip(
        Some(SnapshotCodecKind::Json),
        Some(SnapshotCodecKind::Parquet),
        Some(SnapshotCodecKind::Json),
    );
}

#[cfg(feature = "parquet")]
#[test]
fn clone_transcodes_parquet_to_json_and_back() {
    assert_clone_round_trip(
        Some(SnapshotCodecKind::Parquet),
        Some(SnapshotCodecKind::Json),
        Some(SnapshotCodecKind::Parquet),
    );
}

/// A requested codec this build does not include is `Error::Storage` from
/// the storage layer's availability check, raised before the destination is
/// created (ADR-0163 §3) — no partial destination is left behind.
#[cfg(not(feature = "parquet"))]
#[test]
fn an_uncompiled_codec_request_fails_before_the_destination_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_source(dir.path());
    let dst = dir.path().join("dst");
    let err = Database::clone(
        uri(&src),
        uri(&dst),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Parquet),
            ..CloneOptions::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("not compiled")),
        "{err}"
    );
    assert!(!dst.exists(), "unavailable codec left {dst:?}");
}

#[test]
fn existing_destination_is_refused_for_both_dest_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let (src, bundle) = seeded_bundle(dir.path());

    // Existing .rl destination.
    let err = Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::DestinationExists { .. } if err.to_string().contains("clone destination already exists")),
        "{err}"
    );

    // Existing directory destination.
    let out = dir.path().join("out");
    fs::create_dir(&out).unwrap();
    let err = Database::clone(uri(&bundle), uri(&out), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::DestinationExists { .. } if err.to_string().contains("clone destination already exists")),
        "{err}"
    );

    // A bundle cloned onto its own path is an existing destination.
    let err = Database::clone(uri(&bundle), uri(&bundle), CloneOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::DestinationExists { .. } if err.to_string().contains("clone destination already exists")),
        "{err}"
    );
}

#[test]
fn wal_dir_with_a_bundle_source_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (_src, bundle) = seeded_bundle(dir.path());

    let out = dir.path().join("out");
    let err = Database::clone(
        uri(&bundle),
        uri(&out),
        CloneOptions {
            wal_dir: Some(dir.path().join("wal")),
            ..CloneOptions::default()
        },
    )
    .unwrap_err();
    // The canonical storage-layer check (ADR-0074), surfaced through the
    // read-only source open (ADR-0163 §4).
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("wal_dir is not supported for .rl")),
        "{err}"
    );
    assert!(!out.exists());
}

#[test]
fn writer_held_bundle_source_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("graph.rl");
    let writer = Database::open(uri(&bundle)).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();

    let out = dir.path().join("out");
    let err = Database::clone(uri(&bundle), uri(&out), CloneOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Locked(_)), "{err}");
    assert!(!out.exists());
}

#[test]
fn failed_clone_removes_a_bundle_destination_it_created() {
    let _clear = ClearOnDrop::new(|| set_fail_after_dest(false));
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    let bundle = dir.path().join("backup.rl");
    let restored = dir.path().join("restored");

    // .rl destination: the partially created file is removed.
    assert_failed_clone_cleans_up(&src, &bundle);

    // Native directory destination from a bundle source: the partially
    // created directory is removed.
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    assert_failed_clone_cleans_up(&bundle, &restored);
}

#[test]
fn clone_does_not_touch_the_source_either_way() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    drop(writer);
    // Read store files only while no Database handle is alive: on Windows
    // the engine's byte-range locks deny reads from other handles (error
    // 33). Clone opens and drops its own read-only handle internally, so
    // the source is unlocked again once it returns.
    let before = snapshot_tree(&src);

    let bundle = dir.path().join("backup.rl");
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();
    assert_eq!(snapshot_tree(&src), before, "clone wrote the source");

    let bundle_bytes = fs::read(&bundle).unwrap();
    let restored = dir.path().join("restored");
    Database::clone(uri(&bundle), uri(&restored), CloneOptions::default()).unwrap();
    assert_eq!(
        fs::read(&bundle).unwrap(),
        bundle_bytes,
        "clone wrote the source"
    );
}

#[test]
fn clone_from_a_directory_reads_an_external_wal_into_a_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let wal = dir.path().join("external-wal");
    let bundle = dir.path().join("backup.rl");
    let opts = OpenOptions {
        wal_dir: Some(wal.clone()),
        ..writable()
    };
    let writer = Database::open_with(uri(&src), opts).unwrap();
    writer.connect().unwrap().execute("CREATE (:Seed)").unwrap();
    drop(writer);
    // Read store and WAL files only while no Database handle is alive: on
    // Windows the engine's byte-range locks deny reads from other handles
    // (error 33).
    let source_files = snapshot_tree(&src);
    let wal_files = snapshot_tree(&wal);

    Database::clone(
        uri(&src),
        uri(&bundle),
        CloneOptions {
            wal_dir: Some(wal.clone()),
            ..CloneOptions::default()
        },
    )
    .unwrap();

    assert_eq!(snapshot_tree(&src), source_files);
    assert_eq!(snapshot_tree(&wal), wal_files);
    let cloned = Database::open_with(uri(&bundle), read_only()).unwrap();
    assert_eq!(count(&cloned, "Seed"), 1);
}

/// The ADR-0460 clone suite's one seed: a markdown source vault whose
/// recorded body-property list is `summary,notes`, holding one node with
/// both properties.
fn seed_body_property_vault(dir: &std::path::Path) -> std::path::PathBuf {
    let src = dir.join("src");
    let seed = OpenOptions {
        checkpoint_interval: Some(std::time::Duration::ZERO),
        snapshot_codec: Some(SnapshotCodecKind::Markdown),
        markdown_body_properties: Some(
            relate::MarkdownBodyProperties::parse("summary,notes").unwrap(),
        ),
        ..OpenOptions::default()
    };
    {
        let writer = Database::open_with(uri(&src), seed).unwrap();
        let mut conn = writer.connect().unwrap();
        conn.execute(
            "CREATE (:Person {name: 'Ada', summary: 'The primary text.', \
             notes: 'Scratch thoughts.'})",
        )
        .unwrap();
        writer.checkpoint().unwrap();
    }
    src
}

/// Clone the seeded vault into `dst` and verify the destination: the
/// exact `Person/Ada.md` bytes, and one property read back through a
/// plain (flag-less) read-only open — the destination's sidecar carries
/// the configuration either way.
fn clone_and_verify_body_properties(
    src: &std::path::Path,
    dst: &std::path::Path,
    opts: CloneOptions,
    expected_ada_md: &str,
    property: &str,
    expected_value: &str,
) {
    Database::clone(uri(src), uri(dst), opts).unwrap();
    let ada = fs::read_to_string(dst.join("Person/Ada.md")).unwrap();
    assert_eq!(ada, expected_ada_md);
    let reader = Database::open_with(uri(dst), read_only()).unwrap();
    let query = format!("MATCH (p:Person) RETURN p.{property} AS {property}");
    let rows = reader.connect().unwrap().execute(&query).unwrap().rows;
    assert_eq!(
        rows,
        vec![vec![Value::String(expected_value.into())]],
        "property {property} on {}",
        dst.display()
    );
}

/// ADR-0460: a markdown→markdown clone with no explicit configuration
/// keeps the source's recorded body-property layout.
#[test]
fn clone_keeps_the_source_recorded_body_properties() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_body_property_vault(dir.path());
    clone_and_verify_body_properties(
        &src,
        &dir.path().join("copy"),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Markdown),
            ..CloneOptions::default()
        },
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n\n## notes\n\nScratch \
         thoughts.\n",
        "notes",
        "Scratch thoughts.",
    );
}

/// ADR-0460: an explicit configuration replaces the source's wholesale —
/// with one listed property the copy renders the bare single-body form,
/// and the unlisted property is never dropped, only relocated to the
/// frontmatter.
#[test]
fn clone_overrides_the_recorded_body_properties() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_body_property_vault(dir.path());
    clone_and_verify_body_properties(
        &src,
        &dir.path().join("bare"),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Markdown),
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("summary").unwrap(),
            ),
            ..CloneOptions::default()
        },
        "---\ntype: Person\nname: Ada\nnotes: Scratch thoughts.\n---\n\nThe primary \
         text.\n",
        "summary",
        "The primary text.",
    );
}

/// ADR-0460's set-but-ignored contract on the clone path: an explicit
/// body-property configuration with a non-markdown destination codec is
/// refused before publish_into runs — the destination is never created,
/// so there is nothing to clean up.
#[test]
fn a_body_property_config_on_a_non_markdown_clone_is_refused_before_the_create() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_source(dir.path());
    let dst = dir.path().join("copy");
    let err = Database::clone(
        uri(&src),
        uri(&dst),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Json),
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("summary").unwrap(),
            ),
            ..CloneOptions::default()
        },
    )
    .expect_err("the clone must refuse the ignored configuration");
    assert!(
        err.to_string()
            .contains("the configuration would be ignored"),
        "{err}"
    );
    assert!(!dst.exists(), "the refused clone must create nothing");
}

/// ADR-0163 transcode regression (the ADR-0460 inheritance guard): a
/// markdown source cloned into a json destination with **no** body
/// configuration must transcode cleanly — inheritance never synthesizes
/// a configuration for a non-markdown destination.
#[test]
fn a_markdown_source_transcodes_without_a_body_config() {
    let dir = tempfile::tempdir().unwrap();
    let src = seed_body_property_vault(dir.path());
    let dst = dir.path().join("as-json");
    Database::clone(
        uri(&src),
        uri(&dst),
        CloneOptions {
            to_snapshot_format: Some(SnapshotCodecKind::Json),
            ..CloneOptions::default()
        },
    )
    .unwrap();
    let reader = Database::open_with(uri(&dst), read_only()).unwrap();
    assert_eq!(count(&reader, "Person"), 1);
}

/// ADR-0719: the clone carries the source's committed config — the
/// file's exact bytes — into the destination it creates. The `.rl`
/// bundle's in-band inode is the portable form: the opened bundle
/// resolves the carried contract with no environment and no typed
/// opt-in, exactly as a directory store resolves its root file; and a
/// source with no config invents none.
#[test]
fn the_clone_carries_the_config_in_band_into_a_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Seed {name: 'ada'})")
        .unwrap();
    drop(writer);
    write_store_config(&src, "version: 1\npreview:\n  - ontology\n");

    let bundle = dir.path().join("backup.rl");
    Database::clone(uri(&src), uri(&bundle), CloneOptions::default()).unwrap();

    let cloned = Database::open_with(uri(&bundle), read_only()).unwrap();
    assert_eq!(
        preview_rows(&cloned),
        ["relate.preview.ontology"],
        "the carried contract resolves in-band"
    );
    let mut conn = cloned.connect().unwrap();
    let total = common::rows::count(&mut conn, "SHOW PROCEDURES YIELD name RETURN count(*) AS n");
    assert_eq!(
        common::rows::count(
            &mut conn,
            "SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' \
             RETURN count(*) AS n",
        ),
        4,
        "the gated family is listed under the carried opt-in (of {total} rows)"
    );
    drop(conn);
    assert_eq!(count(&cloned, "Seed"), 1, "the data arrived");

    // The control: a source with no config clones to no config — the
    // carry never invents a file.
    let bare = dir.path().join("bare");
    let bare_writer = Database::open_with(uri(&bare), writable()).unwrap();
    bare_writer.connect().unwrap().execute("CREATE ()").unwrap();
    drop(bare_writer);
    let bare_bundle = dir.path().join("bare.rl");
    Database::clone(uri(&bare), uri(&bare_bundle), CloneOptions::default()).unwrap();
    let bare_cloned = Database::open_with(uri(&bare_bundle), read_only()).unwrap();
    assert!(
        preview_rows(&bare_cloned).is_empty(),
        "no config, no invented file"
    );
}

/// The same carry into a native directory destination: the bytes land
/// verbatim in the fresh root — comments and all — and the
/// destination's own open resolves them.
#[test]
fn the_clone_carries_the_config_verbatim_into_a_native_destination() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let writer = Database::open_with(uri(&src), writable()).unwrap();
    writer.connect().unwrap().execute("CREATE ()").unwrap();
    drop(writer);
    let config = "# the store's declared contract\nversion: 1\npreview:\n  - ontology\n";
    write_store_config(&src, config);

    Database::clone(uri(&src), uri(&dst), CloneOptions::default()).unwrap();
    assert_eq!(
        fs::read(dst.join(relate_core::STORE_CONFIG_FILE)).unwrap(),
        config.as_bytes(),
        "the carry is verbatim — the comment survives"
    );
    let cloned = Database::open_with(uri(&dst), read_only()).unwrap();
    assert_eq!(preview_rows(&cloned), ["relate.preview.ontology"]);
}

/// ADR-0719: a markdown clone carries the committed ontology file its
/// source resolves, at the same path — the located file a carried
/// `markdown.ontology` names, and a fixed root spelling alike — so the
/// clone opens with its committed schema instead of refusing a locator
/// that names nothing.
#[test]
fn a_markdown_clone_carries_the_committed_ontology_file() {
    use common::store::opts;
    use common::vault::{committed_vault, vault_note, ONTOLOGY};

    let dir = tempfile::tempdir().unwrap();
    // Each case: its committed path, and the config declaring it (none
    // for the fixed spelling).
    for (name, committed, config) in [
        (
            "located",
            "schema/vault.yaml",
            Some("version: 1\nmarkdown:\n  ontology: schema/vault.yaml\n"),
        ),
        ("fixed", "ontology.yaml", None),
    ] {
        let src = dir.path().join(format!("{name}-src"));
        committed_vault(&src, committed);
        if let Some(config) = config {
            write_store_config(&src, config);
        }
        drop(Database::open_with(uri(&src), opts(SnapshotCodecKind::Markdown)).unwrap());

        let dst = dir.path().join(format!("{name}-dst"));
        Database::clone(uri(&src), uri(&dst), CloneOptions::default()).unwrap();
        assert_eq!(
            fs::read(dst.join(committed)).unwrap(),
            ONTOLOGY.as_bytes(),
            "{name}: the committed file travels verbatim"
        );
        let cloned = Database::open_with(uri(&dst), read_only()).unwrap();
        assert_eq!(
            common::rows::count(
                &mut cloned.connect().unwrap(),
                "SHOW INDEXES YIELD name WHERE name = 'title_range' RETURN count(*) AS n",
            ),
            1,
            "{name}: the clone applies the carried schema"
        );
    }

    // A locator naming a missing file refuses the clone with the open's
    // own refusal, before any destination is left behind.
    let src = dir.path().join("broken-src");
    vault_note(&src, "Person", "Ada");
    drop(Database::open_with(uri(&src), opts(SnapshotCodecKind::Markdown)).unwrap());
    write_store_config(&src, "version: 1\nmarkdown:\n  ontology: missing.yaml\n");
    let dst = dir.path().join("broken-dst");
    let refused = Database::clone(uri(&src), uri(&dst), CloneOptions::default())
        .expect_err("the locator names nothing")
        .to_string();
    assert!(
        refused.contains("the ontology locator names 'missing.yaml'"),
        "{refused}"
    );
    assert!(!dst.exists(), "the refused clone leaves nothing behind");
}

/// REL8-1745: a Neo4j dump as the clone source is a typed refusal naming
/// the recognized input and the import path (pull / LOAD CSV), never the
/// bare `io error: Not a directory`; any other regular file gets the
/// format rule. Both accepted URI spellings (bare path and `file://…`,
/// classified through the one canonical resolver) get the same refusal.
#[test]
fn a_neo4j_dump_source_is_a_named_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let dump = dir.path().join("neo4j.dump");
    std::fs::write(&dump, b"not really a dump").unwrap();
    let out = dir.path().join("out");
    for spelling in [
        uri(&dump).to_string(),
        common::fixtures::local_file_url(&dump),
    ] {
        let err = Database::clone(&spelling, uri(&out), CloneOptions::default()).unwrap_err();
        assert!(
            matches!(err, Error::Storage(ref msg) if msg.contains("is a Neo4j dump") && msg.contains("relate pull")),
            "{spelling}: {err}"
        );
        // The refusal runs before the destination is created.
        assert!(
            !out.exists(),
            "{spelling}: the refusal created a destination"
        );
    }
}

#[test]
fn a_plain_file_source_is_the_format_rule() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("data.bin");
    std::fs::write(&plain, b"x").unwrap();
    let err = Database::clone(
        uri(&plain),
        uri(&dir.path().join("out")),
        CloneOptions::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, Error::Storage(ref msg) if msg.contains("not a store directory or .rl bundle")),
        "{err}"
    );
}
