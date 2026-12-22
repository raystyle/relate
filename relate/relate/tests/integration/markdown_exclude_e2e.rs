//! ADR-0804's end-to-end suite: the declared `markdown.exclude`
//! boundary through the public `Database` API — the excluded drop that
//! cannot refuse the open, the not-drift reopen, the write gate's
//! refusals, the session-set census pin, and the dirty-WAL edited-list
//! refusal. Split from the ADR-0406 vault e2e (the no-1k-line rule);
//! the shared fixture lives in the test tree's fixture home.

use crate::common;

use std::path::{Path, PathBuf};

use relate::SnapshotCodecKind;
use relate::{Database, Value};

use common::rows::row;
use common::store::{edit_store_json, opts, read_store_json, write_store_config};
use common::values::string;
use relate::CloneOptions;

/// ADR-0804's fixture: the untrusted-drop vault the test tree's one
/// fixture home builds ([`common::vault::vault_with_untrusted_drop`]).
fn seed_vault_with_untrusted_drop(root: &Path) -> PathBuf {
    let vault = root.join("vault");
    common::vault::vault_with_untrusted_drop(&vault);
    vault
}

/// ADR-0804: a declared exclusion keeps the drop out of the vault walk
/// — the open the malformed frontmatter would refuse (ADR-0746) now
/// succeeds, the graph is exactly the admitted files, and `SHOW
/// SETTINGS` reports the resolved list. The first half is the control:
/// without the declaration the refusal owns the whole open.
#[test]
fn an_excluded_drop_never_loads_and_cannot_refuse_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_vault_with_untrusted_drop(dir.path());
    let uri = vault.to_str().unwrap();
    // Control: the unexcluded vault refuses, naming the drop's file.
    let refused = Database::open_with(uri, opts(SnapshotCodecKind::Markdown))
        .err()
        .expect("the unexcluded vault refuses on the malformed drop")
        .to_string();
    assert!(
        refused.contains("inbox/Clip.md"),
        "the control refuses on the drop: {refused}"
    );
    // The declaration keeps the whole subtree out of the walk.
    write_store_config(
        &vault,
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    );
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n) RETURN count(*)"),
        vec![Value::Int(1)],
        "the graph is exactly the admitted files"
    );
    assert_eq!(
        row(
            &mut conn,
            "SHOW SETTINGS YIELD name, value WHERE name = 'relate.folder.exclude' RETURN value"
        ),
        vec![string("[\"inbox/**\"]")],
        "SHOW SETTINGS reports the resolved list (ADR-0804 decision 6)"
    );
}

/// ADR-0804: an edit to an excluded path while the engine is closed is
/// not drift — the exact shape that re-baselines an admitted file lands
/// unseen. The reopen's walk runs under the set THIS open's load
/// resolved (the config it just read), so the excluded files are
/// outside the walk and outside the stats the previous checkpoint
/// recorded — nothing differs, the reopen is a clean re-baseline, and
/// the drop was never engine content.
#[test]
fn an_edit_to_an_excluded_path_is_not_drift() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_vault_with_untrusted_drop(dir.path());
    let uri = vault.to_str().unwrap();
    write_store_config(
        &vault,
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    );
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        db.checkpoint().unwrap();
    }
    // Edits while closed: a rewrite of the drop and a brand-new broken
    // file in the same subtree — both invisible to the guard.
    std::fs::write(vault.join("inbox/Clip.md"), "not even frontmatter anymore").unwrap();
    std::fs::write(
        vault.join("inbox/New.md"),
        "---\ntype: Note\ntitle: Broken: again\n---\n",
    )
    .unwrap();
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n) RETURN count(*)"),
        vec![Value::Int(1)]
    );
}

/// ADR-0804 decision 5: the checkpoint refuses a plan whose node file
/// would land in an excluded path — data the next open cannot read
/// back is never silently dropped — naming the path, the list, and the
/// file that owns it. Both spellings of the gate in one table: the
/// byte-exact match, and the case-folded match that catches the
/// case-variant a case-insensitive filesystem would land inside the
/// excluded subtree physically (the fold-aware half).
#[test]
fn a_write_that_would_land_in_an_excluded_path_refuses_the_checkpoint() {
    for label in ["inbox", "INBOX"] {
        let rendered = format!("{label}/Clip.md");
        let dir = tempfile::tempdir().unwrap();
        let vault = seed_vault_with_untrusted_drop(dir.path());
        let uri = vault.to_str().unwrap();
        write_store_config(
            &vault,
            "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
        );
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query(&format!("CREATE (:{label} {{name: 'Clip'}})"))
            .unwrap();
        let refused = db.checkpoint().unwrap_err().to_string();
        assert!(
            refused.contains(&format!(
                "folder codec 'markdown': encode: the patch writes '{rendered}', which the \
                 store's exclude list keeps out of the walk"
            )) && refused.contains("relate.yaml"),
            "{label}: the refusal names the path and the list: {refused}"
        );
    }
}

/// ADR-0804 decision 4: the walk skips an excluded subtree before it
/// stats any entry, so a symlink inside it refuses nothing — the same
/// entry unexcluded is ADR-0406's walk refusal.
#[cfg(unix)]
#[test]
fn a_symlink_inside_an_excluded_directory_refuses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_vault_with_untrusted_drop(dir.path());
    let outside = dir.path().join("outside.md");
    std::fs::write(&outside, "outside the vault").unwrap();
    std::os::unix::fs::symlink(&outside, vault.join("inbox/link.md")).unwrap();
    // Control: the symlinked entry refuses the unexcluded walk.
    let refused = Database::open_with(vault.to_str().unwrap(), opts(SnapshotCodecKind::Markdown))
        .err()
        .expect("the unexcluded vault refuses on the symlink")
        .to_string();
    assert!(
        refused.contains("inbox/link.md is a symlink"),
        "the control refuses on the symlink: {refused}"
    );
    write_store_config(
        &vault,
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    );
    let db =
        Database::open_with(vault.to_str().unwrap(), opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n) RETURN count(*)"),
        vec![Value::Int(1)]
    );
}

