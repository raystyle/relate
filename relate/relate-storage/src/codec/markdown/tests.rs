//! Markdown codec tests (ADR-0406 §7): the JSON roundtrip suite's
//! mirror on Native and Memory VFS, plus the checkpoint/id contracts
//! and stable ids. The refusals live in `tests/refusals.rs`, the
//! pipeline-specific suites beside their modules: `load/tests.rs`
//! (bootstrap, folds, edit pickup) and `tests/journal.rs` (the markdown
//! view class's crash recovery); the sidecar layer's own tests (probe,
//! walk order, the stat-first guard) in `sidecar/tests.rs`. The shared
//! graph builders and oracles live here.

use super::*;
use crate::codec::folder::FolderFiles;
use crate::codec::sidecar::{SidecarManifest, VaultWalk, ENGINE_DIR, JOURNAL_DIR, MANIFEST};
use crate::codec::SnapshotCodecKind;
use crate::vfs::read_to_vec;
use crate::CodecOpenConfig;
use relate_core::Node;
use relate_core::{PropertyMap, Relationship, Temporal, Value};
use relate_executor::Graph;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The vault's sidecar, `None` before the first publication — the
/// host's record, the markdown codec's state inside it
/// ([`record`] reads it, [`edit_record`] edits it).
pub(super) fn read_manifest(target: &StoreTarget) -> Result<Option<SidecarManifest>> {
    crate::codec::sidecar::read_manifest_core(target)
}

/// The markdown codec's record the sidecar's state holds.
pub(super) fn record(manifest: &SidecarManifest) -> MarkdownRecord {
    MarkdownRecord::of(&manifest.state).unwrap()
}

/// Edit the markdown codec's record inside the sidecar's state — the
/// one copy of it the sidecar holds.
pub(super) fn edit_record(manifest: &mut SidecarManifest, edit: impl FnOnce(&mut MarkdownRecord)) {
    let mut record = record(manifest);
    edit(&mut record);
    manifest.state = record.into_state();
}

/// Publish `manifest` as the vault's sidecar — a hand edit of the
/// engine's state.
pub(super) fn write_manifest(target: &StoreTarget, manifest: &SidecarManifest) {
    let bytes = serde_json::to_vec_pretty(manifest).unwrap();
    crate::atomic_write(&*target.vfs(), MANIFEST, &bytes).unwrap();
}

/// Every node file of the vault at `target`, by path, with its bytes.
pub(super) fn node_files(target: &StoreTarget) -> BTreeMap<String, Vec<u8>> {
    let vfs = target.vfs();
    VaultWalk::new(&*vfs, &FolderFiles::of_store(target))
        .vault()
        .unwrap()
        .into_iter()
        .map(|f| (f.walked.path, f.bytes))
        .collect()
}

pub(super) fn string(value: &str) -> Value {
    Value::String(Arc::from(value))
}

pub(super) fn int(value: i64) -> Value {
    Value::Int(value)
}

fn list(values: Vec<Value>) -> Value {
    Value::List(Arc::new(values))
}

