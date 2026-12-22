//! Load-path tests (ADR-0406 §4/§7): bootstrap inference over an
//! external vault, stub materialization, closed-engine edit pickup,
//! the walk's fail-closed rules, and the fold and set semantics.

use std::sync::Arc;

use super::{
    edit_record, int, node_by_name, open_markdown, person_graph, props, read_manifest, record,
    signature, string, write_manifest,
};
use crate::codec::sidecar::FileStat;
use crate::codec::sidecar::SidecarManifest;
use crate::codec::SnapshotCodecKind;
use crate::vfs::atomic_write;
use relate_core::Relationship;
use relate_core::{Node, Value};
use relate_executor::Graph;

fn write_external_vault(root: &std::path::Path) {
    let person = root.join("Person");
    let book = root.join("Book");
    let place = root.join("Place");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::create_dir_all(&book).unwrap();
    std::fs::create_dir_all(&place).unwrap();
    std::fs::write(
        person.join("Ada.md"),
        "---\ntype: Person\nname: Ada\nKNOWS:\n  - \"[[Person/Grace]]\"\n  - target: \"[[Place/Ithaca]]\"\n    how: ship\n  - \"[[Place/Nowhere]]\"\n---\n\nThe wanderer.\n",
    ).unwrap();
    std::fs::write(
        person.join("Grace.md"),
        "---\ntype: Person\nname: Grace\nrecords:\n  - alpha\n  - beta\n---\n",
    )
    .unwrap();
    std::fs::write(book.join("Dune.md"), "---\ntype: Book\ntitle: Dune\n---\n").unwrap();
    std::fs::write(
        place.join("Ithaca.md"),
        "---\ntype: Place\nname: Ithaca\n---\n",
    )
    .unwrap();
    // A root-level `.md` file loads as a node under the implicit
    // :Vault label (ADR-0406 §2) — ordinary vault content, but a node.
    std::fs::write(root.join("README.md"), "# My vault\n").unwrap();
}

#[test]
fn a_root_level_wal_label_directory_is_user_content_not_the_direct_wal_slot() {
    // A `:wal` label's files land in a root-level `wal/` directory —
    // exactly the classic codecs' direct-WAL spelling. The vault's
    // engine WAL is the `.relate/` sidecar, so the label directory
    // must never be misread as the direct-WAL slot (an ambiguity the
    // open would otherwise refuse): the engine must open the layout it
    // itself writes.
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("wal")).unwrap();
    std::fs::write(
        vault.join("wal/x.md"),
        "---\ntype: wal\nname: x\n---\ncontent",
    )
    .unwrap();
    std::fs::write(
        vault.join("Note.md"),
        "---\ntype: Person\nname: Note\n---\nbody",
    )
    .unwrap();
    let store = crate::parse_uri_with_options(
        vault.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let x = node_by_name(&graph, "x");
    assert_eq!(x.properties().get("name"), Some(&string("x")));
    // The engine re-writes the layout it just loaded: the round-trip
    // keeps the label directory and reopens over it.
    crate::checkpoint(&store, &graph, None).unwrap();
    let (reloaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(
        node_by_name(&reloaded, "x").properties().get("name"),
        Some(&string("x"))
    );
}

#[test]
fn bootstrap_loads_an_external_vault() {
    let dir = tempfile::tempdir().unwrap();
    write_external_vault(dir.path());
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();

    // 4 authored nodes + the root README under :Vault + the stub for
    // the unresolved [[Place/Nowhere]] (ADR-0406 §2, §4).
    let (nodes, rels) = signature(&graph);
    assert_eq!(nodes.len(), 6, "{nodes:?}");
    assert!(
        nodes.contains_key("Vault/README"),
        "root file under the implicit label"
    );
    assert!(nodes.contains_key("Place/Nowhere"), "stub materialized");
    let mut sorted = rels.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec![
            ("Person/Ada".into(), "KNOWS".into(), "Person/Grace".into()),
            ("Person/Ada".into(), "KNOWS".into(), "Place/Ithaca".into()),
            ("Person/Ada".into(), "KNOWS".into(), "Place/Nowhere".into()),
        ],
        "map-form props decode; the unresolved link reaches its stub"
    );
    // `records` is not a rel type (no bare-link evidence): a property.
    let grace = node_by_name(&graph, "Grace");
    assert!(grace.properties().contains_key("records"));
    // The body became the body property; the `title` label inferred its
    // key from the 1:1 property (no `name` on Book).
    let ada = node_by_name(&graph, "Ada");
    assert_eq!(
        ada.properties().get("body").and_then(Value::as_string),
        Some("The wanderer.")
    );
}

