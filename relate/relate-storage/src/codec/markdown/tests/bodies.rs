//! The ADR-0460 body-properties suite: the SPEC grammar, the
//! first-bare-then-sections render, sidecar recording and the
//! config-free reopen, replace semantics, and the guard refusals.

use super::*;

/// The body-properties suite's graph: a Person carrying the default
/// list's two properties, a Person carrying only the later one, and a
/// Book carrying its per-label list.
fn body_graph() -> Graph {
    graph_of(&[
        (
            1,
            vec!["Person".to_string()],
            props(&[
                ("name", string("Ada")),
                ("summary", string("The primary text.")),
                ("notes", string("Scratch thoughts.")),
            ]),
        ),
        (
            2,
            vec!["Person".to_string()],
            props(&[("name", string("Grace")), ("notes", string("Only notes."))]),
        ),
        (
            3,
            vec!["Book".to_string()],
            props(&[
                ("title", string("Dune")),
                ("summary", string("A desert novel.")),
                ("review", string("Kept the spice flowing.")),
            ]),
        ),
    ])
}

fn body_store(dir: &std::path::Path, bodies: Option<MarkdownBodyProperties>) -> StoreTarget {
    let uri = dir.to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    match bodies {
        Some(bodies) => store
            .with_codec_config(CodecOpenConfig::MarkdownBodies(bodies))
            .unwrap(),
        None => store,
    }
}

#[test]
fn body_properties_render_first_bare_then_sections() {
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(
        dir.path(),
        Some(MarkdownBodyProperties::parse("summary,notes;Book=summary,review").unwrap()),
    );
    crate::checkpoint(&store, &body_graph(), None).unwrap();
    let vfs = store.vfs();
    // The full two-property node: the first bare, the second sectioned;
    // neither listed property remains in frontmatter.
    let ada = String::from_utf8(read_to_vec(&*vfs, "Person/Ada.md").unwrap()).unwrap();
    assert_eq!(
        ada,
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n\n## notes\n\nScratch \
         thoughts.\n"
    );
    // A later entry present alone keeps its heading — rendered bare it
    // would re-parse as the first entry's text.
    let grace = String::from_utf8(read_to_vec(&*vfs, "Person/Grace.md").unwrap()).unwrap();
    assert_eq!(
        grace,
        "---\ntype: Person\nname: Grace\n---\n\n## notes\n\nOnly notes.\n"
    );
    // The per-label list overrides the default for the Book label.
    let dune = String::from_utf8(read_to_vec(&*vfs, "Book/Dune.md").unwrap()).unwrap();
    assert_eq!(
        dune,
        "---\ntype: Book\ntitle: Dune\n---\n\nA desert novel.\n\n## review\n\nKept the \
         spice flowing.\n"
    );
}

/// Body properties installed after the vault's folder open was first
/// consulted still govern the checkpoint: the configuration slot holds
/// the one open, replaced by the installer — never a copy made before
/// the configuration arrived.
#[test]
fn body_properties_installed_after_the_open_was_consulted_govern() {
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(dir.path(), None);
    assert!(store.folder().is_some(), "a markdown vault's folder open");
    let store = store
        .with_codec_config(CodecOpenConfig::MarkdownBodies(
            MarkdownBodyProperties::parse("summary,notes").unwrap(),
        ))
        .unwrap();
    crate::checkpoint(&store, &body_graph(), None).unwrap();
    let ada = String::from_utf8(read_to_vec(&*store.vfs(), "Person/Ada.md").unwrap()).unwrap();
    assert_eq!(
        ada,
        "---\ntype: Person\nname: Ada\n---\n\nThe primary text.\n\n## notes\n\nScratch \
         thoughts.\n"
    );
}

