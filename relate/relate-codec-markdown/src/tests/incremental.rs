use std::collections::{BTreeMap, BTreeSet};

use relate_model::folder_codec::{
    CodecState, EncodeGraph, EncodeInput, EncodeNode, EncodeRel, Encoded, ExistingFile,
    FolderCodec, FolderFile, FolderPatch, IncrementalEncodeInput, IncrementalEncoded,
    IncrementalPrepare, IncrementalPrepareInput,
};
use relate_model::CypherValue as CV;

use super::super::record::{EmbeddingKey, MarkdownRecord};
use super::super::{vault, MarkdownBodyProperties, MarkdownCodec};

fn node(id: i64, key: Option<&str>, labels: &[&str], props: &[(&str, CV)]) -> EncodeNode {
    EncodeNode {
        id,
        key: key.map(str::to_string),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        props: props
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    }
}

fn rel(id: i64, start: i64, end: i64, rel_type: &str, props: &[(&str, CV)]) -> EncodeRel {
    EncodeRel {
        id,
        start,
        end,
        rel_type: rel_type.to_string(),
        props: props
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    }
}

fn apply_patch_to_map(files: &mut BTreeMap<String, Vec<u8>>, patch: &FolderPatch) {
    for path in &patch.deletes {
        files.remove(path);
    }
    for file in &patch.writes {
        if !vault::path_is_view(&file.path) {
            files.insert(file.path.clone(), file.bytes.clone());
        }
    }
}

fn build_existing<'a>(
    existing_map: &'a BTreeMap<String, Vec<u8>>,
    loaded_paths: &[&str],
) -> BTreeMap<String, ExistingFile<'a>> {
    let mut existing: BTreeMap<String, ExistingFile<'a>> = existing_map
        .keys()
        .map(|path| (path.clone(), ExistingFile::PathOnly))
        .collect();
    for &path in loaded_paths {
        let bytes = existing_map
            .get(path)
            .unwrap_or_else(|| panic!("fixture missing dirty existing path '{path}'"));
        existing.insert(path.to_string(), ExistingFile::Loaded(bytes.as_slice()));
    }
    existing
}

struct IncrementalFixture {
    codec: MarkdownCodec,
    disk: BTreeMap<String, Vec<u8>>,
    state: CodecState,
    vp: BTreeSet<(String, String)>,
}

impl IncrementalFixture {
    fn seeded() -> Self {
        let codec = MarkdownCodec::new(None);
        let vp = BTreeSet::from([("Person".to_string(), "emb".to_string())]);
        let boot_graph = EncodeGraph {
            nodes: vec![
                node(
                    1,
                    None,
                    &["Person"],
                    &[
                        ("name", CV::Str("Ada".into())),
                        ("age", CV::Int(36)),
                        ("emb", CV::List(vec![CV::Float(1.0), CV::Float(2.0)])),
                    ],
                ),
                node(
                    2,
                    None,
                    &["Person"],
                    &[
                        ("name", CV::Str("Grace".into())),
                        ("age", CV::Int(85)),
                        ("emb", CV::List(vec![CV::Float(3.0), CV::Float(4.0)])),
                    ],
                ),
                node(
                    3,
                    None,
                    &["Person"],
                    &[("name", CV::Str("Lin".into())), ("age", CV::Int(50))],
                ),
            ],
            rels: Self::base_rels(),
        };
        let boot = codec
            .encode(EncodeInput {
                files: &[],
                graph: &boot_graph,
                ontology: None,
                state: &CodecState::default(),
                vector_properties: &vp,
            })
            .unwrap();
        let mut disk = BTreeMap::new();
        apply_patch_to_map(&mut disk, &boot.patch);
        Self {
            codec,
            disk,
            state: boot.state,
            vp,
        }
    }

    fn base_rels() -> Vec<EncodeRel> {
        vec![
            rel(10, 2, 1, "KNOWS", &[("since", CV::Int(1940))]),
            rel(11, 3, 1, "KNOWS", &[]),
        ]
    }

