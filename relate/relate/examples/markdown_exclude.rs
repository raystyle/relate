//! The markdown vault's exclusion list (ADR-0804, ADR-0877):
//! `relate.yaml`'s `folder.exclude` key (alias `markdown.exclude`)
//! keeps untrusted raw drops — clipped
//! articles, templates, exports — out of the vault walk, so their
//! contents cannot refuse the open (ADR-0746's frontmatter refusal is
//! scoped to admitted files). The list resolves once at open, every
//! walk role honors it, and `SHOW SETTINGS` reports it.
//!
//! Run with `cargo run -p relate --example markdown_exclude`.

use std::path::Path;

use relate::{Database, OpenOptions, SnapshotCodecKind, Value};

fn main() -> relate::Result<()> {
    // A vault with an untrusted drop beside its graph: one note, and
    // an `inbox/` clip whose frontmatter does not parse — the shape
    // that refuses the whole open unexcluded.
    let root = tempfile::tempdir().expect("create temp root");
    let vault = root.path().join("vault");
    seed_vault(&vault);

    // The declaration: `folder.exclude` is the `folder:` namespace's
    // key beside `folder.ontology` (the `markdown:` namespace spells
    // both as aliases), a list of store-root-relative glob patterns.
    // `inbox/**` names the whole subtree; a pattern matching a
    // directory (or any ancestor of a path) excludes it.
    let config = "version: 1\nfolder:\n  exclude:\n    - inbox/**\n";
    std::fs::write(vault.join("relate.yaml"), config).expect("write relate.yaml");

    let opts = OpenOptions {
        snapshot_codec: Some(SnapshotCodecKind::Markdown),
        ..OpenOptions::default()
    };
    let uri = vault.to_str().expect("a UTF-8 path");
    let db = Database::open_with(uri, opts.clone())?;
    let mut conn = db.connect()?;

    // The open succeeded where the unexcluded vault refuses, and the
    // graph is exactly the admitted files.
    let result = conn.query("MATCH (n) RETURN count(*) AS n")?;
    assert_eq!(result.rows[0][0], Value::Int(1), "only the admitted note");

    // `SHOW SETTINGS` reports the resolved list (ADR-0804 decision 6):
    // one row while non-empty, its value the JSON array of patterns,
    // its description naming the store's file.
    let result = conn.query(
        "SHOW SETTINGS YIELD name, value \
         WHERE name = 'relate.folder.exclude' RETURN value",
    )?;
    assert_eq!(
        result.rows[0][0],
        Value::String("[\"inbox/**\"]".into()),
        "the resolved list, as reported"
    );
    drop(conn);

    // An edit to an excluded path while the engine is closed is not
    // drift: the drop was never engine content, so the reopen is clean.
    drop(db);
    std::fs::write(vault.join("inbox/Clip.md"), "not even frontmatter").expect("edit the drop");
    let db = Database::open_with(uri, opts)?;
    let mut conn = db.connect()?;
    let result = conn.query("MATCH (n) RETURN count(*) AS n")?;
    assert_eq!(result.rows[0][0], Value::Int(1), "still exactly the note");
    Ok(())
}

/// The vault fixture: `Person/Ada.md` well-formed, `inbox/Clip.md`
/// with the ADR-0746 corpus-incident shape (an unquoted `": "` in a
/// value) that refuses the unexcluded open.
fn seed_vault(vault: &Path) {
    let person = vault.join("Person");
    std::fs::create_dir_all(&person).expect("create Person");
    std::fs::write(
        person.join("Ada.md"),
        "---\ntype: Person\nname: Ada\n---\n\nAnalytical engine pioneer.\n",
    )
    .expect("write Ada");
    let inbox = vault.join("inbox");
    std::fs::create_dir_all(&inbox).expect("create inbox");
    std::fs::write(
        inbox.join("Clip.md"),
        "---\ntype: Note\ntitle: Broken: title\n---\nthe pasted body\n",
    )
    .expect("write the clip");
}
