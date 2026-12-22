//! The markdown codec's refusals (ADR-0406 §4/§5, ADR-0877): an
//! explicit markdown open over a store of another codec, the
//! checkpoint's reserved-view and key-collision refusals, the
//! fail-closed walk rules, and how the codec answers the host with its
//! pipeline's failures.

use super::*;
use relate_model::folder_codec::CodecErrorKind;

/// The refusal's kind (ADR-0877): `unsupported` for a graph the encode
/// cannot write, `malformed` for a file the decode cannot read.
fn kind_of(err: &Error) -> CodecErrorKind {
    match err {
        Error::CodecRefused { error, .. } => error.kind,
        other => panic!("not a codec refusal: {other:?}"),
    }
}

#[test]
fn an_explicit_markdown_open_over_an_envelope_only_store_is_refused_before_the_lease() {
    // The envelope-only classic state (its graph objects removed, the
    // root manifest.json envelope remaining) is evidence too: the
    // refusal must precede any engine-state creation, and a markdown
    // vault's own unrelated manifest.json (which does not parse as an
    // envelope) must never trip it.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("manifest.json"),
        r#"{"codec":"parquet","checkpoint_lsn":4}"#,
    )
    .unwrap();
    let err = match crate::parse_uri_with_options(
        dir.path().to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    ) {
        Err(err) => err,
        Ok(_) => panic!("expected refusal, the explicit markdown open succeeded"),
    };
    assert!(err.to_string().contains("mixed snapshot codecs"), "{err}");
    assert!(
        !dir.path().join(ENGINE_DIR).exists(),
        "the refusal must precede any engine-state creation"
    );
    // (A root manifest.json is engine-reserved namespace in any codec:
    // `read_envelope` treats any parseable one as a classic envelope
    // and the resolver refuses the mismatch — this guard only fires
    // earlier, on the explicit-classic subset, never on a directory
    // the resolver would have accepted.)
}

#[test]
fn an_explicit_markdown_open_over_a_classic_store_is_refused_before_the_lease() {
    // The directory already carries a classic codec's root evidence
    // (`graph.json`): an explicit markdown request must fail closed
    // before the default-WAL lease materializes `.relate/wal` and
    // its role marker inside that store.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("graph.json"), "{}").unwrap();
    let err = match crate::parse_uri_with_options(
        dir.path().to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    ) {
        Err(err) => err,
        Ok(_) => panic!("expected refusal, the explicit markdown open succeeded"),
    };
    assert!(err.to_string().contains("mixed snapshot codecs"), "{err}");
    assert!(
        !dir.path().join(ENGINE_DIR).exists(),
        "the refusal must precede any engine-state creation"
    );
}

#[test]
fn a_reserved_view_name_is_refused_at_checkpoint_not_silently_overwritten() {
    // A node whose file would land on `Person/index.md` is refused at
    // checkpoint: the regenerated view would otherwise overwrite it and
    // the node would silently disappear at the next open.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("index"))]),
        ))
        .unwrap();
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(err.to_string().contains("reserved view"), "{err}");
    assert_eq!(kind_of(&err), CodecErrorKind::Unsupported, "{err}");
}

#[test]
fn a_nested_reserved_view_name_is_refused_at_checkpoint() {
    // A nested key (`sub/index`) lands on `Person/sub/index.md` — the
    // reserved name hides in the path's final segment, and the walk
    // skips it at every level, so the refusal judges the planned path,
    // never the whole filename string.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("sub/index"))]),
        ))
        .unwrap();
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(
        err.to_string()
            .contains("reserved view file 'Person/sub/index.md'"),
        "{err}"
    );
}

#[test]
fn a_case_only_duplicate_key_is_refused_at_checkpoint() {
    // `Ada` and `ada` of one label fold to one vault identity at load
    // (the loser drops at canonicalization), so the write side refuses
    // the same collision — a committed graph must round-trip to the
    // same node count, never silently N−1.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let graph = Graph::default();
    for (id, name) in [(1, "Ada"), (2, "ada")] {
        graph
            .load_checkpoint_node(Node::new(
                id,
                Arc::new(vec!["Person".into()]),
                props(&[("name", string(name))]),
            ))
            .unwrap();
    }
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(err.to_string().contains("share the key value"), "{err}");
    assert_eq!(kind_of(&err), CodecErrorKind::Unsupported, "{err}");
}

