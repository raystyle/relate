//! The built-in markdown codec through `relate-codec/1` (ADR-0877): served
//! by the wire kit's in-process loopback, a docs-like vault — decision
//! records with frontmatter, link lists and bodies — selects, decodes and
//! re-encodes byte-identically to the codec in process, and the round
//! trip writes no node file back.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use relate_codec_markdown::MarkdownCodec;
use relate_model::folder_codec::{
    CodecInfo, CodecSettings, CodecState, DecodeInput, Decoded, EncodeGraph, EncodeInput,
    EncodeNode, EncodeRel, Encoded, FolderCodec, FolderFile,
};
use relate_model::{CypherValue, IndexMap};
use relate_wire::codec::Loopback;

const VALUE_ENCODING: u64 = relate_model::folder_codec::value_marker::CURRENT_VERSION;

fn text(value: &str) -> CypherValue {
    CypherValue::Str(value.to_string())
}

fn node(id: i64, label: &str, props: &[(&str, CypherValue)]) -> EncodeNode {
    EncodeNode {
        id,
        key: None,
        labels: vec![label.to_string()],
        props: props
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect(),
    }
}

fn rel(id: i64, rel_type: &str, start: i64, end: i64) -> EncodeRel {
    EncodeRel {
        id,
        rel_type: rel_type.to_string(),
        start,
        end,
        props: IndexMap::new(),
    }
}

/// Three decision records in one area, one superseding another, with
/// tags, a status and a body each.
fn decisions() -> EncodeGraph {
    let record = |id, name: &str, status: &str, body: &str| {
        node(
            id,
            "Adr",
            &[
                ("name", text(name)),
                ("status", text(status)),
                (
                    "tags",
                    CypherValue::List(vec![text("storage"), text("codec")]),
                ),
                ("body", text(body)),
            ],
        )
    };
    EncodeGraph {
        nodes: vec![
            record(
                0,
                "0001-folder-stores",
                "superseded",
                "A folder of files is a store.\n",
            ),
            record(
                1,
                "0002-codec-seam",
                "accepted",
                "Codecs speak keys; the host owns ids.\n\nSee the wire.\n",
            ),
            record(
                2,
                "0003-store-codec",
                "proposed",
                "The store names its codec.\n",
            ),
            node(3, "Area", &[("name", text("storage"))]),
        ],
        rels: vec![
            rel(10, "SUPERSEDES", 1, 0),
            rel(11, "IN_AREA", 0, 3),
            rel(12, "IN_AREA", 1, 3),
            rel(13, "IN_AREA", 2, 3),
            rel(14, "RELATES_TO", 2, 1),
        ],
    }
}

/// The graph a host hands back for an unedited load: every decoded node
/// under its key, in decode order.
fn reloaded(decoded: &Decoded) -> EncodeGraph {
    let ids: BTreeMap<&str, i64> = (0..)
        .zip(&decoded.graph.nodes)
        .map(|(id, node)| (node.key.as_str(), id))
        .collect();
    EncodeGraph {
        nodes: decoded
            .graph
            .nodes
            .iter()
            .map(|node| EncodeNode {
                id: ids[node.key.as_str()],
                key: Some(node.key.clone()),
                labels: node.labels.clone(),
                props: node.props.clone(),
            })
            .collect(),
        rels: (100..)
            .zip(&decoded.graph.rels)
            .map(|(id, rel)| EncodeRel {
                id,
                rel_type: rel.rel_type.clone(),
                start: ids[rel.start.as_str()],
                end: ids[rel.end.as_str()],
                props: rel.props.clone(),
            })
            .collect(),
    }
}

fn encode(
    codec: &dyn FolderCodec,
    files: &[FolderFile],
    graph: &EncodeGraph,
    state: &CodecState,
) -> Encoded {
    codec
        .encode(EncodeInput {
            files,
            graph,
            ontology: None,
            state,
            vector_properties: &BTreeSet::new(),
        })
        .unwrap()
}

/// The written node files a patch carries — never a view, whose content
/// dates the checkpoint.
fn node_files(info: &CodecInfo, encoded: &Encoded) -> Vec<FolderFile> {
    encoded
        .patch
        .writes
        .iter()
        .filter(|file| !info.is_view(&file.path))
        .cloned()
        .collect()
}

#[test]
fn markdown_round_trips_a_docs_like_vault_byte_identically_through_the_loopback() {
    let direct = MarkdownCodec::new(None);
    let looped =
        Loopback::new(&CodecSettings::default(), |_| Ok(MarkdownCodec::new(None))).unwrap();
    assert_eq!(looped.info(), direct.info());

    let graph = decisions();
    let none = CodecState::default();
    let written = encode(&looped, &[], &graph, &none);
    let in_process = encode(&direct, &[], &graph, &none);
    let files = node_files(looped.info(), &written);
    assert_eq!(files, node_files(direct.info(), &in_process));
    assert_eq!(written.patch.keys, in_process.patch.keys);
    assert_eq!(written.state, in_process.state);
    assert_eq!(files.len(), 4, "{files:#?}");

    let mut offered: Vec<String> = written
        .patch
        .writes
        .iter()
        .map(|file| file.path.clone())
        .collect();
    offered.push("notes.txt".to_string());
    let selected = looped.select(&offered, None).unwrap();
    assert_eq!(selected, direct.select(&offered, None).unwrap());
    let expected: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
    assert_eq!(
        selected.iter().collect::<BTreeSet<_>>(),
        expected.iter().collect::<BTreeSet<_>>()
    );

    let decode = DecodeInput {
        files: &files,
        ontology: None,
        state: &written.state,
        value_encoding: VALUE_ENCODING,
    };
    let decoded = looped.decode(decode).unwrap();
    assert_eq!(decoded, direct.decode(decode).unwrap());
    assert_eq!(decoded.graph.nodes.len(), 4);
    assert_eq!(decoded.graph.rels.len(), 5);

    let again = encode(&looped, &files, &reloaded(&decoded), &decoded.state);
    assert_eq!(
        node_files(looped.info(), &again),
        node_files(
            direct.info(),
            &encode(&direct, &files, &reloaded(&decoded), &decoded.state)
        )
    );
    let originals: BTreeMap<&str, &[u8]> = files
        .iter()
        .map(|file| (file.path.as_str(), file.bytes.as_slice()))
        .collect();
    for file in node_files(looped.info(), &again) {
        assert_eq!(
            Some(file.bytes.as_slice()),
            originals.get(file.path.as_str()).copied(),
            "{} changed on an unedited round trip",
            file.path
        );
    }
    assert!(again.patch.deletes.is_empty(), "{:?}", again.patch.deletes);
    assert!(again.patch.keys.is_empty(), "{:?}", again.patch.keys);

    assert_eq!(
        looped.implicit_keys(&decoded.state).unwrap(),
        direct.implicit_keys(&decoded.state).unwrap()
    );
    assert_eq!(
        looped.legacy_rel_identities(&decoded.graph.rels).unwrap(),
        direct.legacy_rel_identities(&decoded.graph.rels).unwrap()
    );
}