    fn ada(key: Option<&str>, name: &str, age: i64, emb: [f64; 2]) -> EncodeNode {
        node(
            1,
            key,
            &["Person"],
            &[
                ("name", CV::Str(name.into())),
                ("age", CV::Int(age)),
                ("emb", CV::List(vec![CV::Float(emb[0]), CV::Float(emb[1])])),
            ],
        )
    }

    fn grace() -> EncodeNode {
        node(
            2,
            Some("Person/Grace"),
            &["Person"],
            &[
                ("name", CV::Str("Grace".into())),
                ("age", CV::Int(85)),
                ("emb", CV::List(vec![CV::Float(3.0), CV::Float(4.0)])),
            ],
        )
    }

    fn lin() -> EncodeNode {
        node(
            3,
            Some("Person/Lin"),
            &["Person"],
            &[("name", CV::Str("Lin".into())), ("age", CV::Int(50))],
        )
    }

    fn keyed_graph(&self) -> EncodeGraph {
        EncodeGraph {
            nodes: vec![
                Self::ada(Some("Person/Ada"), "Ada", 36, [1.0, 2.0]),
                Self::grace(),
                Self::lin(),
            ],
            rels: Self::base_rels(),
        }
    }

    fn assert_matches_full(
        &mut self,
        dirty_existing_paths: &[&str],
        dirty_nodes: &[i64],
        graph: &EncodeGraph,
    ) -> Encoded {
        let all_files: Vec<FolderFile> = self
            .disk
            .iter()
            .map(|(path, bytes)| FolderFile {
                path: path.clone(),
                bytes: bytes.clone(),
            })
            .collect();
        let full = self
            .codec
            .encode(EncodeInput {
                files: &all_files,
                graph,
                ontology: None,
                state: &self.state,
                vector_properties: &self.vp,
            })
            .unwrap();

        let existing = build_existing(&self.disk, dirty_existing_paths);
        let dirty_set: BTreeSet<i64> = dirty_nodes.iter().copied().collect();
        let IncrementalEncoded::Encoded(inc) = self
            .codec
            .encode_incremental(IncrementalEncodeInput {
                existing: &existing,
                dirty_nodes: &dirty_set,
                graph,
                ontology: None,
                state: &self.state,
                vector_properties: &self.vp,
            })
            .unwrap()
        else {
            panic!("incremental path should handle this mutation");
        };

        assert_eq!(inc.patch, full.patch);
        assert_eq!(inc.state, full.state);
        apply_patch_to_map(&mut self.disk, &inc.patch);
        self.state = inc.state.clone();
        inc
    }

    fn assert_declines(
        &self,
        codec: &MarkdownCodec,
        dirty_existing_paths: &[&str],
        dirty_nodes: &[i64],
        graph: &EncodeGraph,
        vector_properties: &BTreeSet<(String, String)>,
    ) {
        let existing = build_existing(&self.disk, dirty_existing_paths);
        let dirty_set: BTreeSet<i64> = dirty_nodes.iter().copied().collect();
        assert_eq!(
            codec
                .encode_incremental(IncrementalEncodeInput {
                    existing: &existing,
                    dirty_nodes: &dirty_set,
                    graph,
                    ontology: None,
                    state: &self.state,
                    vector_properties,
                })
                .unwrap(),
            IncrementalEncoded::Declined
        );
    }
}

#[test]
fn property_and_embedding_update_matches_full() {
    let mut fx = IncrementalFixture::seeded();
    let mutated = EncodeGraph {
        nodes: vec![
            IncrementalFixture::ada(Some("Person/Ada"), "Ada", 37, [9.0, 8.0]),
            IncrementalFixture::grace(),
            IncrementalFixture::lin(),
        ],
        rels: IncrementalFixture::base_rels(),
    };
    fx.assert_matches_full(&["Person/Ada.md"], &[1], &mutated);
}

