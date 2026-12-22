use std::borrow::Cow;
use std::collections::BTreeMap;

use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecRel,
    CodecSettings, CodecState, DecodeInput, Decoded, EncodeGraph, EncodeInput, EncodeNode,
    EncodeRel, Encoded, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    NodeKey,
};
use relate_model::{CypherValue, IndexMap};
use serde_json::value::RawValue;
use serde_json::{json, Value};

use crate::codec::session::{serve_session, Session, SessionError};
use crate::codec::{
    CodecRequest, DecodeParams, DecodeResult, EncodeParams, EncodeResult, WireFile, WireOntology,
    MAX_CODEC_MESSAGE_BYTES,
};

pub(super) fn raw(value: Value) -> Box<RawValue> {
    serde_json::value::to_raw_value(&value).unwrap()
}

pub(super) fn files() -> Vec<FolderFile> {
    vec![FolderFile {
        path: "a.txt".into(),
        bytes: b"alpha\n".to_vec(),
    }]
}

pub(super) fn encode_graph() -> EncodeGraph {
    EncodeGraph {
        nodes: vec![
            EncodeNode {
                id: 0,
                key: Some("a.txt".into()),
                labels: vec!["File".into()],
                props: IndexMap::from([("kernel".to_string(), CypherValue::Str("py".into()))]),
            },
            EncodeNode {
                id: 1,
                key: None,
                labels: vec!["Line".into()],
                props: IndexMap::new(),
            },
        ],
        rels: vec![EncodeRel {
            id: 0,
            rel_type: "HAS_LINE".into(),
            start: 0,
            end: 1,
            props: IndexMap::new(),
        }],
    }
}

pub(super) fn info() -> CodecInfo {
    CodecInfo {
        file_extensions: vec!["txt".into()],
        ..CodecInfo::new("lines", "0.1.0")
    }
}

pub(super) fn init_line(id: u64) -> String {
    CodecRequest::initialize(&CodecSettings::default())
        .to_line(id)
        .unwrap()
}

pub(super) fn delta() -> GraphDelta {
    let EncodeGraph { nodes, rels } = encode_graph();
    GraphDelta {
        nodes,
        rels,
        endpoints: Vec::new(),
        deleted: vec![NodeKey {
            id: 4,
            key: "a.txt#4".into(),
        }],
    }
}

pub(super) fn check_line(
    id: u64,
    paths: &[String],
    files: &[FolderFile],
    delta: &GraphDelta,
) -> String {
    CodecRequest::check(paths, files, delta, None)
        .to_line(id)
        .unwrap()
}

pub(super) fn ontology() -> CodecOntology {
    CodecOntology(json!({"nodes": {"svc": {"extensions": {"custom": {"acme": {}}}}}}))
}

pub(super) fn encode_rels() -> Vec<CodecRel> {
    ["KNOWS", "NEW"]
        .map(|rel_type| CodecRel {
            rel_type: rel_type.into(),
            start: "a.txt".into(),
            end: "b.txt".into(),
            props: IndexMap::new(),
        })
        .to_vec()
}

pub(super) fn select_paths() -> Vec<String> {
    [
        "a.txt",
        ".env",
        "CODEOWNERS",
        "a.txt.bak",
        "dir.txt/b",
        "sub/c.txt",
    ]
    .map(String::from)
    .to_vec()
}

pub(super) fn select_line(id: u64, paths: &[String], ontology: Option<&CodecOntology>) -> String {
    CodecRequest::select(paths, ontology).to_line(id).unwrap()
}

pub(super) fn inline_files(files: &[FolderFile]) -> Vec<WireFile<'_>> {
    files.iter().map(WireFile::inline).collect()
}

pub(super) fn decode_line(
    id: u64,
    files: &[FolderFile],
    ontology: Option<&CodecOntology>,
) -> String {
    CodecRequest::Decode(DecodeParams {
        files: inline_files(files),
        ontology: WireOntology::from_option(ontology),
        ..DecodeParams::default()
    })
    .to_line(id)
    .unwrap()
}

pub(super) fn encode_line(
    id: u64,
    files: &[FolderFile],
    graph: &EncodeGraph,
    ontology: Option<&CodecOntology>,
) -> String {
    CodecRequest::Encode(EncodeParams {
        files: inline_files(files),
        graph: Cow::Borrowed(graph),
        ontology: WireOntology::from_option(ontology),
        ..EncodeParams::default()
    })
    .to_line(id)
    .unwrap()
}

fn saw(ontology: Option<&CodecOntology>) -> IndexMap<String, CypherValue> {
    IndexMap::from([(
        "ontology".to_string(),
        CypherValue::Bool(ontology.is_some()),
    )])
}

#[derive(Debug)]
pub(super) struct Fake(pub(super) CodecInfo);

impl Fake {
    pub(super) fn new() -> Self {
        Self(info())
    }
}

