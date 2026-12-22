//! A markdown vault an older engine wrote, before the folder host served
//! the markdown codec (ADR-0877): its sidecar keys relationship ids by
//! the markdown codec's own identity and guards the node files alone. A
//! dirty WAL over it replays onto the same ids, the store's own files it
//! never recorded do not trip the dirty-WAL guard, and the next
//! checkpoint rewrites the sidecar in the host's form.

use crate::common;

use relate::{Database, SnapshotCodecKind, Value};

use common::rows::row;
use common::store::{edit_store_json, opts, read_store_json, write_store_config};

const SIDECAR: &str = ".relate/manifest.json";

/// Rewrite the sidecar the way the older engine wrote it: every
/// relationship id keyed by `source\u{1}type\u{1}target\u{1}props`, no
/// store-file guard flag, and no stat for the store's own files.
fn downgrade_sidecar(root: &std::path::Path, props: &str) {
    edit_store_json(root, SIDECAR, |sidecar| {
        let sidecar = sidecar.as_object_mut().unwrap();
        assert_eq!(sidecar["codec"], "markdown");
        assert_eq!(sidecar.remove("guards_store_files"), Some(true.into()));
        let rel_ids = sidecar["rel_ids"].as_object().unwrap().clone();
        let legacy: serde_json::Map<String, serde_json::Value> = rel_ids
            .into_iter()
            .map(|(identity, id)| {
                let (start, rel_type, end, _): (String, String, String, usize) =
                    serde_json::from_str(&identity).unwrap();
                (format!("{start}\u{1}{rel_type}\u{1}{end}\u{1}{props}"), id)
            })
            .collect();
        sidecar.insert("rel_ids".into(), legacy.into());
        let files = sidecar["files"].as_object_mut().unwrap();
        assert!(files.remove("relate.yaml").is_some());
    });
}

#[test]
fn a_legacy_sidecar_with_a_dirty_wal_replays_and_upgrades_at_the_next_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_store_config(root, "version: 1\n");
    let uri = root.to_str().unwrap();
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        db.connect()
            .unwrap()
            .execute(
                "CREATE (:Person {name: 'Ada'})-[:KNOWS {since: 1}]->(:Person {name: 'Grace'})",
            )
            .unwrap();
        db.checkpoint().unwrap();
        db.connect()
            .unwrap()
            .execute("MATCH ()-[r:KNOWS]->() SET r.since = 2")
            .unwrap();
        db.leak_without_checkpoint();
    }
    downgrade_sidecar(root, r#"{"since":1}"#);

    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (:Person {name: 'Ada'})-[r:KNOWS]->(:Person {name: 'Grace'}) \
             RETURN count(r), max(r.since)"
        ),
        vec![Value::Int(1), Value::Int(2)],
        "the WAL tail replayed onto the relationship the legacy identity restored"
    );
    db.checkpoint().unwrap();
    drop(conn);
    drop(db);

    let sidecar = read_store_json(root, SIDECAR);
    assert_eq!(sidecar["codec"], "markdown");
    assert_eq!(sidecar["guards_store_files"], true);
    assert!(sidecar["files"].get("relate.yaml").is_some());
    let rel_ids = sidecar["rel_ids"].as_object().unwrap();
    assert_eq!(rel_ids.len(), 1);
    assert!(
        rel_ids
            .keys()
            .all(|identity| serde_json::from_str::<serde_json::Value>(identity).is_ok()),
        "the next checkpoint records the host's identities: {rel_ids:?}"
    );
    for key in ["learned", "embeddings"] {
        assert!(sidecar.get(key).is_some(), "the sidecar keeps {key}");
    }
    let ada = std::fs::read_to_string(root.join("Person/Ada.md")).unwrap();
    assert!(ada.contains("since: 2"), "{ada}");
}
