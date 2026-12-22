//! The ADR-0804 exclusion suite: the frozen-set override a Follow
//! reload threads through the open — the session's resolution governs
//! the reload's walk, not the config file it re-reads. The matcher's
//! own unit tests live in the implementation module; the facade-level
//! acceptance (the malformed drop, the not-drift reopen, the settings
//! row) lives in the relate crate's integration suites.

use super::*;

/// ADR-0804: a frozen exclusion set — a Follow reload's session
/// resolution, threaded as the open's override — governs the reopen's
/// walk, not the config file it re-reads: the session's admission is
/// stable, and an edited `relate.yaml` changes the next open, never
/// the session (the preview set's own mid-follow rule).
#[test]
fn a_frozen_exclusion_set_governs_the_reopen_not_the_edited_file() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("Person")).unwrap();
    std::fs::create_dir_all(vault.join("inbox")).unwrap();
    std::fs::write(
        vault.join("Person/Ada.md"),
        "---\ntype: Person\nname: Ada\n---\nbody",
    )
    .unwrap();
    std::fs::write(
        vault.join("inbox/Clip.md"),
        "---\ntype: Note\ntitle: Broken: title\n---\nbody",
    )
    .unwrap();
    std::fs::write(
        vault.join("relate.yaml"),
        "version: 1\nmarkdown:\n  exclude:\n    - inbox/**\n",
    )
    .unwrap();
    let (store, graph) = open_markdown(&vault).unwrap();
    assert_eq!(
        graph.all_node_ids_at(u64::MAX).len(),
        1,
        "the drop is excluded at the session's open"
    );
    crate::checkpoint(&store, &graph, None).unwrap();
    drop(graph);
    drop(store);
    // The edit while the session is down: the file now admits the drop.
    std::fs::write(vault.join("relate.yaml"), "version: 1\n").unwrap();
    let store = crate::parse_uri_with_options(
        vault.to_str().unwrap(),
        None,
        Some(crate::codec::SnapshotCodecKind::Markdown),
    )
    .unwrap();
    // The Follow-style reload carries the session's frozen admission:
    // the walk still admits exactly the session's files — the
    // malformed drop stays out and the reload is clean.
    let admission = crate::OpenAdmission::Frozen(vec!["inbox/**".to_string()]);
    let opened = crate::open_store_notifying::<Graph>(
        &store,
        relate_core::Error::WAL_PAYLOAD_CAP_BYTES,
        &mut |_| {},
        &admission,
    )
    .unwrap();
    assert_eq!(
        opened.store.graph.all_node_ids_at(u64::MAX).len(),
        1,
        "the frozen set governs the reload's walk"
    );
    drop(opened);
    drop(store);
    // The control: a fresh open resolves the edited file and the
    // admitted drop's malformed frontmatter refuses it (ADR-0746) —
    // the edit did take effect, for the next open.
    let refused = match open_markdown(&vault) {
        Err(error) => error,
        Ok(_) => panic!("the edited file governs a fresh open"),
    };
    assert!(refused.to_string().contains("inbox/Clip.md"), "{refused}");
}