#[test]
fn noop_dirty_node_emits_only_views() {
    let mut fx = IncrementalFixture::seeded();
    let unchanged = fx.keyed_graph();
    let enc = fx.assert_matches_full(&["Person/Ada.md"], &[1], &unchanged);
    assert!(enc
        .patch
        .writes
        .iter()
        .all(|f| vault::path_is_view(&f.path)));
}

#[test]
fn node_rekey_updates_incoming_links_and_embeddings() {
    let mut fx = IncrementalFixture::seeded();
    let rekeyed = EncodeGraph {
        nodes: vec![
            IncrementalFixture::ada(Some("Person/Ada"), "AdaLovelace", 36, [1.0, 2.0]),
            IncrementalFixture::grace(),
            IncrementalFixture::lin(),
        ],
        rels: IncrementalFixture::base_rels(),
    };
    fx.assert_matches_full(
        &["Person/Ada.md", "Person/Grace.md", "Person/Lin.md"],
        &[1],
        &rekeyed,
    );
    assert!(fx.disk.contains_key("Person/AdaLovelace.md"));
    assert!(!fx.disk.contains_key("Person/Ada.md"));
    let rec = MarkdownRecord::of(&fx.state).unwrap();
    assert!(!rec
        .embeddings
        .contains_key(&EmbeddingKey::new("Person/Ada", "emb")));
    assert!(rec
        .embeddings
        .contains_key(&EmbeddingKey::new("Person/AdaLovelace", "emb")));
    assert!(rec
        .embeddings
        .contains_key(&EmbeddingKey::new("Person/Grace", "emb")));
}

#[test]
fn relationship_deletion_matches_full() {
    let mut fx = IncrementalFixture::seeded();
    let rel_deleted = EncodeGraph {
        nodes: fx.keyed_graph().nodes,
        rels: vec![rel(11, 3, 1, "KNOWS", &[])],
    };
    fx.assert_matches_full(&["Person/Grace.md", "Person/Ada.md"], &[2, 1], &rel_deleted);
}

#[test]
fn node_deletion_removes_file_and_embedding() {
    let mut fx = IncrementalFixture::seeded();
    let node_deleted = EncodeGraph {
        nodes: vec![
            IncrementalFixture::ada(Some("Person/Ada"), "Ada", 36, [1.0, 2.0]),
            IncrementalFixture::lin(),
        ],
        rels: vec![rel(11, 3, 1, "KNOWS", &[])],
    };
    fx.assert_matches_full(&[], &[2], &node_deleted);
    let rec = MarkdownRecord::of(&fx.state).unwrap();
    assert!(!rec
        .embeddings
        .contains_key(&EmbeddingKey::new("Person/Grace", "emb")));
    assert!(rec
        .embeddings
        .contains_key(&EmbeddingKey::new("Person/Ada", "emb")));
}

#[test]
fn body_property_config_change_declines() {
    let fx = IncrementalFixture::seeded();
    let changed_bodies_codec =
        MarkdownCodec::new(Some(MarkdownBodyProperties::parse("summary").unwrap()));
    fx.assert_declines(&changed_bodies_codec, &[], &[], &fx.keyed_graph(), &fx.vp);
}

#[test]
fn vector_property_removal_declines() {
    let fx = IncrementalFixture::seeded();
    fx.assert_declines(&fx.codec, &[], &[], &fx.keyed_graph(), &BTreeSet::new());
}

#[test]
fn new_label_declines() {
    let fx = IncrementalFixture::seeded();
    let mut graph = fx.keyed_graph();
    graph.nodes.push(node(
        4,
        None,
        &["Book"],
        &[("title", CV::Str("Dune".into()))],
    ));
    fx.assert_declines(&fx.codec, &[], &[4], &graph, &fx.vp);
}