#[test]
fn fail_closed_rules() {
    // Label-less node.
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec![]),
            props(&[("name", string("Ada"))]),
        ))
        .unwrap();
    graph.set_next_node_id(2);
    graph.set_commit_ts(1);
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(err.to_string().contains("no label"), "{err}");
    assert_eq!(kind_of(&err), CodecErrorKind::Unsupported, "{err}");

    // Missing key property.
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(1, Arc::new(vec!["Person".into()]), no_props()))
        .unwrap();
    graph.set_next_node_id(2);
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(
        err.to_string()
            .contains("requires a non-null unique 'name'"),
        "{err}"
    );
    assert_eq!(kind_of(&err), CodecErrorKind::Unsupported, "{err}");

    // Duplicate key values within a label.
    let graph = Graph::default();
    for id in 1..=2 {
        graph
            .load_checkpoint_node(Node::new(
                id,
                Arc::new(vec!["Person".into()]),
                props(&[("name", string("Ada"))]),
            ))
            .unwrap();
    }
    graph.set_next_node_id(3);
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(err.to_string().contains("share the key value"), "{err}");
    assert_eq!(kind_of(&err), CodecErrorKind::Unsupported, "{err}");
}

/// A vault file the decode cannot read refuses the open as
/// `malformed` — the store's refusal, never the graph's.
#[test]
fn an_unreadable_vault_file_refuses_the_open_as_malformed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Person")).unwrap();
    std::fs::write(
        dir.path().join("Person/Ada.md"),
        "---\ntype: Person\nname: Grace\n---\n",
    )
    .unwrap();
    let err = open_markdown(dir.path()).map(|_| ()).unwrap_err();
    assert!(
        err.to_string().contains("does not match its filename"),
        "{err}"
    );
    assert_eq!(kind_of(&err), CodecErrorKind::Malformed, "{err}");
}

// The fixture needs a filesystem that permits control bytes in
// names: Windows refuses them at creation (InvalidFilename), the OS
// itself enforcing the rule the walk implements on unix.
#[cfg(unix)]
#[test]
fn a_control_byte_in_a_non_node_entry_is_skipped_not_fatal() {
    // The rust round-7 pin: the control-byte refusal scopes to the
    // entries the walk would load — a foreign non-`.md` name carrying
    // a control byte (macOS custom-icon `Icon\r` files, extraction
    // residue) is skipped like any other non-node entry, never fatal
    // to the open.
    let dir = tempfile::tempdir().unwrap();
    let person = dir.path().join("Person");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::write(
        person.join("Ada.md"),
        "---\ntype: Person\ntitle: Ada\n---\nbody\n",
    )
    .unwrap();
    std::fs::write(person.join("Icon\r"), b"mac custom icon payload\n").unwrap();
    let refused = open_markdown(dir.path());
    assert!(
        refused.is_ok(),
        "a non-node control-byte sibling is skipped, not fatal: {:?}",
        refused.err()
    );
    let (_, graph) = refused.unwrap();
    assert_eq!(graph.all_node_ids().len(), 1, "the node file still loads");
}

#[cfg(unix)]
#[test]
fn a_control_byte_in_a_node_file_name_still_refuses() {
    // The refusal's own half: a NODE file whose name carries a control
    // byte can never round-trip — the walk refuses it closed.
    let dir = tempfile::tempdir().unwrap();
    let person = dir.path().join("Person");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::write(
        person.join("Ad\u{1}a.md"),
        "---\ntype: Person\ntitle: Ada\n---\nbody\n",
    )
    .unwrap();
    let refused = open_markdown(dir.path())
        .map(|(_, graph)| graph)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("carries a control byte in its name"),
        "the control-byte node file refuses: {refused}"
    );
}