#[test]
fn a_label_directory_folding_to_the_reserved_root_label_is_refused() {
    // The codec's one identity relation is the case fold: a `vault/` or
    // `VAULT/` directory collides with the root files' implicit
    // `:Vault` namespace exactly like an exact-case `Vault/` directory,
    // judged once at the label derivation site — never re-judged
    // downstream with a second, exact-`==` spelling.
    for dir_name in ["Vault", "vault", "VAULT"] {
        let dir = tempfile::tempdir().unwrap();
        let label_dir = dir.path().join(dir_name);
        std::fs::create_dir_all(&label_dir).unwrap();
        std::fs::write(
            label_dir.join("note.md"),
            format!("---\ntype: {dir_name}\nname: note\n---\n"),
        )
        .unwrap();
        let store = crate::parse_uri_with_options(
            dir.path().to_str().unwrap(),
            None,
            Some(SnapshotCodecKind::Markdown),
        )
        .unwrap();
        let err = match crate::open_store::<relate_executor::Graph>(&store) {
            Err(err) => err,
            Ok(_) => panic!("label directory '{dir_name}' must collide with the root label"),
        };
        assert!(
            err.to_string()
                .contains("collides with the reserved implicit root label"),
            "{dir_name}: {err}"
        );
    }
}

#[test]
fn a_sidecar_rel_id_at_or_above_the_recorded_next_id_is_refused() {
    // The stable-id contract's rel half (ADR-0406 §5) carries
    // `restore_ids`' discipline: a sidecar recording a relationship id
    // at or above the seeded next id would hand a fresh relationship an
    // id a restored one already owns, so the load fails closed with the
    // corrupt-sidecar error instead of silently colliding.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let mut manifest = read_manifest(&store).unwrap().unwrap();
    let seed = manifest.next_rel_id;
    assert!(
        !manifest.rel_ids.is_empty(),
        "the checkpoint recorded the stable rel ids"
    );
    for id in manifest.rel_ids.values_mut() {
        *id = seed;
    }
    write_manifest(&store, &manifest);
    let err = crate::open_store::<relate_executor::Graph>(&store)
        .err()
        .expect("a sidecar rel id at the recorded next id must not load");
    assert!(err.to_string().contains("sidecar relationship id"), "{err}");
}

/// A hand-edited sidecar that restores two node keys to one id refuses
/// the open — never two nodes installed under one id, the later
/// replacing the earlier.
#[test]
fn a_sidecar_restoring_two_keys_to_one_node_id_is_refused() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let mut manifest = read_manifest(&store).unwrap().unwrap();
    assert!(
        manifest.node_ids.len() >= 2,
        "the checkpoint recorded the node ids"
    );
    let shared = *manifest.node_ids.values().next().unwrap();
    for id in manifest.node_ids.values_mut() {
        *id = shared;
    }
    write_manifest(&store, &manifest);
    let err = crate::open_store::<relate_executor::Graph>(&store)
        .err()
        .expect("two keys restored to one node id must not load");
    assert!(
        err.to_string()
            .contains(&format!("sidecar node id {shared} for")),
        "{err}"
    );
    assert!(err.to_string().contains("is already the id of"), "{err}");
}

#[test]
fn bootstrap_rejects_undeclared_map_links() {
    let dir = tempfile::tempdir().unwrap();
    let person = dir.path().join("Ledger");
    std::fs::create_dir_all(&person).unwrap();
    std::fs::write(
        person.join("A.md"),
        "---\ntype: Ledger\nname: A\nLEDGER:\n  - target: \"[[Ledger/B]]\"\n    amount: 3\n---\n",
    )
    .unwrap();
    std::fs::write(person.join("B.md"), "---\ntype: Ledger\nname: B\n---\n").unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    let err = crate::open_store::<relate_executor::Graph>(&store)
        .err()
        .expect("undeclared map links must fail");
    assert!(
        err.to_string().contains("LEDGER"),
        "error names the ambiguous key: {err}"
    );
}