#[test]
fn recreated_node_with_identical_bytes_skips_write_and_declines_when_unloaded() {
    let mut fx = IncrementalFixture::seeded();
    let recreated_same_bytes = EncodeGraph {
        nodes: vec![
            IncrementalFixture::ada(Some("Person/Ada"), "Ada", 36, [1.0, 2.0]),
            IncrementalFixture::grace(),
            node(
                99,
                None,
                &["Person"],
                &[("name", CV::Str("Lin".into())), ("age", CV::Int(50))],
            ),
        ],
        rels: vec![
            rel(10, 2, 1, "KNOWS", &[("since", CV::Int(1940))]),
            rel(11, 99, 1, "KNOWS", &[]),
        ],
    };

    fx.assert_declines(&fx.codec, &[], &[3, 99], &recreated_same_bytes, &fx.vp);

    let recreated = fx.assert_matches_full(&["Person/Lin.md"], &[3, 99], &recreated_same_bytes);
    assert!(recreated
        .patch
        .writes
        .iter()
        .all(|f| vault::path_is_view(&f.path)));
    let log_view = recreated
        .patch
        .writes
        .iter()
        .find(|f| f.path == "log.md")
        .unwrap();
    assert!(std::str::from_utf8(&log_view.bytes)
        .unwrap()
        .contains("No changes in this checkpoint."));
}

#[test]
fn prepare_incremental_resolves_unchanged_rekey_root_and_sanitized_paths() {
    let codec = MarkdownCodec::new(None);
    let mut record = MarkdownRecord::default();
    record
        .learned
        .keys
        .insert("Person".to_string(), "name".to_string());
    record
        .learned
        .keys
        .insert("Vault".to_string(), "name".to_string());
    record
        .learned
        .keys
        .insert("Movie".to_string(), "title".to_string());
    let state = record.into_state();

    let graph = EncodeGraph {
        nodes: vec![
            node(
                1,
                Some("Person/Ada"),
                &["Person"],
                &[("name", CV::Str("Ada".into())), ("age", CV::Int(40))],
            ),
            node(
                2,
                Some("Person/Grace"),
                &["Person"],
                &[("name", CV::Str("GraceHopper".into()))],
            ),
            node(
                3,
                Some("Vault/README"),
                &["Vault"],
                &[("name", CV::Str("README".into()))],
            ),
            node(
                4,
                Some("Movie/Zenon_ Girl"),
                &["Movie"],
                &[("title", CV::Str("Zenon: Girl".into()))],
            ),
            node(
                5,
                Some("Person/Watcher"),
                &["Person"],
                &[("name", CV::Str("Watcher".into()))],
            ),
        ],
        rels: vec![
            rel(10, 5, 2, "KNOWS", &[]),
            rel(11, 5, 1, "KNOWS", &[]),
            rel(12, 5, 3, "KNOWS", &[]),
            rel(13, 5, 4, "KNOWS", &[]),
        ],
    };
    let existing_paths = BTreeSet::from([
        "Person/Ada.md".to_string(),
        "Person/Grace.md".to_string(),
        "Person/Watcher.md".to_string(),
        "README.md".to_string(),
        "Movie/Zenon_ Girl.md".to_string(),
    ]);
    let recorded_keys = BTreeMap::from([
        (1, "Person/Ada".to_string()),
        (2, "Person/Grace".to_string()),
        (3, "Vault/README".to_string()),
        (4, "Movie/Zenon_ Girl".to_string()),
        (5, "Person/Watcher".to_string()),
    ]);

    let unchanged_only = codec
        .prepare_incremental_encode(IncrementalPrepareInput {
            existing_paths: &existing_paths,
            dirty_nodes: &BTreeSet::from([1, 3, 4]),
            recorded_keys: &recorded_keys,
            graph: &graph,
            state: &state,
        })
        .unwrap();
    assert_eq!(
        unchanged_only,
        IncrementalPrepare::Ready {
            extra_dirty_nodes: BTreeSet::new(),
            paths_to_load: BTreeSet::from([
                "Person/Ada.md".to_string(),
                "README.md".to_string(),
                "Movie/Zenon_ Girl.md".to_string(),
            ]),
        }
    );

    let with_rekey = codec
        .prepare_incremental_encode(IncrementalPrepareInput {
            existing_paths: &existing_paths,
            dirty_nodes: &BTreeSet::from([2]),
            recorded_keys: &recorded_keys,
            graph: &graph,
            state: &state,
        })
        .unwrap();
    assert_eq!(
        with_rekey,
        IncrementalPrepare::Ready {
            extra_dirty_nodes: BTreeSet::from([5]),
            paths_to_load: BTreeSet::from([
                "Person/Grace.md".to_string(),
                "Person/Watcher.md".to_string(),
            ]),
        }
    );
}

