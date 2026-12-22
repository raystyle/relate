//! End-to-end: an Obsidian-style vault is a Relate database
//! (ADR-0406). External markdown files load as a queryable graph, Cypher
//! writes materialize as markdown files, and the same folder stays a
//! valid vault — with the engine sidecar hidden under `.relate/`.

use crate::common;

use std::path::{Path, PathBuf};

use relate::SnapshotCodecKind;
use relate::{Database, Value};

use common::rows::row;
use common::store::opts;
use common::values::string;

/// The set-but-ignored refusal assertion the two contract tests share:
/// the error names the ignored-configuration refusal.
fn assert_refuses_ignored_config(err: relate::Error) {
    assert!(
        err.to_string()
            .contains("the configuration would be ignored"),
        "{err}"
    );
}

/// The two-file vault fixture the roundtrip and the closed-engine-edit
/// tests share: `Person/Ada.md` (frontmatter plus body) and
/// `Person/Grace.md` (frontmatter only), both keyed by `name`.
fn seed_two_person_vault(root: &Path) -> PathBuf {
    let vault = root.join("vault");
    let person = vault.join("Person");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::write(
        person.join("Ada.md"),
        "---\ntype: Person\nname: Ada\n---\n\nAnalytical engine pioneer.\n",
    )
    .unwrap();
    std::fs::write(
        person.join("Grace.md"),
        "---\ntype: Person\nname: Grace\n---\n",
    )
    .unwrap();
    vault
}

#[test]
fn vault_open_query_write_roundtrip_through_database() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_two_person_vault(dir.path());
    let uri = vault.to_str().unwrap();

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();

        // The external files are the graph.
        let result = conn
            .query("MATCH (p:Person) RETURN p.name AS name ORDER BY name")
            .unwrap();
        assert_eq!(result.header.columns, vec!["name"]);
        assert_eq!(
            result.rows,
            vec![vec![string("Ada")], vec![string("Grace")]]
        );
        // The body is data.
        assert_eq!(
            row(
                &mut conn,
                "MATCH (p:Person {name: 'Ada'}) RETURN p.body AS body"
            ),
            vec![string("Analytical engine pioneer.")]
        );

        // Cypher writes materialize as markdown files.
        conn.query(
            "MATCH (a:Person {name: 'Ada'}) CREATE (a)-[:MENTORS {since: 1935}]->(b:Person {name: 'Mary'})",
        )
        .unwrap();
        db.checkpoint().unwrap();
    }

    // The vault now holds Mary and the relationship, still a valid vault.
    let mary = std::fs::read_to_string(vault.join("Person/Mary.md")).unwrap();
    assert!(mary.contains("type: Person"));
    assert!(mary.contains("name: Mary"));
    let ada = std::fs::read_to_string(vault.join("Person/Ada.md")).unwrap();
    assert!(
        ada.contains("MENTORS:\n  - since: 1935\n    target: \"[[Person/Mary]]\""),
        "relationship properties render beside the link: {ada}"
    );
    // The ADR-0406 §3 engine-sidecar paths come from the codec, not
    // hand-spelled literals.
    assert!(vault
        .join(SnapshotCodecKind::Markdown.checkpoint_image())
        .exists());
    assert!(vault.join(SnapshotCodecKind::Markdown.wal_dir()).exists());

    // Reopen: the graph is the vault, WAL replay included.
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (a:Person {name: 'Ada'})-[m:MENTORS]->(b) \
             RETURN b.name AS name, m.since AS since"
        ),
        vec![string("Mary"), Value::Int(1935)]
    );
}