#[test]
fn external_edits_land_with_an_empty_wal() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();

    // Edit a file in "Obsidian" while the engine is closed.
    let ada_path = dir.path().join("Person/Ada.md");
    let edited = std::fs::read_to_string(&ada_path)
        .unwrap()
        .replace("age: 36", "age: 37");
    std::fs::write(&ada_path, edited).unwrap();

    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let ada = node_by_name(&graph, "Ada");
    assert_eq!(
        ada.properties().get("age"),
        Some(&Value::Int(37)),
        "closed-engine vault edits are picked up at open"
    );
}

#[cfg(unix)]
#[test]
fn symlinked_vault_entry_is_refused_before_read_or_write() {
    use std::os::unix::fs::symlink;
    // A symlinked label directory would redirect the store's read,
    // write, and delete surface outside the vault root: the walk
    // refuses it before any of the three can reach the target.
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    write_external_vault(&vault);
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(
        elsewhere.join("Stowaway.md"),
        "---\ntype: Place\nname: Stowaway\n---\n",
    )
    .unwrap();
    symlink(&elsewhere, vault.join("Place2")).unwrap();
    let store = crate::parse_uri_with_options(
        vault.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let err = match crate::open_store::<relate_executor::Graph>(&store) {
        Err(e) => e,
        Ok(_) => panic!("a symlinked vault entry must fail closed at open"),
    };
    assert!(err.to_string().contains("symlink"), "{err}");
    // Nothing was written through or replaced at the symlink: it is
    // still a symlink, and the target file is untouched.
    assert!(std::fs::symlink_metadata(vault.join("Place2"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(elsewhere.join("Stowaway.md").is_file());
}

#[test]
fn a_case_only_duplicate_key_loads_the_first_spelling_and_folds_the_loser() {
    // On the case-sensitive MemoryVfs — a host filesystem can be
    // case-insensitive (macOS APFS), where the two files cannot even
    // coexist.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    let vfs = store.vfs();
    vfs.create_dir_all("Person").unwrap();
    atomic_write(
        &*vfs,
        "Person/Ada.md",
        b"---\ntype: Person\nname: Ada\n---\n\nThe first spelling wins.\n",
    )
    .unwrap();
    atomic_write(
        &*vfs,
        "Person/ada.md",
        b"---\ntype: Person\nname: ada\n---\n\nThe loser is deleted at checkpoint.\n",
    )
    .unwrap();
    let (graph, _) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    // One node — the first spelling in path order; the later row's
    // content is dropped, with the fold recorded as the warning.
    let (nodes, _) = signature(&graph);
    assert_eq!(nodes.len(), 1, "{nodes:?}");
    assert!(nodes.contains_key("Person/Ada"));
    crate::checkpoint(&store, &graph, None).unwrap();
    assert!(
        !vfs.exists("Person/ada.md").unwrap(),
        "the folded loser is deleted at checkpoint"
    );
    let manifest = read_manifest(&store).unwrap().unwrap();
    assert!(
        record(&manifest)
            .learned
            .folded_keys
            .contains("Person/ada.md"),
        "the fold is recorded in the learned schema"
    );
}

#[test]
fn parallel_identical_relationships_refuse_the_checkpoint() {
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("Ada"))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_node(Node::new(
            2,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("Grace"))]),
        ))
        .unwrap();
    for id in 1..=2 {
        graph
            .load_checkpoint_rel(Relationship::new(
                id,
                1,
                2,
                "KNOWS".into(),
                props(&[("since", int(1833))]),
            ))
            .unwrap();
    }
    graph.set_next_node_id(3);
    graph.set_next_rel_id(3);
    graph.set_commit_ts(1);

    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    // A link list is a set: two identical relationships would write one
    // link and the second would vanish at the next open — refused, never
    // merged (ADR-0877).
    let refused = crate::checkpoint(&store, &graph, None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("folder codec 'markdown': unsupported: Person/Ada has two KNOWS")
            && refused.contains("same properties"),
        "{refused}"
    );
    assert!(!dir.path().join("Person/Ada.md").exists());
}