#[test]
fn prepare_incremental_declines_unknown_label_casing_and_malformed_recorded_keys() {
    let codec = MarkdownCodec::new(None);
    let mut record = MarkdownRecord::default();
    record
        .learned
        .keys
        .insert("Vault".to_string(), "name".to_string());
    record
        .learned
        .keys
        .insert("Person".to_string(), "name".to_string());
    let state = record.into_state();

    let existing_paths = BTreeSet::from(["README.md".to_string(), "Person/Ada.md".to_string()]);

    let unknown_case_graph = EncodeGraph {
        nodes: vec![node(
            1,
            Some("Vault/README"),
            &["vault"],
            &[("name", CV::Str("README".into()))],
        )],
        rels: Vec::new(),
    };
    assert_eq!(
        codec
            .prepare_incremental_encode(IncrementalPrepareInput {
                existing_paths: &existing_paths,
                dirty_nodes: &BTreeSet::from([1]),
                recorded_keys: &BTreeMap::from([(1, "Vault/README".to_string())]),
                graph: &unknown_case_graph,
                state: &state,
            })
            .unwrap(),
        IncrementalPrepare::Declined
    );

    let valid_graph = EncodeGraph {
        nodes: vec![node(
            1,
            Some("Person/Ada"),
            &["Person"],
            &[("name", CV::Str("Ada".into()))],
        )],
        rels: Vec::new(),
    };
    for bad_key in ["no-slash", "/Ada", "Person/"] {
        assert_eq!(
            codec
                .prepare_incremental_encode(IncrementalPrepareInput {
                    existing_paths: &existing_paths,
                    dirty_nodes: &BTreeSet::from([1]),
                    recorded_keys: &BTreeMap::from([(1, bad_key.to_string())]),
                    graph: &valid_graph,
                    state: &state,
                })
                .unwrap(),
            IncrementalPrepare::Declined,
            "malformed key '{bad_key}' must decline"
        );
    }
}

#[test]
fn embedding_key_roundtrips_json_and_rejects_malformed() {
    let key = EmbeddingKey::new("Person/Ada", "vec#1");
    assert_eq!(key.to_string(), "Person/Ada#vec#1");
    assert_eq!(EmbeddingKey::parse("Person/Ada#vec#1").unwrap(), key);

    let mut record = MarkdownRecord::default();
    record
        .embeddings
        .insert(key.clone(), serde_json::json!([1.0, 2.0]));
    let state = record.clone().into_state();
    let raw_embeddings = state.0.get("embeddings").unwrap().as_object().unwrap();
    assert!(raw_embeddings.contains_key("Person/Ada#vec#1"));
    assert_eq!(MarkdownRecord::of(&state).unwrap(), record);

    for bad in ["no-hash", "#emb", "Person/Ada#"] {
        assert!(EmbeddingKey::parse(bad).is_err(), "must reject '{bad}'");
        let mut corrupt = serde_json::Map::new();
        let mut map = serde_json::Map::new();
        map.insert(bad.to_string(), serde_json::json!([1.0]));
        corrupt.insert("embeddings".to_string(), serde_json::Value::Object(map));
        assert!(
            MarkdownRecord::of(&CodecState(corrupt)).is_err(),
            "sidecar parse must reject '{bad}'"
        );
    }
}
