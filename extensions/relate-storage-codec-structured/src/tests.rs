use indexmap::IndexMap;
use std::collections::BTreeSet;

use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecErrorKind, CodecGraph, CodecOntology, CodecState, DecodeInput,
    EncodeGraph, EncodeInput, EncodeNode, EncodeRel, FolderCodec, FolderCodecError, FolderFile,
    FolderPatch, GraphDelta,
};
use relate_model::CypherValue;
use serde_json::{json, Value};

use crate::StructuredCodec;

mod check;
mod csv;
mod declared;
mod docs;
mod fixtures;
mod joins;
mod lines;
mod perf;
mod write_docs;
mod write_text;

/// An ontology edit a refusal case makes.
type Edit = Box<dyn Fn(&mut Value)>;

const SCHEMA: &str = "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json";

/// A canonical ontology with one mapping list, `default`.
pub(crate) fn ontology(
    nodes: Value,
    relationships: Value,
    tables: Value,
    mappings: Value,
) -> CodecOntology {
    CodecOntology(json!({
        "schema": SCHEMA,
        "version": "1",
        "id": "test",
        "nodes": nodes,
        "relationships": relationships,
        "extensions": {
            "data_source_tables": tables,
            "data_source_mappings": {"default": mappings}
        }
    }))
}

pub(crate) fn file(path: &str, text: &str) -> FolderFile {
    FolderFile {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

/// An in-process answer as the codec's own refusal: no transport carries it.
fn codec<T>(result: Result<T, FolderCodecError>) -> Result<T, CodecError> {
    result.map_err(|error| match error {
        FolderCodecError::Codec(error) => error,
        FolderCodecError::Transport(message) => {
            panic!("an in-process codec has no transport: {message}")
        }
    })
}

fn decode_files_with(
    instance: &StructuredCodec,
    files: &[FolderFile],
    ontology: Option<&CodecOntology>,
) -> Result<CodecGraph, CodecError> {
    let input = DecodeInput {
        files,
        ontology,
        state: &CodecState::default(),
        value_encoding: 0,
    };
    codec(instance.decode(input)).map(|decoded| decoded.graph)
}

fn decode_files(
    files: &[FolderFile],
    ontology: Option<&CodecOntology>,
) -> Result<CodecGraph, CodecError> {
    decode_files_with(&StructuredCodec::new(), files, ontology)
}

fn encode_files_with(
    instance: &StructuredCodec,
    files: &[FolderFile],
    graph: &EncodeGraph,
    ontology: Option<&CodecOntology>,
) -> Result<FolderPatch, CodecError> {
    let input = EncodeInput {
        files,
        graph,
        ontology,
        state: &CodecState::default(),
        vector_properties: &BTreeSet::new(),
    };
    codec(instance.encode(input)).map(|encoded| encoded.patch)
}

fn encode_files(
    files: &[FolderFile],
    graph: &EncodeGraph,
    ontology: Option<&CodecOntology>,
) -> Result<FolderPatch, CodecError> {
    encode_files_with(&StructuredCodec::new(), files, graph, ontology)
}

fn check_delta(
    paths: &[String],
    files: &[FolderFile],
    delta: &GraphDelta,
    ontology: Option<&CodecOntology>,
) -> Result<CheckAnswer, CodecError> {
    codec(StructuredCodec::new().check(paths, files, delta, ontology))
}

fn decode(files: &[FolderFile], ontology: &CodecOntology) -> CodecGraph {
    decode_files(files, Some(ontology)).unwrap_or_else(|e| panic!("the files decode: {e}"))
}

fn refused(result: Result<impl std::fmt::Debug, CodecError>, needle: &str) -> CodecError {
    let error = result.expect_err("refused");
    assert_eq!(error.kind, CodecErrorKind::Malformed, "{error}");
    assert!(error.message.contains(needle), "{error}");
    error
}

fn unsupported(result: Result<impl std::fmt::Debug, CodecError>, needle: &str) -> CodecError {
    let error = result.expect_err("refused");
    assert_eq!(error.kind, CodecErrorKind::Unsupported, "{error}");
    assert!(error.message.contains(needle), "{error}");
    error
}

fn change(
    files: &[FolderFile],
    ontology: &CodecOntology,
    edit: impl FnOnce(&mut EncodeGraph),
) -> Result<(FolderPatch, Vec<FolderFile>), CodecError> {
    let mut graph = cut(&decode(files, ontology));
    edit(&mut graph);
    let patch = encode_files(files, &graph, Some(ontology))?;
    let mut next = files.to_vec();
    for write in &patch.writes {
        match next.iter_mut().find(|f| f.path == write.path) {
            Some(held) => *held = write.clone(),
            None => next.push(write.clone()),
        }
    }
    Ok((patch, next))
}

fn changed(
    files: &[FolderFile],
    ontology: &CodecOntology,
    edit: impl FnOnce(&mut EncodeGraph),
) -> (FolderPatch, Vec<FolderFile>) {
    change(files, ontology, edit).unwrap_or_else(|e| panic!("the change encodes: {e}"))
}

fn text<'f>(files: &'f [FolderFile], path: &str) -> &'f str {
    let file = files.iter().find(|f| f.path == path).unwrap();
    std::str::from_utf8(&file.bytes).unwrap()
}