/// A vault edit while the engine is closed lands at the next open: the
/// first block performs no writes, so the WAL stays at the checkpoint LSN
/// and the closed-engine edit is authoritative (ADR-0406 §5's rebase).
#[test]
fn closed_engine_vault_edit_lands_at_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_two_person_vault(dir.path());
    let uri = vault.to_str().unwrap();

    // Establish the guarded checkpoint; no writes follow it.
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        db.checkpoint().unwrap();
    }

    std::fs::write(
        vault.join("Person/Grace.md"),
        "---\ntype: Person\nname: Grace\nyears: 1906\n---\n",
    )
    .unwrap();
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'Grace'}) RETURN p.years AS years"
        ),
        vec![Value::Int(1906)],
        "closed-engine vault edits are picked up"
    );
}

#[test]
fn vault_external_edits_with_dirty_wal_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = vault.to_str().unwrap();
    std::fs::create_dir_all(vault.join("Person")).unwrap();
    std::fs::write(
        vault.join("Person/Ada.md"),
        "---\ntype: Person\nname: Ada\n---\n",
    )
    .unwrap();

    // Establish the baseline checkpoint, then edit a file while the
    // engine is open: the external-write guard at the next checkpoint
    // refuses with the close-edit-reopen advisory (ADR-0406 §5).
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    db.checkpoint().unwrap();
    {
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:Note {name: 'scratch'})").unwrap();
    }
    std::fs::write(
        vault.join("Person/Ada.md"),
        "---\ntype: Person\nname: Ada\nyears: 1906\n---\n",
    )
    .unwrap();
    let err = db.checkpoint().unwrap_err();
    assert!(
        err.to_string()
            .contains("changed on disk while the database was open"),
        "{err}"
    );
}

/// ADR-0460 end-to-end: `OpenOptions.markdown_body_properties` selects
/// which properties render as the note body — the first bare, the rest
/// as `## <property>` sections — and the sidecar records the
/// configuration so the plain reopen (no options) keeps the layout.
#[test]
fn body_properties_flow_through_the_public_api() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = vault.to_str().unwrap();

    {
        let db = Database::open_with(
            uri,
            relate::OpenOptions {
                checkpoint_interval: Some(std::time::Duration::ZERO),
                snapshot_codec: Some(SnapshotCodecKind::Markdown),
                markdown_body_properties: Some(
                    relate::MarkdownBodyProperties::parse("summary,notes").unwrap(),
                ),
                ..relate::OpenOptions::default()
            },
        )
        .unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(
            "CREATE (:Person {name: 'Ada', summary: 'The primary text.', \
             notes: 'Scratch thoughts.'})",
        )
        .unwrap();
        db.checkpoint().unwrap();
    }

    let ada = std::fs::read_to_string(vault.join("Person/Ada.md")).unwrap();
    assert_eq!(
        ada,
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n\n## notes\n\nScratch \
         thoughts.\n"
    );

    // The plain reopen — no options at all — reads the recorded
    // configuration from the sidecar (ADR-0460: the vault is
    // self-describing) and a hand edit to a section lands as data.
    std::fs::write(
        vault.join("Person/Ada.md"),
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n\n## notes\n\nEdited \
         while closed.\n",
    )
    .unwrap();
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(
            &mut conn,
            "MATCH (p:Person {name: 'Ada'}) RETURN p.summary AS summary, p.notes AS notes"
        ),
        vec![string("The primary text."), string("Edited while closed.")]
    );
}

/// An empty-string body property sits in the frontmatter (a blank section
/// re-parses as absent). A section written for it by hand collides with
/// that key; the open refuses and says which key to remove, and removing
/// it makes the section the property's one source (REL8-2997).
#[test]
fn a_hand_written_section_for_an_empty_body_property_names_the_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = relate_test_support::uri(&vault);
    let configured = relate::OpenOptions {
        markdown_body_properties: Some(
            relate::MarkdownBodyProperties::parse("summary,extra").unwrap(),
        ),
        ..opts(SnapshotCodecKind::Markdown)
    };
    {
        let db = Database::open_with(uri, configured).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:Note {name: 'a', summary: 'hello', extra: ''})")
            .unwrap();
        db.checkpoint().unwrap();
    }
    let note = vault.join("Note/a.md");
    let written = std::fs::read_to_string(&note).unwrap();
    assert!(written.contains("extra: \"\""), "{written}");

    let edited = format!("{written}\n## extra\n\nadded by hand\n");
    std::fs::write(&note, &edited).unwrap();
    let err = Database::open_with(uri, opts(SnapshotCodecKind::Markdown))
        .err()
        .expect("the collision must refuse the open")
        .to_string();
    assert!(err.contains("property 'extra' arrives twice"), "{err}");
    assert!(err.contains("remove the `extra` frontmatter key"), "{err}");

    // Following the advice — dropping the key — leaves the section as the
    // property's one source.
    let fixed = edited.replace("extra: \"\"\n", "");
    assert_ne!(fixed, edited);
    std::fs::write(&note, fixed).unwrap();
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n:Note) RETURN n.extra AS extra"),
        vec![string("added by hand")]
    );
}

