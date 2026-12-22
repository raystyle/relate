use std::sync::Arc;

use relate_core::Value;
use relate_executor::Graph;

use super::fixtures::{id_of, set_name, text, Tap};
use crate::{atomic_write, SnapshotCodecKind, StoreTarget, Vfs};

struct IncrementalVault {
    _dir: tempfile::TempDir,
    tap: Arc<Tap>,
    target: StoreTarget,
    graph: Graph,
}

impl IncrementalVault {
    fn seeded() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let native: Arc<dyn Vfs> = Arc::new(crate::NativeVfs::new(dir.path().to_path_buf()));
        let tap = Tap::new(native);

        for i in 0..30 {
            let path = format!("Person/N{i:02}.md");
            let links = match i {
                0 | 2 => "KNOWS:\n  - \"[[Person/N01]]\"\n",
                _ => "",
            };
            let body = format!("---\ntype: Person\nname: N{i:02}\nage: {i}\n{links}---\n");
            atomic_write(&*tap, &path, body.as_bytes()).unwrap();
        }
        atomic_write(
            &*tap,
            "ontology.yaml",
            b"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\nid: test-vault\nversion: \"1\"\nnodes:\n  person:\n    label: Person\n    properties:\n      name: { type: STRING, key: true }\nrelationships:\n  knows:\n    type: KNOWS\n    from: { node: person }\n    to: { node: person }\n",
        )
        .unwrap();

        let target = Self::open_target(&tap);
        let (graph, _) = crate::open_store::<Graph>(&target).unwrap();
        crate::checkpoint(&target, &graph, None).unwrap();
        Self {
            _dir: dir,
            tap,
            target,
            graph,
        }
    }

    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    fn open_target(tap: &Arc<Tap>) -> StoreTarget {
        StoreTarget::from_vfs_with_codec(tap.clone(), SnapshotCodecKind::Markdown).unwrap()
    }

    fn reopen(&self) -> (StoreTarget, Graph) {
        let target = Self::open_target(&self.tap);
        let (graph, _) = crate::open_store::<Graph>(&target).unwrap();
        (target, graph)
    }

    fn reset_counters(&self) {
        self.tap.opened.clear();
        self.tap.take_published();
    }

    fn node_reads(&self) -> Vec<String> {
        self.tap
            .opened
            .reads_of("Person/")
            .into_iter()
            .filter(|p| !p.ends_with("/index.md"))
            .collect()
    }
}

fn set_age(graph: &Graph, id: i64, age: i64) {
    graph.begin_write().unwrap();
    graph.set_property_node(id, "age", Value::Int(age)).unwrap();
    graph.commit_write();
}

#[test]
fn property_update_reads_only_dirty_node_and_skips_ontology() {
    let vault = IncrementalVault::seeded();
    let n01_id = id_of(&vault.graph, "N01");
    vault.reset_counters();

    set_age(&vault.graph, n01_id, 99);
    crate::checkpoint(&vault.target, &vault.graph, None).unwrap();

    assert_eq!(vault.node_reads(), vec!["Person/N01.md"]);
    assert_eq!(vault.tap.opened.read_opens("ontology.yaml"), 0);
    let published = vault.tap.take_published();
    assert_eq!(published.get("Person/N01.md"), Some(&1));
    assert_eq!(published.get("Person/N00.md"), None);
    assert_eq!(published.get("Person/N02.md"), None);
}

