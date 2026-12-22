use std::path::PathBuf;
use std::sync::Arc;

use relate::{Database, MarkdownBodyProperties, OpenOptions, SnapshotCodecKind, Value};

use super::common;
use common::rows::row;
use common::store::opts;
use common::tracking_codec::TrackingIncrementalCodec;
use common::values::string;

struct SeededVault {
    _dir: tempfile::TempDir,
    vault: PathBuf,
    person: PathBuf,
}

impl SeededVault {
    fn uri(&self) -> &str {
        self.vault.to_str().unwrap()
    }

    fn open(&self) -> Database {
        Database::open_with(self.uri(), opts(SnapshotCodecKind::Markdown)).unwrap()
    }
}

fn seed_vault() -> SeededVault {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let person = vault.join("Person");
    std::fs::create_dir_all(&person).unwrap();
    for i in 0..12 {
        let links = match i {
            0 | 2 => "KNOWS:\n  - \"[[Person/N01]]\"\n",
            _ => "",
        };
        std::fs::write(
            person.join(format!("N{i:02}.md")),
            format!("---\ntype: Person\nname: N{i:02}\nage: {i}\n{links}---\n"),
        )
        .unwrap();
    }
    SeededVault {
        _dir: dir,
        vault,
        person,
    }
}

fn seed_vector_index(db: &Database) {
    let mut conn = db.connect().unwrap();
    conn.query(
        "CREATE VECTOR INDEX person_emb FOR (p:Person) ON (p.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    conn.query("MATCH (p:Person {name: 'N01'}) SET p.emb = [1.0, 2.0]")
        .unwrap();
    conn.query("MATCH (p:Person {name: 'N05'}) SET p.emb = [3.0, 4.0]")
        .unwrap();
    db.checkpoint().unwrap();
}

#[test]
fn incremental_property_and_embedding_update_leaves_untouched_files_unmodified() {
    let seeded = seed_vault();
    {
        let db = seeded.open();
        seed_vector_index(&db);
        let untouched_mtime_before = std::fs::metadata(seeded.person.join("N09.md"))
            .unwrap()
            .modified()
            .unwrap();

        let mut conn = db.connect().unwrap();
        conn.query("MATCH (p:Person {name: 'N01'}) SET p.age = 99, p.emb = [5.0, 6.0]")
            .unwrap();
        db.checkpoint().unwrap();

        assert_eq!(
            std::fs::metadata(seeded.person.join("N09.md"))
                .unwrap()
                .modified()
                .unwrap(),
            untouched_mtime_before
        );
        let n01_text = std::fs::read_to_string(seeded.person.join("N01.md")).unwrap();
        assert!(n01_text.contains("age: 99"));
        assert!(!n01_text.contains("emb:"));
    }

    let db = seeded.open();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'N01'}) RETURN p.age AS age"
        ),
        vec![Value::Int(99)]
    );
}

#[test]
fn incremental_rekey_rewrites_incoming_wikilinks_and_reopens() {
    let seeded = seed_vault();
    {
        let db = seeded.open();
        db.checkpoint().unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("MATCH (p:Person {name: 'N01'}) SET p.name = 'N01Renamed'")
            .unwrap();
        db.checkpoint().unwrap();

        assert!(!seeded.person.join("N01.md").exists());
        assert!(seeded.person.join("N01Renamed.md").exists());
        assert!(std::fs::read_to_string(seeded.person.join("N00.md"))
            .unwrap()
            .contains("[[Person/N01Renamed]]"));
        assert!(std::fs::read_to_string(seeded.person.join("N02.md"))
            .unwrap()
            .contains("[[Person/N01Renamed]]"));
    }

    let db = seeded.open();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (:Person {name: 'N02'})-[:KNOWS]->(b:Person) RETURN b.name AS name"
        ),
        vec![string("N01Renamed")]
    );
}

#[test]
fn incremental_relationship_deletion_clears_link_and_preserves_other_links() {
    let seeded = seed_vault();
    let db = seeded.open();
    db.checkpoint().unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("MATCH (a:Person {name: 'N00'})-[r:KNOWS]->(b:Person {name: 'N01'}) DELETE r")
        .unwrap();
    db.checkpoint().unwrap();

    assert!(!std::fs::read_to_string(seeded.person.join("N00.md"))
        .unwrap()
        .contains("KNOWS"));
    assert!(std::fs::read_to_string(seeded.person.join("N02.md"))
        .unwrap()
        .contains("[[Person/N01]]"));
}

#[test]
fn dropping_vector_index_restores_frontmatter_property() {
    let seeded = seed_vault();
    let db = seeded.open();
    seed_vector_index(&db);
    let mut conn = db.connect().unwrap();
    conn.query("DROP INDEX person_emb").unwrap();
    db.checkpoint().unwrap();

    let n05_text = std::fs::read_to_string(seeded.person.join("N05.md")).unwrap();
    assert!(n05_text.contains("emb:"));
}