#[test]
fn the_publication_gate_compares_every_overwritten_field() {
    // The gate is one whole-value comparison, so every field the load
    // overwrites participates by construction: each field alone, with
    // every other left equal, is drift and republishes — pinned per
    // field so a future derivation that decouples one cannot skip the
    // re-baseline, and a future eighth overwrite joins the gate for
    // free instead of hunting a hand-kept list.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();

    fn alone(manifest: &SidecarManifest, field: &str, mutate: impl Fn(&mut SidecarManifest)) {
        let mut drifted = manifest.clone();
        mutate(&mut drifted);
        assert!(drifted != *manifest, "{field} alone must be drift");
    }
    alone(&manifest, "files", |m| {
        m.files.insert("Person/X.md".into(), FileStat::of(b"x"));
    });
    alone(&manifest, "bodies", |m| {
        edit_record(m, |record| record.bodies.default.push("summary".into()));
    });
    alone(&manifest, "learned", |m| {
        edit_record(m, |record| {
            record.learned.rel_types.insert("STALE".into());
        });
    });
    alone(&manifest, "node_ids", |m| {
        m.node_ids.insert("Person/X".into(), 99);
    });
    alone(&manifest, "rel_ids", |m| {
        m.rel_ids.insert("stale identity".into(), 99);
    });
    alone(&manifest, "next_node_id", |m| {
        m.next_node_id += 1;
    });
    alone(&manifest, "next_rel_id", |m| {
        m.next_rel_id += 1;
    });
    // The untouched recording is never drift: an unchanged vault keeps
    // its sidecar.
    assert!(manifest.clone() == manifest);
}

/// The REL8-2039 vault shape: a conversion-debris `Draft`-primary file
/// carries the real `Source` label as an extra label and sorts before
/// every `Source/` file in walk order, while the todos' frontmatter
/// links `[[Source/ledger_todos]]` — the container rewire. The extra
/// label claim must not hijack the named label's own namespace.
#[test]
fn a_full_form_link_resolves_at_its_own_label_namespace_not_an_extra_label_claim() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for label in ["Draft", "Source", "Todo"] {
        std::fs::create_dir_all(root.join(label)).unwrap();
    }
    // The debris stub under Draft, first in walk order.
    std::fs::write(
        root.join("Draft/ledger_todos.md"),
        "---\ntype: Draft\nname: ledger_todos\n---\n",
    )
    .unwrap();
    // The extra-label claim: a Draft-primary file carrying Source —
    // walk order puts it before every real Source/ file.
    std::fs::write(
        root.join("Draft/wip.md"),
        "---\ntype: Draft\nname: wip\nlabels:\n  - Source\n---\n",
    )
    .unwrap();
    // The real container, in its own namespace.
    std::fs::write(
        root.join("Source/ledger_todos.md"),
        "---\ntype: Source\nname: ledger_todos\nkind: ledger\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Todo/task.md"),
        "---\ntype: Todo\nname: task\nPART_OF:\n  - \"[[Source/ledger_todos]]\"\n  - \"[[Source/LEDGER_TODOS]]\"\n---\n",
    )
    .unwrap();

    let (store, graph) = open_markdown(root).unwrap();
    let declared = signature(&graph);
    assert_eq!(
        declared.1,
        vec![(
            "Todo/task".to_string(),
            "PART_OF".to_string(),
            "Source/ledger_todos".to_string()
        )],
        "the link resolves at the named label's own namespace, not the extra-label claim; \\
         the case-variant key spelling folds onto the same relationship (set semantics, no \\
         duplicate stub)"
    );
    // The cycle the rewire runs through: load -> checkpoint -> reload
    // keeps the link the file declared (the pre-fix cycle rewrote the
    // file back to the Draft stub, silently reverting the rewire).
    crate::checkpoint(&store, &graph, None).unwrap();
    let task = std::fs::read_to_string(root.join("Todo/task.md")).unwrap();
    assert!(
        task.contains("- \"[[Source/ledger_todos]]\""),
        "the todo file keeps its declared link: {task}"
    );
    let (reloaded, _) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    assert_eq!(
        signature(&reloaded),
        declared,
        "the rewire survives the round trip"
    );
}

