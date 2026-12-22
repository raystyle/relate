//! The repository's own decision log as a markdown-vault corpus
//! self-check (ADR-0746): a copy of `docs/adr` with its committed
//! ontology (`docs/ontology.yaml`, ADR-0649) opens as a store, every
//! file must load with the properties the vault's queries key on, and
//! the corpus round-trips through checkpoint and reload. The check
//! that would have caught the corpus incident — three ADR files whose
//! unquoted `": "` titles failed the frontmatter parse and silently
//! loaded body-only, invisible to every by-status and by-area query:
//! under the old tolerance the property oracle fails, under ADR-0746
//! the open refuses.
//!
//! The oracles double as corpus hygiene pins: the node count equals
//! the copied `.md` file count (a dangling REFERENCES wikilink would
//! materialize a stub node beyond it — a ghost node), and every
//! `:adr` node carries `name`, `status` and `area` as strings (a
//! frontmatter key the grammar silently dropped would leave one
//! absent). Every oracle reads the copied vault — the same directory
//! the store loaded — never the tracked source beside it.

mod vault_support;

use std::path::{Path, PathBuf};

use relate_core::{Node, Value};
use relate_storage::{open_store, parse_uri_with_options, SnapshotCodecKind};
use relate_test_support::uri;
use vault_support::{
    assert_idempotent_recheckpoint, copy_dir, copy_dir_preserving_nested, is_node_file,
};

/// The repository root (crate → `relate/` → repo): the decision log
/// and the committed ontology beside it.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Copy `docs/adr` and `docs/ontology.yaml` into a throwaway vault
/// root — the same shape the documented workflow opens, never the
/// tracked `docs/` itself (a writable open checkpoints onto it) — and
/// return the vault root beside the copied node-file count: the
/// copy's own walk returning what it wrote, counted through the one
/// node-file class, so every oracle below measures exactly what the
/// store loaded.
fn adr_vault(root: &Path) -> (PathBuf, usize) {
    let docs = repo_root().join("docs");
    let vault = root.join("vault");
    let copied = copy_dir(&docs.join("adr"), &vault.join("adr"));
    std::fs::copy(docs.join("ontology.yaml"), vault.join("ontology.yaml")).unwrap();
    let node_files = copied.iter().filter(|rel| is_node_file(rel)).count();
    (vault, node_files)
}

/// The oracle's one property lookup: present and a string, or the
/// refusal naming the node and the key — one spelling for all three
/// keys (`name` first; a missing name can name only the id, the name
/// is what is missing).
fn string_property<'n>(node: &'n Node, key: &str) -> &'n str {
    node.properties()
        .get(key)
        .and_then(Value::as_string)
        .unwrap_or_else(|| {
            panic!(
                "node {}: property '{key}' must load as a string — a frontmatter \
                 key that fails to parse or render would leave it absent",
                node.id
            )
        })
}

/// The corpus's node count must equal its copied `.md` file count —
/// every file one node, no stubs, no drops — and every `:adr` node
/// carries `name`, `status` and `area` as strings.
fn assert_corpus_fully_loaded(graph: &relate_executor::Graph, copied_files: usize) {
    let ids = graph.all_node_ids_at(u64::MAX);
    assert_eq!(
        ids.len(),
        copied_files,
        "every copied docs/adr file loads as exactly one node — a stub (dangling \
         REFERENCES) or a dropped file breaks the count"
    );
    for id in ids {
        let node = graph.node_at(id, u64::MAX).unwrap();
        string_property(&node, "name");
        string_property(&node, "status");
        string_property(&node, "area");
    }
}

#[test]
fn the_adr_corpus_round_trips_through_the_codec() {
    let workspace = tempfile::tempdir().unwrap();
    let (vault, copied_files) = adr_vault(workspace.path());
    let ontology_bytes = std::fs::read(vault.join("ontology.yaml")).unwrap();
    let store =
        parse_uri_with_options(uri(&vault), None, Some(SnapshotCodecKind::Markdown)).unwrap();
    let (graph, _wal) = open_store::<relate_executor::Graph>(&store).unwrap();
    assert_corpus_fully_loaded(&graph, copied_files);

    relate_storage::checkpoint(&store, &graph, None).unwrap();
    // The canonical render re-parses with the same properties — the
    // round trip's second half.
    let (reloaded, _wal) = open_store::<relate_executor::Graph>(&store).unwrap();
    assert_corpus_fully_loaded(&reloaded, copied_files);

    // The idempotent-re-checkpoint policy every vault e2e suite shares.
    assert_idempotent_recheckpoint(&store, &reloaded, "the adr corpus");
    // The engine reads the committed ontology and never writes it
    // (ADR-0649): it survives the two checkpoints byte-identical.
    assert_eq!(
        std::fs::read(vault.join("ontology.yaml")).unwrap(),
        ontology_bytes,
        "the committed ontology file is never rewritten"
    );
}

#[test]
fn the_docs_tree_opens_writable_without_nested_databases() {
    let workspace = tempfile::tempdir().unwrap();
    let docs = repo_root().join("docs");
    assert!(
        docs.join("ontology.yaml").is_file(),
        "expected repo docs/ontology.yaml at {}",
        docs.display()
    );
    let vault = workspace.path().join("docs");
    copy_dir_preserving_nested(&docs, &vault);
    let _store = parse_uri_with_options(uri(&vault), None, Some(SnapshotCodecKind::Markdown))
        .expect(
            "docs/ is the repository's ADR markdown vault and must open writable without \
             nested .rl bundles or database identity markers",
        );
}