fn unchanged(files: &[FolderFile], ontology: &CodecOntology) {
    let graph = cut(&decode(files, ontology));
    let patch = encode_files(files, &graph, Some(ontology)).unwrap();
    assert_eq!(patch, FolderPatch::default());
}

fn id(graph: &EncodeGraph, key: &str) -> i64 {
    graph
        .nodes
        .iter()
        .find(|n| n.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no node '{key}'"))
        .id
}

fn node_mut<'g>(graph: &'g mut EncodeGraph, key: &str) -> &'g mut EncodeNode {
    graph
        .nodes
        .iter_mut()
        .find(|n| n.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no node '{key}'"))
}

fn remove_node(graph: &mut EncodeGraph, key: &str) {
    let gone = id(graph, key);
    graph.nodes.retain(|n| n.id != gone);
    graph.rels.retain(|r| r.start != gone && r.end != gone);
}

fn add_node(graph: &mut EncodeGraph, label: &str, pairs: &[(&str, CypherValue)]) -> i64 {
    let id = 1000 + graph.nodes.len() as i64;
    graph.nodes.push(EncodeNode {
        id,
        key: None,
        labels: vec![label.into()],
        props: props(pairs),
    });
    id
}

fn add_rel(
    graph: &mut EncodeGraph,
    rel_type: &str,
    start: i64,
    end: i64,
    pairs: &[(&str, CypherValue)],
) {
    graph.rels.push(EncodeRel {
        id: 1000 + graph.rels.len() as i64,
        rel_type: rel_type.into(),
        start,
        end,
        props: props(pairs),
    });
}

fn new_key(patch: &FolderPatch, id: i64) -> &str {
    &patch
        .keys
        .iter()
        .find(|k| k.id == id)
        .unwrap_or_else(|| panic!("no key for node {id} in {:?}", patch.keys))
        .key
}

fn str(s: &str) -> CypherValue {
    CypherValue::Str(s.into())
}

fn props(pairs: &[(&str, CypherValue)]) -> IndexMap<String, CypherValue> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn node<'g>(graph: &'g CodecGraph, key: &str) -> &'g IndexMap<String, CypherValue> {
    &graph
        .nodes
        .iter()
        .find(|n| n.key == key)
        .unwrap_or_else(|| {
            let keys: Vec<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
            panic!("no node '{key}' among {keys:?}")
        })
        .props
}

fn rels(graph: &CodecGraph) -> Vec<(String, String, String)> {
    let mut rels: Vec<_> = graph
        .rels
        .iter()
        .map(|r| (r.rel_type.clone(), r.start.clone(), r.end.clone()))
        .collect();
    rels.sort();
    rels
}

fn rel(rel_type: &str, start: &str, end: &str) -> (String, String, String) {
    (rel_type.into(), start.into(), end.into())
}

fn cut(graph: &CodecGraph) -> EncodeGraph {
    let id = |key: &str| graph.nodes.iter().position(|n| n.key == key).unwrap() as i64;
    EncodeGraph {
        nodes: graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| EncodeNode {
                id: i as i64,
                key: Some(n.key.clone()),
                labels: n.labels.clone(),
                props: n.props.clone(),
            })
            .collect(),
        rels: graph
            .rels
            .iter()
            .enumerate()
            .map(|(i, r)| EncodeRel {
                id: i as i64,
                rel_type: r.rel_type.clone(),
                start: id(&r.start),
                end: id(&r.end),
                props: r.props.clone(),
            })
            .collect(),
    }
}