/// A set body-property configuration on a non-markdown store fails the
/// open (the set-but-ignored contract), not a silent no-op.
#[test]
fn body_properties_on_a_non_markdown_store_fail_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let err = Database::open_with(
        dir.path().join("db.json-store").to_str().unwrap(),
        relate::OpenOptions {
            snapshot_codec: Some(SnapshotCodecKind::Json),
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("summary").unwrap(),
            ),
            ..relate::OpenOptions::default()
        },
    )
    .err()
    .expect("the open must refuse the ignored configuration");
    assert_refuses_ignored_config(err);
}

/// The fail-before-lease contract for the body-property configuration
/// (ADR-0460): a fresh directory with no codec flag resolves the build's
/// default codec, so the set-but-ignored refusal fires **before** the
/// lease — the failed open leaves no directory behind.
#[test]
fn a_body_property_config_on_a_fresh_non_markdown_open_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("fresh-db");
    let err = Database::open_with(
        fresh.to_str().unwrap(),
        relate::OpenOptions {
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("summary").unwrap(),
            ),
            ..relate::OpenOptions::default()
        },
    )
    .err()
    .expect("the open must refuse the ignored configuration");
    assert_refuses_ignored_config(err);
    assert!(
        !fresh.exists(),
        "the failed open must not leave the store directory behind"
    );
}

/// The pre-lease refusal never blocks a sidecar-classified markdown
/// vault: an explicit body-property configuration on an existing vault
/// opens with **no** codec flag at all (the probe classifies the
/// directory), and replaces the recorded configuration.
#[test]
fn a_body_property_config_on_an_existing_markdown_vault_needs_no_codec_flag() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = vault.to_str().unwrap();
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        db.checkpoint().unwrap();
    }
    // No snapshot_codec: the directory's sidecar is the evidence.
    let db = Database::open_with(
        uri,
        relate::OpenOptions {
            checkpoint_interval: Some(std::time::Duration::ZERO),
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("summary").unwrap(),
            ),
            ..relate::OpenOptions::default()
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'Ada', summary: 'The primary text.'})")
        .unwrap();
    db.checkpoint().unwrap();
    let ada = std::fs::read_to_string(vault.join("Person/Ada.md")).unwrap();
    assert_eq!(
        ada,
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n"
    );
}