pub(super) fn props(entries: &[(&str, Value)]) -> Arc<PropertyMap> {
    PropertyMap::share(
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn no_props() -> Arc<PropertyMap> {
    PropertyMap::share(BTreeMap::new())
}

pub(super) fn graph_of(nodes: &[(i64, Vec<String>, Arc<PropertyMap>)]) -> Graph {
    let graph = Graph::default();
    for (id, labels, properties) in nodes {
        graph
            .load_checkpoint_node(Node::new(
                *id,
                Arc::new(labels.clone()),
                Arc::clone(properties),
            ))
            .unwrap();
    }
    graph.set_next_node_id(nodes.iter().map(|(id, _, _)| *id).max().unwrap_or(0) + 1);
    graph.set_next_rel_id(1);
    graph.set_commit_ts(7);
    graph
}

pub(super) fn single_node_graph(labels: Vec<String>, properties: Arc<PropertyMap>) -> Graph {
    graph_of(&[(1, labels, properties)])
}

fn vault_is_untouched(store: &StoreTarget) {
    let files = node_files(store);
    assert!(
        files.is_empty(),
        "the plan-time refusal left files behind: {:?}",
        files.keys().collect::<Vec<_>>()
    );
    assert!(
        !store.vfs().exists(MANIFEST).unwrap(),
        "the plan-time refusal left a published sidecar behind"
    );
    assert!(
        !store.vfs().exists(JOURNAL_DIR).unwrap(),
        "the plan-time refusal left a staged journal behind"
    );
}

fn refused_at_the_plan(store: &StoreTarget, graph: &Graph, needle: &str) -> String {
    let text = crate::checkpoint(store, graph, None)
        .unwrap_err()
        .to_string();
    assert!(text.contains(needle), "expected {needle:?}, got: {text}");
    vault_is_untouched(store);
    text
}

pub(super) fn refused_key_choice_at_the_plan(
    store: &StoreTarget,
    graph: &Graph,
    label: &str,
    needle: &str,
) {
    let text = refused_at_the_plan(store, graph, needle);
    assert!(
        text.ends_with(&relate_codec_markdown::key_property_remedy(label)),
        "missing key-choice remedy for :{label}: {text}"
    );
}

pub(super) fn committed_at_the_plan(store: &StoreTarget, graph: &Graph, path: &str) {
    crate::checkpoint(store, graph, None).unwrap();
    assert!(store.vfs().exists(path).unwrap(), "missing {path}");
}

pub(super) fn refused_at_the_open(store: &StoreTarget, needle: &str) {
    let text = crate::open_store::<relate_executor::Graph>(store)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(text.contains(needle), "expected {needle:?}, got: {text}");
}

pub(super) fn person_graph() -> Graph {
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Person".into()]),
            props(&[
                ("name", string("Ada")),
                ("age", int(36)),
                ("tags", list(vec![string("pioneer"), string("math")])),
                (
                    "born",
                    Value::temporal(Temporal::Duration {
                        months: 0,
                        days: 1,
                        nanos: 0,
                    }),
                ),
                ("body", string("Analytical engine pioneer.")),
            ]),
        ))
        .unwrap();
    graph
        .load_checkpoint_node(Node::new(
            2,
            Arc::new(vec!["Person".into()]),
            props(&[("name", string("Grace"))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_node(Node::new(
            3,
            Arc::new(vec!["Company".into(), "Org".into()]),
            props(&[("name", string("X")), ("founded", int(1911))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_rel(Relationship::new(
            1,
            1,
            2,
            "KNOWS".into(),
            props(&[("since", int(1833))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_rel(Relationship::new(2, 1, 3, "PARTNERS".into(), no_props()))
        .unwrap();
    graph.set_next_node_id(4);
    graph.set_next_rel_id(3);
    graph.set_commit_ts(7);
    graph
}

/// Nodes keyed by vault identity, relationships keyed by their triple.
type GraphSignature = (BTreeMap<String, Vec<String>>, Vec<(String, String, String)>);

pub(super) fn signature(graph: &Graph) -> GraphSignature {
    let mut nodes = BTreeMap::new();
    // The node's vault key, recorded per id while the nodes map is
    // built, so the relationship pass reads it instead of re-deriving
    // the label/name key for every endpoint.
    let mut key_by_id: BTreeMap<i64, String> = BTreeMap::new();
    for id in graph.all_node_ids_at(u64::MAX) {
        let node = graph.node_at(id, u64::MAX).unwrap();
        // `name` is genuinely absent on nodes whose key property is
        // another string (Book keys on `title`): the empty name is the
        // oracle's honest fallback, not a fabricated default over an
        // invariant-bound value.
        let name = node
            .properties()
            .get("name")
            .and_then(Value::as_string)
            .unwrap_or_default()
            .to_string();
        let mut labels: Vec<String> = node.labels().to_vec();
        labels.sort();
        let key = format!("{}/{}", labels[0], name);
        key_by_id.insert(id, key.clone());
        nodes.insert(key, labels);
    }
    let mut rels = Vec::new();
    for id in graph.all_rel_ids_at(u64::MAX) {
        let rel = graph.rel_at(id, u64::MAX).unwrap();
        let endpoint = |node_id: i64| {
            key_by_id
                .get(&node_id)
                .expect("every relationship endpoint is a walked node")
                .clone()
        };
        rels.push((
            endpoint(rel.start),
            rel.rel_type().to_string(),
            endpoint(rel.end),
        ));
    }
    rels.sort();
    (nodes, rels)
}

/// Open the markdown store at `dir` — the shared harness of the
/// codec's vault test files: the target (the caller needs it for
/// checkpoints) beside the graph, the open's own error carried for the
/// refusal suites. The WAL handle drops here; the writer lease rides
/// the target the caller drops when it reopens.
pub(super) fn open_markdown(
    dir: &std::path::Path,
) -> relate_core::Result<(crate::StoreTarget, relate_executor::Graph)> {
    let store = crate::parse_uri_with_options(
        dir.to_str().unwrap(),
        None,
        Some(crate::codec::SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store)?;
    Ok((store, graph))
}

/// The suite's one find-node-by-name scan.
pub(super) fn node_by_name(graph: &Graph, name: &str) -> Node {
    graph
        .all_node_ids_at(u64::MAX)
        .into_iter()
        .map(|id| graph.node_at(id, u64::MAX).unwrap())
        .find(|node| {
            node.properties()
                .get("name")
                .and_then(Value::as_string)
                .is_some_and(|key| key == name)
        })
        .expect("the test graph holds the named node")
}

fn assert_markdown_roundtrip(store: &StoreTarget) {
    let graph = person_graph();
    crate::checkpoint(store, &graph, None).unwrap();
    let vfs = store.vfs();
    let ada = read_to_vec(&*vfs, "Person/Ada.md").unwrap();
    let ada = String::from_utf8(ada).unwrap();
    assert!(
        ada.starts_with("---\ntype: Person\nage: 36\n"),
        "deterministic frontmatter order: {ada}"
    );
    assert!(ada.contains("KNOWS:\n  - since: 1833\n    target: \"[[Person/Grace]]\"\n"));
    assert!(ada.contains("PARTNERS:\n  - \"[[Company/X]]\"\n"));
    assert!(ada.contains("---\n\nAnalytical engine pioneer.\n"));
    assert!(vfs.exists("index.md").unwrap());
    assert!(vfs.exists("log.md").unwrap());
    assert!(vfs.exists("Person/index.md").unwrap());

    let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(store).unwrap();
    assert_eq!(signature(&loaded), signature(&graph));
    assert_eq!(loaded.commit_ts(), 7);
    // Temporal and list properties survive the tagged-encoding detour
    // (looked up by name: load assigns ids in path order, Company first).
    let ada = node_by_name(&loaded, "Ada");
    let original = node_by_name(&graph, "Ada");
    assert_eq!(
        ada.properties().get("tags"),
        original.properties().get("tags")
    );
    assert_eq!(
        ada.properties().get("born"),
        original.properties().get("born")
    );

    // Idempotence: a second checkpoint of the reloaded graph changes no
    // guarded vault byte (formatting is stable, not churning). log.md is
    // the changelog — the first checkpoint logs the initial adds, so the
    // byte comparison runs from the second checkpoint onward.
    crate::checkpoint(store, &loaded, None).unwrap();
    let before = node_files(store);
    let before_views = (
        read_to_vec(&*vfs, "index.md").unwrap(),
        read_to_vec(&*vfs, "log.md").unwrap(),
    );
    let second = crate::open_store::<relate_executor::Graph>(store)
        .unwrap()
        .0;
    crate::checkpoint(store, &second, None).unwrap();
    let after = node_files(store);
    let after_views = (
        read_to_vec(&*vfs, "index.md").unwrap(),
        read_to_vec(&*vfs, "log.md").unwrap(),
    );
    assert_eq!(before, after);
    assert_eq!(before_views, after_views, "views are deterministic");
}

#[test]
fn markdown_snapshot_roundtrip_native_vfs() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    assert_markdown_roundtrip(&store);
}

#[test]
fn a_case_only_key_rename_survives_checkpoint() {
    // `SET n.name = 'Ada'` over `Person/ada.md` renames the node's file
    // by casing alone: on a case-insensitive filesystem the old and new
    // spellings are one physical file, so the checkpoint must delete
    // the stale spelling BEFORE writing the new one — after would
    // unlink the file the write just produced (silent node loss;
    // visible on the macOS leg of the matrix, invisible on Linux).
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(vault.join("Person")).unwrap();
    std::fs::write(
        vault.join("Person/ada.md"),
        "---\ntype: Person\nname: ada\n---\nbody",
    )
    .unwrap();
    let store = crate::parse_uri_with_options(
        vault.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let node = node_by_name(&graph, "ada");
    graph.begin_write().unwrap();
    graph
        .set_property_node(node.id, "name", string("Ada"))
        .unwrap();
    graph.commit_write();
    crate::checkpoint(&store, &graph, None).unwrap();
    // The renamed node's file holds the new spelling's content, and the
    // node survives a reopen.
    let bytes = read_to_vec(&*store.vfs(), "Person/Ada.md").unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("name: Ada"), "{text}");
    let (reloaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let ada = node_by_name(&reloaded, "Ada");
    assert_eq!(ada.properties().get("name"), Some(&string("Ada")));
}

#[test]
fn markdown_snapshot_roundtrip_memory_vfs() {
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    assert_markdown_roundtrip(&store);
}

#[test]
fn an_open_engine_write_survives_its_own_checkpoint_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let (graph, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    // A node added in-session (id above the loaded range).
    graph.begin_write().unwrap();
    let mary = graph
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("name".to_string(), string("Mary"))]),
        )
        .unwrap();
    graph.commit_write();
    assert!(mary > 3, "the added node lands above the loaded range");
    crate::checkpoint_with_lsn(&store, &graph, 1, None).unwrap();
    assert!(store.vfs().exists("Person/Mary.md").unwrap());
    let (reloaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let (nodes, _) = signature(&reloaded);
    assert!(nodes.contains_key("Person/Mary"));
}

#[test]
fn type_and_labels_properties_round_trip_through_demotion() {
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Book".into(), "Read".into()]),
            props(&[
                ("name", string("Dune")),
                ("type", string("novel")),
                ("labels", string("meta")),
            ]),
        ))
        .unwrap();
    graph.set_next_node_id(2);
    graph.set_commit_ts(1);

    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();
    let store =
        crate::parse_uri_with_options(uri, None, Some(SnapshotCodecKind::Markdown)).unwrap();
    crate::checkpoint(&store, &graph, None).unwrap();
    let text = read_to_vec(&*store.vfs(), "Book/Dune.md").unwrap();
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("type: Book\ntype_property: novel\nlabels_property: meta\n"));
    assert!(text.contains("labels:\n  - Read\n"));
    let (loaded, _wal) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    let node = loaded.node_at(1, u64::MAX).unwrap();
    assert_eq!(
        node.properties().get("type").and_then(Value::as_string),
        Some("novel")
    );
    assert_eq!(
        node.properties().get("labels").and_then(Value::as_string),
        Some("meta")
    );
    assert_eq!(
        node.labels().to_vec(),
        vec!["Book".to_string(), "Read".to_string()]
    );
}

#[test]
fn an_in_session_vault_node_never_writes_to_the_vault_root() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    // A root file the vault already holds — under the old ambient-shape
    // guard its mere existence let any in-session :Vault node write a
    // NEW root file; provenance must refuse.
    std::fs::write(
        vault.join("readme.md"),
        "---\ntype: Vault\nname: readme\n---\n",
    )
    .unwrap();
    let store = crate::parse_uri_with_options(
        vault.to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .unwrap();
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec![VAULT_LABEL.to_string()]),
            props(&[("name", string("readme"))]),
        ))
        .unwrap();
    graph
        .load_checkpoint_node(Node::new(
            2,
            Arc::new(vec![VAULT_LABEL.to_string()]),
            props(&[("name", string("Fresh"))]),
        ))
        .unwrap();
    graph.set_commit_ts(1);
    let err = crate::checkpoint(&store, &graph, None).unwrap_err();
    assert!(
        err.to_string().contains("never writes to the vault root"),
        "{err}"
    );
}

#[test]
fn node_and_relationship_ids_are_stable_across_checkpoints() {
    // ADR-0406 §5's WAL-recovery contract: id-based WAL replay after a
    // checkpoint must address the same entities the writes named, so a
    // reload restores the ids the checkpoint recorded — proven by the
    // second checkpoint recording the identical id maps.
    let store = crate::memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
    crate::checkpoint(&store, &person_graph(), None).unwrap();
    let first = read_manifest(&store).unwrap().unwrap();
    let (reloaded, _) = crate::open_store::<relate_executor::Graph>(&store).unwrap();
    crate::checkpoint(&store, &reloaded, None).unwrap();
    let second = read_manifest(&store).unwrap().unwrap();
    assert_eq!(
        first.node_ids, second.node_ids,
        "node ids drifted across reload"
    );
    assert_eq!(
        first.rel_ids, second.rel_ids,
        "relationship ids drifted across reload"
    );
}

/// The ADR-0460 body-properties suite, split from this file's shared
/// builders (the no-1k-line rule).
mod bodies;
mod journal;

mod label_keys;

/// The ADR-0804 exclusion suite, split the same way: the frozen-set
/// override the Follow reload threads, beside the matcher's own unit
/// tests in the implementation module.
mod exclude;

mod bytes_durability;
mod legacy_adoption;
/// The load-path suite.
mod load;
mod name_cap;
mod normalization;
mod ontology_file;
/// The refusal suite: explicit opens over foreign stores, checkpoint
/// refusals, fail-closed walk rules and the codec's answer mapping.
mod refusals;
mod sidecar_bound;
mod unbootstrapped_readonly;
mod uuid_durability;
mod vault_read;