#[test]
fn node_creation_reads_zero_existing_node_files() {
    let vault = IncrementalVault::seeded();
    vault.reset_counters();

    vault.graph.begin_write().unwrap();
    vault
        .graph
        .create_node(
            vec!["Person".to_string()],
            [
                ("name".to_string(), Value::String("N30".into())),
                ("age".to_string(), Value::Int(30)),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    vault.graph.commit_write();
    crate::checkpoint(&vault.target, &vault.graph, None).unwrap();

    assert!(vault.node_reads().is_empty());
    assert_eq!(vault.tap.opened.read_opens("ontology.yaml"), 0);
    assert!(text(&*vault.tap, "Person/N30.md").contains("name: N30"));
}

#[test]
fn node_rekey_reads_and_updates_incoming_link_sources() {
    let vault = IncrementalVault::seeded();
    let n01_id = id_of(&vault.graph, "N01");
    vault.reset_counters();

    set_name(&vault.graph, n01_id, "N01Renamed");
    crate::checkpoint(&vault.target, &vault.graph, None).unwrap();

    assert_eq!(
        vault.node_reads(),
        vec!["Person/N00.md", "Person/N01.md", "Person/N02.md"]
    );
    assert!(!vault.tap.exists("Person/N01.md").unwrap());
    assert!(text(&*vault.tap, "Person/N01Renamed.md").contains("name: N01Renamed"));
    assert!(text(&*vault.tap, "Person/N00.md").contains("[[Person/N01Renamed]]"));
    assert!(text(&*vault.tap, "Person/N02.md").contains("[[Person/N01Renamed]]"));
}

#[test]
fn relationship_deletion_reads_only_endpoints_and_clears_link() {
    let vault = IncrementalVault::seeded();
    let n00_id = id_of(&vault.graph, "N00");
    let n01_id = id_of(&vault.graph, "N01");
    let knows_id = vault
        .graph
        .all_rel_ids_at(u64::MAX)
        .into_iter()
        .find(|&id| {
            vault
                .graph
                .rel_at(id, u64::MAX)
                .is_some_and(|r| r.start == n00_id && r.end == n01_id)
        })
        .unwrap();
    vault.reset_counters();

    vault.graph.begin_write().unwrap();
    vault.graph.delete_rel(knows_id);
    vault.graph.commit_write();
    crate::checkpoint(&vault.target, &vault.graph, None).unwrap();

    assert_eq!(vault.node_reads(), vec!["Person/N00.md", "Person/N01.md"]);
    assert!(!text(&*vault.tap, "Person/N00.md").contains("KNOWS"));
    assert!(text(&*vault.tap, "Person/N02.md").contains("[[Person/N01]]"));
}

#[test]
fn clean_reopen_stays_incremental() {
    let vault = IncrementalVault::seeded();
    let (target, graph) = vault.reopen();
    let n05_id = id_of(&graph, "N05");
    vault.reset_counters();

    set_age(&graph, n05_id, 555);
    crate::checkpoint(&target, &graph, None).unwrap();

    assert_eq!(vault.node_reads(), vec!["Person/N05.md"]);
    assert_eq!(vault.tap.opened.read_opens("ontology.yaml"), 0);
}

#[test]
fn external_edit_rebaseline_falls_back_once_then_resumes_incremental() {
    let vault = IncrementalVault::seeded();
    atomic_write(
        &*vault.tap,
        "Person/N06.md",
        b"---\ntype: Person\nname: N06\nage: 606\n---\n",
    )
    .unwrap();
    let (target, graph) = vault.reopen();
    let n07_id = id_of(&graph, "N07");
    let n08_id = id_of(&graph, "N08");

    vault.reset_counters();
    set_age(&graph, n07_id, 707);
    crate::checkpoint(&target, &graph, None).unwrap();
    assert_eq!(vault.node_reads().len(), 30);

    vault.reset_counters();
    set_age(&graph, n08_id, 808);
    crate::checkpoint(&target, &graph, None).unwrap();
    assert_eq!(vault.node_reads(), vec!["Person/N08.md"]);
}

#[test]
fn delete_and_recreate_with_identical_bytes_skips_write() {
    let vault = IncrementalVault::seeded();
    let n04_id = id_of(&vault.graph, "N04");
    vault.reset_counters();

    vault.graph.begin_write().unwrap();
    vault.graph.delete_node(n04_id, true).unwrap();
    vault
        .graph
        .create_node(
            vec!["Person".to_string()],
            [
                ("name".to_string(), Value::String("N04".into())),
                ("age".to_string(), Value::Int(4)),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    vault.graph.commit_write();
    crate::checkpoint(&vault.target, &vault.graph, None).unwrap();

    assert_eq!(vault.node_reads(), vec!["Person/N04.md"]);
    let published = vault.tap.take_published();
    assert_eq!(published.get("Person/N04.md"), None);
    assert!(text(&*vault.tap, "log.md").contains("No changes in this checkpoint."));
}