/// Regression for the first-entry marker (the dual-property note): a
/// hand-authored note may head **every** section explicitly — `##
/// summary` then `## content` — and each marker is stripped from its
/// own value. Before the fix, the first entry's heading was treated as
/// prose and leaked into the summary value ahead of the `## content`
/// boundary.
#[test]
fn a_dual_property_note_with_explicit_first_section_headings() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let character = vault.join("Character");
    std::fs::create_dir_all(&character).unwrap();
    std::fs::write(
        character.join("Odysseus.md"),
        "---\ntype: Character\nname: Odysseus\ntitle: King of Ithaca\n---\n\n\
         ## summary\n\nKing of Ithaca, renowned for his cunning and endurance.\n\n\
         ## content\n\nAfter the fall of Troy, Odysseus wandered for ten years.\n",
    )
    .unwrap();

    let db = Database::open_with(
        vault.to_str().unwrap(),
        relate::OpenOptions {
            markdown_body_properties: Some(
                relate::MarkdownBodyProperties::parse("Character=summary,content").unwrap(),
            ),
            ..opts(SnapshotCodecKind::Markdown)
        },
    )
    .unwrap();
    let mut conn = db.connect().unwrap();
    let values = row(
        &mut conn,
        "MATCH (c:Character {name: 'Odysseus'}) RETURN c.summary AS summary, c.content AS content",
    );
    assert_eq!(
        values,
        vec![
            string("King of Ithaca, renowned for his cunning and endurance."),
            string("After the fall of Troy, Odysseus wandered for ten years."),
        ],
        "neither value may carry its marker heading"
    );
    // And the checkpoint re-renders the canonical form: first section
    // bare, second under its marker.
    db.checkpoint().unwrap();
    let note = std::fs::read_to_string(character.join("Odysseus.md")).unwrap();
    assert_eq!(
        note,
        "---\ntype: Character\nname: Odysseus\ntitle: King of Ithaca\n---\n\n\
         King of Ithaca, renowned for his cunning and endurance.\n\n\
         ## content\n\nAfter the fall of Troy, Odysseus wandered for ten years.\n"
    );
}

#[test]
fn bootstrapped_markdown_vault_readonly_still_replays_uncheckpointed_wal() {
    let dir = tempfile::tempdir().unwrap();
    let vault = relate_test_support::markdown_vault::seed_markdown_wikilink_vault(dir.path());
    let vault_uri = relate_test_support::uri(&vault);

    // Open writable once (bootstrapping `.relate/` and WAL) with auto-checkpoint off.
    let writer = Database::open_with(vault_uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    assert!(
        vault
            .join(
                SnapshotCodecKind::Markdown
                    .engine_dir()
                    .expect("markdown codec declares an engine dir")
            )
            .is_dir(),
        "writable open must bootstrap markdown engine dir sidecar"
    );

    // Commit a new node strictly to the WAL (no checkpoint).
    writer
        .connect()
        .unwrap()
        .execute("CREATE (:Person {name: 'Margaret'})")
        .unwrap();
    assert!(
        !vault.join("Person/Margaret.md").exists(),
        "uncheckpointed commit must live only in the WAL, not yet in .md files"
    );

    // Read-only open beside the live writer must replay the uncheckpointed WAL
    // rather than bypassing `.relate/` and the WAL.
    let reader = Database::open_read_only(vault_uri).unwrap();
    let names = reader
        .connect()
        .unwrap()
        .query("MATCH (p:Person) RETURN p.name AS name ORDER BY name")
        .unwrap();
    assert_eq!(
        names.rows,
        vec![
            vec![string("Ada")],
            vec![string("Grace")],
            vec![string("Margaret")],
        ]
    );
    drop((reader, writer));
}

/// ADR-0406 §2/§3: a property named by a vector index lives in the
/// sidecar's embeddings map, never in the note's frontmatter — and it
/// survives a reopen.
#[test]
fn a_vector_indexed_property_stays_out_of_the_note_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(
            "CREATE VECTOR INDEX doc_embedding FOR (n:Doc) ON (n.embedding) \
             OPTIONS {indexConfig: {`vector.dimensions`: 3, \
             `vector.similarity_function`: 'cosine'}}",
        )
        .unwrap();
        conn.query("CREATE (:Doc {name: 'x', embedding: [0.1, 0.2, 0.3]})")
            .unwrap();
    }

    let note = std::fs::read_to_string(vault.join("Doc").join("x.md")).unwrap();
    assert!(
        !note.contains("embedding"),
        "vector leaked into note:\n{note}"
    );
    assert!(!note.contains("0.1"), "vector leaked into note:\n{note}");

    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    let kept = conn
        .query("MATCH (d:Doc {name: 'x'}) RETURN d.embedding IS NOT NULL AS has")
        .unwrap();
    assert_eq!(kept.rows, vec![vec![Value::Bool(true)]]);
}