/// The dirty-WAL guard walks under the exclusion set THIS open's load
/// admitted — the config it just read, never the sidecar's recorded
/// set (ADR-0804): a `markdown.exclude` edit between the checkpoint
/// and the reopen shifts the admission, and the guard refuses the
/// replay over a differently-admitted base instead of passing the
/// older expectation silently. The vault's files stay untouched on
/// disk — only the contract moved.
#[test]
fn an_edited_exclude_list_with_a_dirty_wal_refuses_the_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_vault_with_untrusted_drop(dir.path());
    let uri = vault.to_str().unwrap();
    // The drop is well-formed here — admitted at this session's open,
    // a node in the graph — and its write stays uncheckpointed (the
    // crash-after-fsync shape), so the WAL holds deltas past the
    // checkpoint LSN.
    std::fs::write(
        vault.join("inbox/Clip.md"),
        "---\ntype: Note\ntitle: Clip\n---\nthe pasted body\n",
    )
    .unwrap();
    write_store_config(&vault, "version: 1\n");
    {
        let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
        let mut conn = db.connect().unwrap();
        assert_eq!(
            row(&mut conn, "MATCH (n) RETURN count(*)"),
            vec![Value::Int(2)]
        );
        conn.query("CREATE (:Team {name: 'Relate'})").unwrap();
        db.leak_without_checkpoint();
    }
    // The edit while the engine is down: the drop's subtree is now
    // excluded — a shifted admission under a dirty WAL, with every
    // vault byte unchanged.
    write_store_config(
        &vault,
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    );
    let refused = Database::open_with(uri, opts(SnapshotCodecKind::Markdown))
        .err()
        .expect("the shifted admission refuses the dirty-WAL reopen")
        .to_string();
    assert!(
        refused.contains(
            "the markdown vault changed on disk while uncheckpointed writes were pending"
        ),
        "the guard names the replay refusal: {refused}"
    );
    // Reverting the edit recovers the open — the refusal left every
    // durable byte untouched.
    write_store_config(&vault, "version: 1\n");
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let mut conn = db.connect().unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n) RETURN count(*)"),
        vec![Value::Int(3)],
        "the drop, the note and the replayed write all load"
    );
}

/// The checkpoint's census walks under the SESSION's admission set —
/// the cut carries it (ADR-0804) — never the sidecar's record: a
/// foreign sidecar rewritten under a live session (a concurrent
/// writer's republish) cannot steer the deletion phase over files the
/// session's graph never admitted, and cannot persist its foreign set
/// — the session's checkpoint republishes its own.
#[test]
fn a_foreign_sidecar_exclusion_set_cannot_steer_the_session_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let vault = seed_vault_with_untrusted_drop(dir.path());
    let uri = vault.to_str().unwrap();
    write_store_config(
        &vault,
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    );
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    db.checkpoint().unwrap();
    // The foreign act: rewrite the engine-owned sidecar's exclusion
    // set under the live session, as a concurrently republishing
    // writer would leave behind.
    let image = SnapshotCodecKind::Markdown.checkpoint_image();
    edit_store_json(&vault, image, |sidecar| {
        sidecar["exclude"] = serde_json::json!(["Person/**"]);
    });
    // The session's checkpoint: the census walks under the session's
    // set (inbox excluded, Person admitted), the plan renders every
    // node the graph holds, and the published sidecar carries the
    // session's set — the foreign one is overwritten, never inherited.
    db.checkpoint().unwrap();
    let republished = read_store_json(&vault, image);
    assert_eq!(
        republished["exclude"],
        serde_json::json!(["inbox/**"]),
        "the session's set is the checkpoint's truth"
    );
    // And the vault still holds the session's admitted files.
    assert!(vault.join("Person/Ada.md").is_file());
    assert!(vault.join("inbox/Clip.md").is_file());
}

/// ADR-0804, ADR-0877: the store config is one of a folder store's
/// guarded files, so an edit to its exclusion list while uncheckpointed
/// writes are pending is the dirty-WAL guard's refusal — the clone's open
/// of the source refuses before any publish could meet a node the edited
/// contract forbids, and no destination is left behind.
#[test]
fn a_publish_over_an_exclude_edit_under_pending_writes_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    // The source vault: checkpointed clean, then a write left
    // uncheckpointed (the crash-after-fsync shape) — the inbox node
    // lives only in the WAL, never in a vault file.
    {
        let db =
            Database::open_with(src.to_str().unwrap(), opts(SnapshotCodecKind::Markdown)).unwrap();
        db.checkpoint().unwrap();
        db.connect()
            .unwrap()
            .execute("CREATE (:inbox {name: 'Clip'})")
            .unwrap();
        db.leak_without_checkpoint();
    }
    // The edit while the source is closed: the contract now excludes
    // the node's path.
    write_store_config(&src, "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n");
    let dest = dir.path().join("dest");
    let refused = Database::clone(
        src.to_str().unwrap(),
        dest.to_str().unwrap(),
        CloneOptions::default(),
    )
    .expect_err("the edited contract under pending writes refuses the source's open")
    .to_string();
    assert!(
        refused.contains(
            "the markdown vault changed on disk while uncheckpointed writes were pending"
        ),
        "the dirty-WAL guard covers the store config: {refused}"
    );
    // The refusal left no destination behind (the failed open's
    // cleanup removed what the create had begun).
    assert!(!dest.exists(), "a refused clone leaves no destination");
}