#[test]
fn body_properties_are_recorded_in_the_sidecar_and_survive_reopen_without_config() {
    // The vault is self-describing (ADR-0460): a fresh open with no
    // configuration parses the sections from the sidecar's recorded
    // list, and its checkpoint re-renders the identical files.
    let dir = tempfile::tempdir().unwrap();
    let config = MarkdownBodyProperties::parse("summary,notes;Book=summary,review").unwrap();
    let store = body_store(dir.path(), Some(config.clone()));
    crate::checkpoint(&store, &body_graph(), None).unwrap();

    let recorded = record(&read_manifest(&store).unwrap().unwrap()).bodies;
    assert_eq!(recorded, config);
    // The lease of the first open must be dropped before a second
    // target can lease the same directory.
    drop(store);

    let fresh = body_store(dir.path(), None);
    let (loaded, _) = crate::open_store::<relate_executor::Graph>(&fresh).unwrap();
    let ada = node_by_name(&loaded, "Ada");
    assert_eq!(
        ada.properties().get("summary"),
        Some(&string("The primary text."))
    );
    assert_eq!(
        ada.properties().get("notes"),
        Some(&string("Scratch thoughts."))
    );
    let grace = node_by_name(&loaded, "Grace");
    assert_eq!(grace.properties().get("summary"), None);
    assert_eq!(
        grace.properties().get("notes"),
        Some(&string("Only notes."))
    );
    assert_eq!(signature(&loaded), signature(&body_graph()));
    // The config-free checkpoint re-renders the identical node bytes
    // (the idempotence contract, through the sidecar-carried config).
    let before = super::node_files(&fresh);
    crate::checkpoint(&fresh, &loaded, None).unwrap();
    let after = super::node_files(&fresh);
    assert_eq!(before, after);
}

#[test]
fn an_explicit_body_property_config_replaces_the_recorded_one() {
    // ADR-0460's replace semantics: an explicit config at open replaces
    // the sidecar's wholesale — a section no longer in the list becomes
    // the first property's text (no text is lost, the structure is
    // reinterpreted) — and the next checkpoint records the new config.
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(
        dir.path(),
        Some(MarkdownBodyProperties::parse("summary,notes").unwrap()),
    );
    crate::checkpoint(&store, &body_graph(), None).unwrap();
    drop(store);

    let replacement = body_store(
        dir.path(),
        Some(MarkdownBodyProperties::parse("summary").unwrap()),
    );
    let (loaded, _) = crate::open_store::<relate_executor::Graph>(&replacement).unwrap();
    let ada = node_by_name(&loaded, "Ada");
    // The whole body is the single configured property's text now.
    assert_eq!(
        ada.properties().get("summary"),
        Some(&string(
            "The primary text.\n\n## notes\n\nScratch thoughts."
        ))
    );
    assert_eq!(ada.properties().get("notes"), None);
    crate::checkpoint(&replacement, &loaded, None).unwrap();
    let recorded = record(&read_manifest(&replacement).unwrap().unwrap()).bodies;
    assert_eq!(recorded, MarkdownBodyProperties::parse("summary").unwrap());
}

#[test]
fn a_body_property_named_like_a_rel_type_fails_closed_at_checkpoint() {
    // The vocabulary disjointness (ADR-0460 generalizing ADR-0406's
    // `body` rule): a rel type whose name is in the list would swallow
    // the section heading's property at reload.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown)
        .unwrap()
        .with_codec_config(CodecOpenConfig::MarkdownBodies(
            MarkdownBodyProperties::parse("summary,KNOWS").unwrap(),
        ))
        .unwrap();
    let graph = person_graph();
    graph
        .load_checkpoint_node(Node::new(
            4,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("X")), ("summary", string("S."))]),
        ))
        .unwrap();
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains("is a body property of this label"),
        "{err}"
    );
}

#[test]
fn a_body_property_config_on_a_non_markdown_store_fails_the_install() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
    let err = store
        .with_codec_config(CodecOpenConfig::MarkdownBodies(
            MarkdownBodyProperties::parse("summary").unwrap(),
        ))
        .expect_err("the install must refuse a non-markdown store");
    assert!(
        err.to_string()
            .contains("the configuration would be ignored"),
        "{err}"
    );
}