/// ADR-0406 §2: a label's learned key is an implicit uniqueness
/// constraint — a CREATE that duplicates it is refused at write time and
/// commits nothing, so later writes still reach the vault.
#[test]
fn a_duplicate_label_key_is_refused_at_write_time() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:Person {name: 'Ann'}), (:Person {name: 'Bob'})")
            .unwrap();
    }
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        let err = conn
            .query("CREATE (:Person {name: 'Ann', body: 'second Ann'})")
            .unwrap_err();
        assert!(
            err.to_string().contains("ConstraintValidationFailed"),
            "{err}"
        );
        conn.query("CREATE (:Person {name: 'Cy'})").unwrap();
        assert_eq!(
            row(&mut conn, "MATCH (p:Person) RETURN count(p) AS n"),
            vec![Value::Int(3)]
        );
    }
    assert!(vault.join("Person").join("Cy.md").exists());
}

/// A key value that sanitizes to its filename survives the whole
/// round-trip as written (REL8-3416): the sanitizer's output is the
/// filename's spelling, never the property's, so a title carrying `:` —
/// a character filename sanitization replaces — reads back with its
/// colon and is never rewritten to the sanitized stem. The first
/// checkpoint may normalize the file's key order; the second, with no
/// writes between, rewrites nothing (ADR-0406 §6's zero-writes for
/// unchanged nodes).
#[test]
fn a_key_value_that_needs_sanitization_round_trips_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let file = vault.join("Movie/Zenon_ Girl of the 21st Century.md");
    relate_test_support::write_file(
        &file,
        "---\ntype: Movie\ntitle: \"Zenon: Girl of the 21st Century\"\n\
         m.url: https://www.imdb.com/title/tt0150048/\n---\n"
            .as_bytes(),
    );
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        // The read keeps the colon: the value as written, never the
        // sanitized filename stem it mirrors.
        assert_eq!(
            row(&mut conn, "MATCH (m:Movie) RETURN m.title AS title"),
            vec![string("Zenon: Girl of the 21st Century")]
        );
        // A non-key property keeps its colons beside it.
        assert_eq!(
            row(&mut conn, "MATCH (m:Movie) RETURN m[\"m.url\"] AS url"),
            vec![string("https://www.imdb.com/title/tt0150048/")]
        );
        // An unrelated write checkpoints the vault.
        conn.query("CREATE (p:Person {name: 'Trigger'})").unwrap();
        db.checkpoint().unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(
            after.contains("Zenon: Girl of the 21st Century"),
            "the title survives the checkpoint as written: {after}"
        );
        assert!(
            !after.contains("Zenon_ Girl of the 21st Century"),
            "the sanitized stem never replaces the value: {after}"
        );
        // Zero-writes for unchanged nodes: with no further writes, the
        // next checkpoint does not touch the file.
        let before = std::fs::read(&file).unwrap();
        db.checkpoint().unwrap();
        assert_eq!(
            std::fs::read(&file).unwrap(),
            before,
            "an unchanged node's file is not rewritten"
        );
    }

    // Reopen: the value still reads as written, through the sanitized
    // filename it mirrors.
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (m:Movie) RETURN m.title AS title"),
        vec![string("Zenon: Girl of the 21st Century")]
    );
}

/// ADR-0852: the learned key is a node key — a node created without it,
/// or one whose key is cleared, is refused at write time, so the final
/// checkpoint never meets a file-less node and later writes still reach
/// the vault.
#[test]
fn a_node_without_its_label_key_is_refused_at_write_time() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:Person {name: 'Ann'})").unwrap();
    }
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        for refused in [
            "CREATE (:Person {body: 'no name'})",
            "MATCH (p:Person {name: 'Ann'}) SET p.name = null",
            "MATCH (p:Person {name: 'Ann'}) REMOVE p.name",
        ] {
            let err = conn.query(refused).unwrap_err();
            assert!(
                err.to_string().contains("ConstraintValidationFailed"),
                "{refused}: {err}"
            );
        }
        conn.query("CREATE (:Person {name: 'Cy'})").unwrap();
        assert_eq!(
            row(&mut conn, "MATCH (p:Person) RETURN count(p) AS n"),
            vec![Value::Int(2)]
        );
    }
    assert!(vault.join("Person").join("Cy.md").exists());
}