fn person() -> CodecOntology {
    ontology(
        json!({"person": {
            "labels": {"identifier": "Person"},
            "properties": {"id": {"type": "STRING"}, "full": {"type": "STRING"}}
        }}),
        json!({}),
        json!({"people.csv": {"source": "local", "columns": [{"name": "id"}, {"name": "name"}]}}),
        json!([{"type": "NODE", "node": "person", "table": "people.csv",
                "properties": {"id": {"column": "id"}, "full": {"column": "name"}}, "identifying_properties": ["id"]}]),
    )
}

#[test]
fn a_property_reads_the_column_it_maps() {
    let graph = decode(&[file("people.csv", "id,name\na,Ada\n")], &person());
    assert_eq!(graph.nodes[0].labels, ["Person"]);
    assert_eq!(
        node(&graph, "people.csv#a"),
        &props(&[("id", str("a")), ("full", str("Ada"))])
    );
}

#[test]
fn the_compile_refuses_what_it_cannot_map() {
    let files = [file("people.csv", "id,name\na,Ada\n")];
    let mut cases: Vec<(Edit, &str)> = vec![
        (Box::new(|o| o["extensions"]["data_source_mappings"]["default"][0]["identifying_properties"] = json!([])), "Node 'person' has no mapping key defined"),
        (
            Box::new(|o| o["extensions"]["data_source_mappings"]["default"][0]["identifying_properties"] = json!(["nope"])),
            "identifying property 'nope' is not mapped",
        ),
        (
            Box::new(|o| o["nodes"]["person"]["properties"]["id"]["type"] = json!("FLOAT")),
            "identifying property 'id' must be declared STRING or INTEGER, not FLOAT",
        ),
        (
            Box::new(|o| o["nodes"]["person"]["properties"]["id"] = json!({})),
            "identifying property 'id' must be declared STRING or INTEGER, not ANY",
        ),
        (
            Box::new(|o| o["extensions"]["data_source_mappings"]["default"][0]["table"] = json!("x.csv")),
            "Missing table with id 'x.csv' for node mapping",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][0]["properties"]["full"]["column"] =
                    json!("nope")
            }),
            "table 'people.csv' has no column 'nope'",
        ),
        (
            Box::new(|o| o["extensions"]["data_source_mappings"]["default"][0]["node"] = json!("ghost")),
            "Missing node with id 'ghost' for node mapping",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"][0]["properties"]["age"] =
                    json!({"column": "id"})
            }),
            "Mapping property 'age' is not a property of node 'person'",
        ),
        (
            Box::new(|o| {
                o["extensions"]["data_source_mappings"]["default"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type": "QUERY", "table": "people.csv", "query": "RETURN 1"}))
            }),
            "QUERY mappings are not supported",
        ),
        (
            Box::new(|o| o["extensions"]["data_source_mappings"] = json!({})),
            "declares no extensions.data_source_mappings",
        ),
        (
            Box::new(|o| o["extensions"]["data_source_tables"]["people.csv"]["custom"] = json!({"relate": {"rows": "$"}})),
            "custom.relate.rows is for json and yaml tables only",
        ),
        (
            Box::new(|o| o["extensions"]["data_source_tables"]["people.csv"]["custom"] = json!({"relate": {"filez": "*"}})),
            "unknown field `filez`",
        ),
        (
            Box::new(|o| {
                o["nodes"]["person"]["extensions"] =
                    json!({"custom": {"structured": {"files": "*.yaml"}}})
            }),
            "extensions.custom.structured is no longer read; map files through extensions.data_source_tables",
        ),
    ];
    for (edit, needle) in cases.drain(..) {
        let mut mapped = person();
        edit(&mut mapped.0);
        refused(decode_files(&files, Some(&mapped)), needle);
    }
    refused(decode_files(&files, None), "the store has none");
}

#[test]
fn identifying_columns_read_as_the_properties_they_map() {
    let files = [file("people.csv", "id,name\na,Ada\n")];
    let mut mapped = person();
    let entry = &mut mapped.0["extensions"]["data_source_mappings"]["default"][0];
    entry["identifying_columns"] = json!(["id"]);
    entry
        .as_object_mut()
        .unwrap()
        .remove("identifying_properties");
    assert_eq!(decode(&files, &mapped), decode(&files, &person()));
    let entry = &mut mapped.0["extensions"]["data_source_mappings"]["default"][0];
    entry["identifying_columns"] = json!(["name"]);
    entry["properties"].as_object_mut().unwrap().remove("full");
    refused(
        decode_files(&files, Some(&mapped)),
        "Column 'name' of mapping 0 of 'default' isn't mapped to a property",
    );
}