/// The secondary-label mapping ADR-0406 §2 defines: a link naming a
/// label no node carries as primary substitutes to the primary path of
/// the file that carries it as extra; a miss stubs under the **named**
/// label (§4: the stub's label comes from the wikilink), never under
/// the substituted primary. The extra label (`Writer`) sorts after the
/// directory label, so the node's primary label (the alphabetically
/// first) stays `Person` and the substitution is what the link exercises.
#[test]
fn a_secondary_label_link_substitutes_and_a_miss_stubs_under_the_named_label() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Person")).unwrap();
    std::fs::write(
        root.join("Person/Ada.md"),
        "---\ntype: Person\nname: Ada\nlabels:\n  - Writer\nKNOWS:\n  - \"[[writer/zed]]\"\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Person/Grace.md"),
        "---\ntype: Person\nname: Grace\nKNOWS:\n  - \"[[Writer/Ada]]\"\n  - \"[[Writer/Zed]]\"\n---\n",
    )
    .unwrap();

    let (store, graph) = open_markdown(root).unwrap();
    let (nodes, rels) = signature(&graph);
    // The hit substitutes to Person/Ada; both novel-target links —
    // Ada's case-variant `[[writer/zed]]` (walk order: Ada first) and
    // Grace's `[[Writer/Zed]]` — end at ONE stub node, keyed by the
    // first link's spelling: fold identity, one node, never a second
    // stub under the same fold.
    assert_eq!(
        rels,
        vec![
            (
                "Person/Ada".to_string(),
                "KNOWS".to_string(),
                "writer/zed".to_string()
            ),
            (
                "Person/Grace".to_string(),
                "KNOWS".to_string(),
                "Person/Ada".to_string()
            ),
            (
                "Person/Grace".to_string(),
                "KNOWS".to_string(),
                "writer/zed".to_string()
            ),
        ]
    );
    let stubs: Vec<&String> = nodes
        .keys()
        .filter(|key| relate_markdown::fold_case(key) == relate_markdown::fold_case("Writer/Zed"))
        .collect();
    assert_eq!(
        stubs.len(),
        1,
        "exactly one stub node for the one novel target (fold identity): {nodes:?}"
    );
    // The checkpoint renders the substituted hit at its canonical path
    // and materializes the stub as a real file in its own namespace.
    crate::checkpoint(&store, &graph, None).unwrap();
    let grace = std::fs::read_to_string(root.join("Person/Grace.md")).unwrap();
    assert!(
        grace.contains("- \"[[Person/Ada]]\"") && grace.contains("- \"[[writer/zed]]\""),
        "canonical render: {grace}"
    );
    let ada = std::fs::read_to_string(root.join("Person/Ada.md")).unwrap();
    assert!(
        ada.contains("- \"[[writer/zed]]\""),
        "the case-variant link renders at the stub's canonical spelling: {ada}"
    );
    assert!(
        root.join("writer/zed.md").exists(),
        "the stub gets a real file under the named label"
    );
}

#[test]
fn an_unparseable_frontmatter_block_fails_the_open_naming_the_file_and_line() {
    // ADR-0746: a present-but-unparseable frontmatter block refuses the
    // open — the same fail-closed shape as the key-mismatch refusal —
    // naming the file and the parser's message with its line. The
    // unquoted `": "` in a title is the corpus's own break: before the
    // refusal, such a file loaded body-only with every property and
    // every outgoing edge silently absent while fulltext still found
    // its body.
    let dir = tempfile::tempdir().unwrap();
    relate_test_support::write_file(
        &dir.path().join("Person/Ada.md"),
        b"---\ntype: Person\nname: Ada\ntitle: Broken: title\n---\nthe body\n",
    );
    let err = open_markdown(dir.path()).unwrap_err().to_string();
    assert!(
        err.contains("Person/Ada.md"),
        "the refusal names the file: {err}"
    );
    assert!(
        err.contains("line 3"),
        "the refusal names the offending line (the unquoted ': ' title): {err}"
    );
    assert!(
        err.contains("markdown frontmatter"),
        "the refusal carries the parser's message: {err}"
    );
}

#[test]
fn load_persists_inferred_keys_into_the_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    relate_test_support::write_file(
        &dir.path().join("Book/Dune.md"),
        b"---\ntype: Book\nslug: Dune\nauthor: Frank Herbert\n---\nsand\n",
    );
    relate_test_support::write_file(
        &dir.path().join("Book/Foundation.md"),
        b"---\ntype: Book\nslug: Foundation\nauthor: Isaac Asimov\n---\npsychohistory\n",
    );
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    let (graph, _wal) = crate::open_store::<Graph>(&store).unwrap();
    let manifest = read_manifest(&store).unwrap().unwrap();
    assert_eq!(
        record(&manifest)
            .learned
            .keys
            .get("Book")
            .map(String::as_str),
        Some("slug")
    );
    crate::checkpoint(&store, &graph, None).unwrap();
    assert!(dir.path().join("Book/Dune.md").exists());
    assert!(dir.path().join("Book/Foundation.md").exists());
    assert!(!dir.path().join("Book/Frank Herbert.md").exists());
    assert!(!dir.path().join("Book/sand.md").exists());
}