#[test]
fn inferred_title_key_enforces_on_first_open_and_keeps_filenames_stable() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    relate_test_support::write_file(
        &vault.join("Book/Dune.md"),
        b"---\ntype: Book\ntitle: Dune\nauthor: Frank Herbert\n---\n\nsand\n",
    );
    relate_test_support::write_file(
        &vault.join("Book/Foundation.md"),
        b"---\ntype: Book\ntitle: Foundation\nauthor: Isaac Asimov\n---\n\npsychohistory\n",
    );
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        assert_eq!(
            row(
                &mut conn,
                "SHOW CONSTRAINTS YIELD name, type WHERE name = 'markdown_key_Book_title' RETURN name, type"
            ),
            vec![string("markdown_key_Book_title"), string("NODE_KEY")]
        );
        for refused in [
            "CREATE (:Book {body: 'no title'})",
            "CREATE (:Book {author: 'William Gibson'})",
            "CREATE (:Book {title: 'Dune', body: 'duplicate'})",
        ] {
            let err = conn.query(refused).unwrap_err();
            assert!(
                err.to_string().contains("ConstraintValidationFailed"),
                "{refused}: {err}"
            );
        }
        conn.query("CREATE (:Book {title: 'Neuromancer', author: 'William Gibson', body: 'sky'})")
            .unwrap();
        db.checkpoint().unwrap();
    }

    assert!(vault.join("Book/Dune.md").exists());
    assert!(vault.join("Book/Foundation.md").exists());
    assert!(vault.join("Book/Neuromancer.md").exists());
    assert!(!vault.join("Book/sand.md").exists());
    assert!(!vault.join("Book/Frank Herbert.md").exists());

    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    let titles: Vec<Value> = conn
        .query("MATCH (b:Book) RETURN b.title ORDER BY b.title")
        .unwrap()
        .rows
        .into_iter()
        .map(|mut r| r.remove(0))
        .collect();
    assert_eq!(
        titles,
        vec![string("Dune"), string("Foundation"), string("Neuromancer")]
    );
}

#[test]
fn inferred_stem_property_and_unique_checkpoint_inference_preserve_filenames() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    relate_test_support::write_file(
        &vault.join("Book/Dune.md"),
        b"---\ntype: Book\nslug: Dune\nauthor: Frank Herbert\n---\n\nsand\n",
    );
    relate_test_support::write_file(
        &vault.join("Book/Foundation.md"),
        b"---\ntype: Book\nslug: Foundation\nauthor: Isaac Asimov\n---\n\npsychohistory\n",
    );
    let uri = relate_test_support::uri(&vault);

    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("MATCH (b:Book {slug: 'Dune'}) SET b.year = 1965")
            .unwrap();
        conn.query(
            "CREATE (:Item {category: 'scifi', slug: 'dune'}), \
             (:Item {category: 'scifi', slug: 'foundation'})",
        )
        .unwrap();
        db.checkpoint().unwrap();
    }

    assert!(vault.join("Book/Dune.md").exists());
    assert!(vault.join("Book/Foundation.md").exists());
    assert!(!vault.join("Book/Frank Herbert.md").exists());
    assert!(vault.join("Item/dune.md").exists());
    assert!(vault.join("Item/foundation.md").exists());

    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (b:Book {slug: 'Dune'}) RETURN b.year"),
        vec![Value::Int(1965)]
    );
    assert_eq!(
        row(&mut conn, "MATCH (i:Item) RETURN count(i)"),
        vec![Value::Int(2)]
    );
}