#[test]
fn several_mapping_lists_need_a_name() {
    let files = [file("people.csv", "id,name\na,Ada\n")];
    let mut mapped = person();
    let list = mapped.0["extensions"]["data_source_mappings"]["default"].clone();
    mapped.0["extensions"]["data_source_mappings"]["incremental"] = json!([]);
    refused(
        decode_files(&files, Some(&mapped)),
        "several extensions.data_source_mappings lists (default, incremental)",
    );
    mapped.0["extensions"]["custom"] = json!({"relate": {"mappings": "incremental"}});
    assert!(decode(&files, &mapped).nodes.is_empty());
    mapped.0["extensions"]["data_source_mappings"]["incremental"] = list;
    mapped.0["extensions"]["data_source_mappings"]["default"] =
        json!([{"type": "QUERY", "table": "people.csv", "query": "RETURN 1"}]);
    assert_eq!(decode(&files, &mapped).nodes.len(), 1);
    mapped.0["extensions"]["custom"] = json!({"relate": {"mappings": "nope"}});
    refused(
        decode_files(&files, Some(&mapped)),
        "names 'nope', which is no",
    );
}

#[test]
fn select_answers_the_paths_a_table_glob_matches() {
    let mapped = ontology(
        json!({"var": {"labels": {"identifier": "Var"}, "properties": {"key": {"type": "STRING"}}}}),
        json!({}),
        json!({
            "env": {"source": "local", "columns": [{"name": "key"}, {"name": "value"}],
                    "custom": {"relate": {"files": "**/.env", "format": "lines", "template": "{key}={value}"}}},
            "people.csv": {"source": "local", "columns": [{"name": "id"}]}
        }),
        json!([{"type": "NODE", "node": "var", "table": "env", "properties": {"key": {"column": "key"}}, "identifying_properties": ["key"]}]),
    );
    let offered: Vec<String> = [".env", "app/.env", "people.csv", "README.md", "CODEOWNERS"]
        .map(String::from)
        .to_vec();
    let selected = codec(StructuredCodec::new().select(&offered, Some(&mapped))).unwrap();
    assert_eq!(selected, [".env", "app/.env"]);
    refused(
        codec(StructuredCodec::new().select(&offered, None)),
        "the store has none",
    );
}

#[test]
fn an_unchanged_graph_encodes_to_no_patch() {
    let files = [
        file("people.csv", "id,name\na,Ada\n"),
        file("notes.md", "{"),
    ];
    let graph = decode(&files, &person());
    let unchanged = encode_files(&files, &cut(&graph), Some(&person())).unwrap();
    assert_eq!(unchanged, FolderPatch::default());
}

#[test]
fn the_codec_asks_for_the_ontology() {
    let info = crate::info();
    assert!(info.wants_ontology);
    assert!(info.walks_hidden_files, ".env is one of its line formats");
    assert!(info.checks_loaded_graph);
    assert!(info.session_cache);
    assert!(info.view_file_names.is_empty());
    assert_eq!(info.file_extensions, ["csv", "yaml", "yml", "json"]);
    let manifest: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/package/extension.json"
    )))
    .unwrap();
    assert_eq!(manifest["name"], info.name.as_str());
    assert_eq!(manifest["version"], info.version.as_str());
    assert_eq!(manifest["format"], "structured");
}

#[test]
fn the_handshake_refuses_settings() {
    use relate_model::folder_codec::{CodecSettings, FolderCodecError};

    assert!(StructuredCodec::open(&CodecSettings::default()).is_ok());
    let mut settings = CodecSettings::default();
    settings.0.insert("tables".into(), json!({}));
    match StructuredCodec::open(&settings) {
        Err(FolderCodecError::Codec(error)) => {
            assert_eq!(error.kind, CodecErrorKind::Malformed, "{error}");
            assert!(error.message.contains("'tables'"), "{error}");
        }
        other => panic!("settings refuse the handshake: {other:?}"),
    }
}