#[test]
fn the_key_inference_skips_the_labels_body_properties() {
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(
        dir.path(),
        Some(MarkdownBodyProperties::parse("Design=architecture").unwrap()),
    );
    let graph = single_node_graph(
        vec!["Design".to_string()],
        props(&[
            (
                "architecture",
                string("A layered design with many concerns."),
            ),
            ("id", string("d1")),
        ]),
    );
    crate::checkpoint(&store, &graph, None).unwrap();
    let file = String::from_utf8(read_to_vec(&*store.vfs(), "Design/d1.md").unwrap()).unwrap();
    assert_eq!(
        file,
        "---\ntype: Design\nid: d1\n---\n\nA layered design with many concerns.\n"
    );
    assert_eq!(
        record(&read_manifest(&store).unwrap().unwrap())
            .learned
            .keys,
        BTreeMap::from([("Design".to_string(), "id".to_string())])
    );
    drop(store);
    let fresh = body_store(dir.path(), None);
    let (loaded, _) = crate::open_store::<relate_executor::Graph>(&fresh).unwrap();
    let design = loaded
        .all_node_ids_at(u64::MAX)
        .into_iter()
        .map(|id| loaded.node_at(id, u64::MAX).unwrap())
        .find(|node| node.labels().first().is_some_and(|l| l == "Design"))
        .expect("the reopen loaded the Design node");
    assert_eq!(design.properties().get("id"), Some(&string("d1")));
    assert_eq!(
        design.properties().get("architecture"),
        Some(&string("A layered design with many concerns."))
    );
}

#[test]
fn a_label_whose_only_string_is_a_body_property_refuses_at_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(dir.path(), None);
    let graph = single_node_graph(
        vec!["Note".to_string()],
        props(&[
            (
                "body",
                string("A long note body that is prose, not a filename."),
            ),
            ("rank", int(3)),
        ]),
    );
    refused_key_choice_at_the_plan(
        &store,
        &graph,
        "Note",
        "node 1 has no 'name' property for the :Note it carries",
    );
}

#[test]
fn a_body_property_named_like_the_key_refuses_at_the_plan_and_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let config = MarkdownBodyProperties::parse("Note=name").unwrap();
    let store = body_store(dir.path(), Some(config.clone()));
    let graph = single_node_graph(
        vec!["Note".to_string()],
        props(&[("name", string("Some prose body.")), ("rank", int(1))]),
    );
    refused_key_choice_at_the_plan(
        &store,
        &graph,
        "Note",
        "the key property 'name' of label :Note is a body property",
    );

    drop(store);
    let note = dir.path().join("Note");
    std::fs::create_dir_all(&note).unwrap();
    std::fs::write(
        note.join("x.md"),
        "---\ntype: Note\n---\n\nHand-authored prose.\n",
    )
    .unwrap();
    let fresh = body_store(dir.path(), Some(config));
    refused_at_the_open(
        &fresh,
        "Note/x.md: the key property 'name' of label :Note is a body property",
    );
}

#[test]
fn a_stale_learned_key_does_not_mask_a_walked_labels_body_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = body_store(dir.path(), None);
    let graph = graph_of(&[
        (
            1,
            vec!["Archive".to_string()],
            props(&[("name", string("a")), ("body", string("prose."))]),
        ),
        (
            2,
            vec!["Note".to_string()],
            props(&[("name", string("n")), ("body", string("prose."))]),
        ),
    ]);
    crate::checkpoint(&store, &graph, None).unwrap();
    let mut manifest = read_manifest(&store).unwrap().unwrap();
    edit_record(&mut manifest, |rec| {
        rec.learned.keys = BTreeMap::from([
            ("Archive".to_string(), "body".to_string()),
            ("Note".to_string(), "body".to_string()),
        ]);
    });
    manifest.files.remove("Archive/a.md");
    write_manifest(&store, &manifest);
    std::fs::remove_file(dir.path().join("Archive").join("a.md")).unwrap();
    drop(store);

    let fresh = body_store(dir.path(), None);
    refused_at_the_open(
        &fresh,
        "Note/n.md: the key property 'body' of label :Note is a body property",
    );
}