#[test]
fn changing_body_property_config_rewrites_body_and_reopens() {
    let seeded = seed_vault();
    {
        let db = seeded.open();
        db.checkpoint().unwrap();
    }
    {
        let db = Database::open_with(
            seeded.uri(),
            OpenOptions {
                markdown_body_properties: Some(MarkdownBodyProperties::parse("summary").unwrap()),
                ..opts(SnapshotCodecKind::Markdown)
            },
        )
        .unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("MATCH (p:Person {name: 'N05'}) SET p.summary = 'Hello body'")
            .unwrap();
        db.checkpoint().unwrap();
        let n05_text = std::fs::read_to_string(seeded.person.join("N05.md")).unwrap();
        assert!(n05_text.ends_with("\nHello body\n"));
    }

    let db = seeded.open();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'N05'}) RETURN p.summary AS summary"
        ),
        vec![string("Hello body")]
    );
}

#[test]
fn external_edit_drift_lists_exact_paths_and_wal_dirty_recovery_guidance() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let person = vault.join("Person");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::write(person.join("Ada.md"), "---\ntype: Person\nname: Ada\n---\n").unwrap();
    std::fs::write(
        person.join("Grace.md"),
        "---\ntype: Person\nname: Grace\n---\n",
    )
    .unwrap();
    let uri = vault.to_str().unwrap();

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        db.checkpoint().unwrap();
        {
            let mut conn = db.connect().unwrap();
            conn.query("CREATE (:Person {name: 'Pending'})").unwrap();
        }
        std::fs::write(
            person.join("Ada.md"),
            "---\ntype: Person\nname: Ada\nrole: pioneer\n---\n",
        )
        .unwrap();
        std::fs::remove_file(person.join("Grace.md")).unwrap();
        for i in 0..7 {
            std::fs::write(
                person.join(format!("Extra{i}.md")),
                format!("---\ntype: Person\nname: Extra{i}\n---\n"),
            )
            .unwrap();
        }

        let err = db.checkpoint().unwrap_err().to_string();
        assert!(
            err.contains("changed on disk while the database was open"),
            "{err}"
        );
        assert!(err.contains("modified: Person/Ada.md"), "{err}");
        assert!(err.contains("deleted: Person/Grace.md"), "{err}");
        assert!(err.contains(".relate/wal/"), "{err}");
        assert!(err.contains("revert the external edits"), "{err}");
    }

    let open_err = Database::open_with(uri, opts(SnapshotCodecKind::Markdown))
        .err()
        .unwrap()
        .to_string();
    assert!(
        open_err.contains("changed on disk while uncheckpointed writes were pending"),
        "{open_err}"
    );
    assert!(open_err.contains("modified: Person/Ada.md"), "{open_err}");
    assert!(open_err.contains("deleted: Person/Grace.md"), "{open_err}");
    assert!(open_err.contains("added: Person/Extra0.md"), "{open_err}");
    assert!(open_err.contains("(+2 more)"), "{open_err}");

    std::fs::remove_dir_all(vault.join(".relate/wal")).unwrap();
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'Ada'}) RETURN p.role AS role"
        ),
        vec![string("pioneer")]
    );
}

#[test]
fn folder_codec_uses_incremental_hook_and_falls_back_when_declined() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("a.item"), "a:1\n").unwrap();
    std::fs::write(store.join("b.item"), "b:2\n").unwrap();

    let codec = Arc::new(TrackingIncrementalCodec::default());
    let db = Database::open_with(
        store.to_str().unwrap(),
        OpenOptions {
            checkpoint_interval: Some(std::time::Duration::ZERO),
            folder_codec: Some(std::sync::Arc::<
                common::tracking_codec::TrackingIncrementalCodec,
            >::clone(&codec)),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    db.checkpoint().unwrap();
    assert_eq!(*codec.full_encodes.lock().unwrap(), 1);
    assert!(codec.incremental_dirty.lock().unwrap().is_empty());

    let mut conn = db.connect().unwrap();
    conn.query("MATCH (n:Item {name: 'a'}) SET n.val = '10'")
        .unwrap();
    db.checkpoint().unwrap();
    assert_eq!(*codec.full_encodes.lock().unwrap(), 1);
    assert_eq!(codec.incremental_dirty.lock().unwrap().len(), 1);
    assert_eq!(codec.incremental_dirty.lock().unwrap()[0].len(), 1);
    assert_eq!(
        std::fs::read_to_string(store.join("a.item")).unwrap(),
        "a:10\n"
    );

    *codec.force_fallback.lock().unwrap() = true;
    conn.query("MATCH (n:Item {name: 'b'}) SET n.val = '20'")
        .unwrap();
    db.checkpoint().unwrap();
    assert_eq!(*codec.full_encodes.lock().unwrap(), 2);
    assert_eq!(
        std::fs::read_to_string(store.join("b.item")).unwrap(),
        "b:20\n"
    );
}

#[test]
fn tracking_codec_refuses_non_string_val() {
    let node = relate::folder_codec::EncodeNode {
        id: 1,
        key: Some("a".to_string()),
        labels: vec!["Item".to_string()],
        props: [
            (
                "name".to_string(),
                relate_model::CypherValue::Str("a".to_string()),
            ),
            ("val".to_string(), relate_model::CypherValue::Int(42)),
        ]
        .into_iter()
        .collect(),
    };
    let err = TrackingIncrementalCodec::project_node(&node)
        .err()
        .expect("non-string val must be refused");
    assert!(err.to_string().contains("val must be a string"), "{err}");
}