impl FolderCodec for Fake {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let (files, ontology) = (input.files, input.ontology);
        if files.is_empty() {
            return Err(CodecError::malformed("no files").into());
        }
        let graph = CodecGraph {
            nodes: files
                .iter()
                .map(|file| CodecNode {
                    key: file.path.clone(),
                    labels: vec!["File".into()],
                    props: saw(ontology),
                })
                .collect(),
            rels: vec![CodecRel {
                rel_type: "SELF".into(),
                start: files[0].path.clone(),
                end: files[0].path.clone(),
                props: IndexMap::new(),
            }],
        };
        Ok(Decoded {
            graph,
            state: input.state.clone(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        let (files, graph, ontology) = (input.files, input.graph, input.ontology);
        if graph.nodes.iter().any(|node| node.labels.len() > 1) {
            return Err(CodecError::unsupported("two labels").into());
        }
        let patch = FolderPatch {
            writes: files.to_vec(),
            deletes: match ontology {
                Some(_) => vec!["mapped.txt".into()],
                None => vec!["gone.txt".into()],
            },
            keys: graph
                .nodes
                .iter()
                .filter(|node| node.key.is_none())
                .map(|node| NodeKey {
                    id: node.id,
                    key: format!("a.txt#{}", node.id),
                })
                .collect(),
        };
        Ok(Encoded {
            patch,
            state: input.state.clone(),
        })
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        if delta.nodes.iter().any(|node| node.labels.len() > 1) {
            return Err(CodecError::unsupported("two labels").into());
        }
        Ok(match (paths.is_empty(), files.len()) {
            (true, _) => CheckAnswer::Need(vec!["a.txt".into()]),
            (false, 1) => CheckAnswer::Admit,
            (false, _) => return Err(CodecError::malformed("a.txt is gone").into()),
        })
    }

    fn implicit_keys(
        &self,
        state: &CodecState,
    ) -> Result<BTreeMap<String, String>, FolderCodecError> {
        match state.0.get("keys") {
            None => Ok(BTreeMap::new()),
            Some(keys) => serde_json::from_value(keys.clone())
                .map_err(|e| FolderCodecError::Transport(e.to_string())),
        }
    }

    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> Result<Vec<Option<String>>, FolderCodecError> {
        Ok(rels
            .iter()
            .map(|rel| (rel.rel_type != "NEW").then(|| rel.rel_type.clone()))
            .collect())
    }
}

#[derive(Debug)]
pub(super) struct Picky(pub(super) CodecInfo);

impl FolderCodec for Picky {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn select(
        &self,
        paths: &[String],
        ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        if paths.iter().any(|path| path == "bad") {
            return Err(CodecError::malformed("bad: unreadable name").into());
        }
        Ok(paths
            .iter()
            .filter(|path| ontology.is_some() && matches!(path.as_str(), ".env" | "CODEOWNERS"))
            .cloned()
            .collect())
    }

    fn decode(&self, _: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        Ok(DecodeResult::default().into())
    }

    fn encode(&self, _: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        Ok(EncodeResult::default().into())
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        _: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        Ok(CheckAnswer::Admit)
    }
}

pub(super) fn fake_session() -> Session<Fake> {
    Session::new(Box::new(|_| Ok(Fake::new())), MAX_CODEC_MESSAGE_BYTES)
}

pub(super) fn caching_info() -> CodecInfo {
    CodecInfo {
        wants_ontology: true,
        session_cache: true,
        ..info()
    }
}

pub(super) fn caching_session(cache_bytes: usize) -> Session<Fake> {
    let info = caching_info();
    Session::with_cache_capacity(
        Box::new(move |_: &CodecSettings| Ok(Fake(info))),
        MAX_CODEC_MESSAGE_BYTES,
        cache_bytes,
    )
}

pub(super) fn session(lines: &[String], cap: u64) -> (Result<(), String>, Vec<String>) {
    session_with(Fake::new(), lines, cap)
}

pub(super) fn session_with<C: FolderCodec + 'static>(
    codec: C,
    lines: &[String],
    cap: u64,
) -> (Result<(), String>, Vec<String>) {
    session_opening(move |_| Ok(codec), lines, cap)
}

pub(super) fn session_opening<C: FolderCodec>(
    open: impl FnOnce(&CodecSettings) -> Result<C, FolderCodecError> + Send + 'static,
    lines: &[String],
    cap: u64,
) -> (Result<(), String>, Vec<String>) {
    let input = lines
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    let mut out = Vec::new();
    let outcome = serve_session(
        input.as_bytes(),
        &mut out,
        Session::new(Box::new(open), cap),
    )
    .map_err(|e| e.to_string());
    let answers = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    (outcome, answers)
}

pub(super) fn answer_one<C: FolderCodec>(
    session: &mut Session<C>,
    line: &str,
) -> (Result<(), SessionError>, String) {
    let mut out = Vec::new();
    let outcome = session.answer(line.as_bytes(), &mut out);
    (outcome, String::from_utf8(out).unwrap())
}
