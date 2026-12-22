use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};

use relate::folder_codec::{
    CheckAnswer, CodecError, CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecState,
    DecodeInput, Decoded, EncodeInput, EncodeNode, Encoded, ExistingFile, FolderCodec,
    FolderCodecError, FolderFile, FolderPatch, GraphDelta, IncrementalEncodeInput,
    IncrementalEncoded, IncrementalPrepare, IncrementalPrepareInput, NodeKey,
};
use relate_model::CypherValue;

#[derive(Debug, Default)]
pub struct TrackingIncrementalCodec {
    pub incremental_dirty: Mutex<Vec<BTreeSet<i64>>>,
    pub full_encodes: Mutex<usize>,
    pub force_fallback: Mutex<bool>,
}

pub struct ProjectedItem<'a> {
    pub name: &'a str,
    pub path: String,
    pub bytes: Vec<u8>,
}

impl TrackingIncrementalCodec {
    pub fn project_node(node: &EncodeNode) -> Result<ProjectedItem<'_>, FolderCodecError> {
        let Some(CypherValue::Str(name)) = node.props.get("name") else {
            return Err(CodecError::unsupported("missing name").into());
        };
        let val = match node.props.get("val") {
            Some(CypherValue::Str(s)) => s.as_str(),
            None => "",
            Some(_) => return Err(CodecError::unsupported("val must be a string").into()),
        };
        Ok(ProjectedItem {
            name,
            path: format!("{name}.item"),
            bytes: format!("{name}:{val}\n").into_bytes(),
        })
    }

    fn key_unchanged(node: &EncodeNode) -> bool {
        matches!(
            (node.key.as_deref(), node.props.get("name")),
            (Some(old_key), Some(CypherValue::Str(name))) if old_key == name
        )
    }
}

impl FolderCodec for TrackingIncrementalCodec {
    fn info(&self) -> &CodecInfo {
        static INFO: LazyLock<CodecInfo> = LazyLock::new(|| CodecInfo {
            file_extensions: vec!["item".to_string()],
            checks_loaded_graph: false,
            ..CodecInfo::new("tracking-inc", "0.1.0")
        });
        &INFO
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let mut graph = CodecGraph::default();
        for file in input.files {
            let text = std::str::from_utf8(&file.bytes)
                .map_err(|e| CodecError::malformed(e.to_string()))?;
            let mut parts = text.trim().splitn(2, ':');
            let key = parts
                .next()
                .ok_or_else(|| CodecError::malformed("missing key"))?;
            let val = parts.next().unwrap_or("");
            graph.nodes.push(CodecNode {
                key: key.to_string(),
                labels: vec!["Item".to_string()],
                props: [
                    ("name".to_string(), CypherValue::Str(key.to_string())),
                    ("val".to_string(), CypherValue::Str(val.to_string())),
                ]
                .into_iter()
                .collect(),
            });
        }
        Ok(Decoded {
            graph,
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        *self.full_encodes.lock().unwrap() += 1;
        let existing: BTreeSet<&str> = input.files.iter().map(|f| f.path.as_str()).collect();
        let mut writes = Vec::new();
        let mut keys = Vec::new();
        let mut live_paths = BTreeSet::new();
        for node in &input.graph.nodes {
            let item = Self::project_node(node)?;
            live_paths.insert(item.path.clone());
            writes.push(FolderFile {
                path: item.path,
                bytes: item.bytes,
            });
            if !Self::key_unchanged(node) {
                keys.push(NodeKey {
                    id: node.id,
                    key: item.name.to_string(),
                });
            }
        }
        let deletes = existing
            .into_iter()
            .filter(|p| !live_paths.contains(*p))
            .map(str::to_string)
            .collect();
        Ok(Encoded {
            patch: FolderPatch {
                writes,
                deletes,
                keys,
            },
            state: CodecState::default(),
        })
    }

    fn prepare_incremental_encode(
        &self,
        input: IncrementalPrepareInput<'_>,
    ) -> Result<IncrementalPrepare, FolderCodecError> {
        let rekey_candidates: BTreeSet<i64> = input
            .graph
            .nodes
            .iter()
            .filter(|node| {
                input.dirty_nodes.contains(&node.id)
                    && node.key.is_some()
                    && !Self::key_unchanged(node)
            })
            .map(|node| node.id)
            .collect();
        let mut extra_dirty_nodes = BTreeSet::new();
        for rel in &input.graph.rels {
            if rekey_candidates.contains(&rel.end) && !input.dirty_nodes.contains(&rel.start) {
                extra_dirty_nodes.insert(rel.start);
            }
        }
        let mut paths_to_load = BTreeSet::new();
        for id in input.dirty_nodes.iter().chain(&extra_dirty_nodes) {
            if let Some(key) = input.recorded_keys.get(id) {
                let path = format!("{key}.item");
                if input.existing_paths.contains(&path) {
                    paths_to_load.insert(path);
                }
            }
        }
        Ok(IncrementalPrepare::Ready {
            extra_dirty_nodes,
            paths_to_load,
        })
    }

    fn encode_incremental(
        &self,
        input: IncrementalEncodeInput<'_>,
    ) -> Result<IncrementalEncoded, FolderCodecError> {
        if *self.force_fallback.lock().unwrap() {
            return Ok(IncrementalEncoded::Declined);
        }
        self.incremental_dirty
            .lock()
            .unwrap()
            .push(input.dirty_nodes.clone());
        let mut writes = Vec::new();
        let mut keys = Vec::new();
        let mut live_paths = BTreeSet::new();
        for node in &input.graph.nodes {
            let item = Self::project_node(node)?;
            live_paths.insert(item.path.clone());
            let changed_key = !Self::key_unchanged(node);
            if changed_key {
                keys.push(NodeKey {
                    id: node.id,
                    key: item.name.to_string(),
                });
            }
            if changed_key
                || input.dirty_nodes.contains(&node.id)
                || !input.existing.contains_key(&item.path)
            {
                match input.existing.get(&item.path).copied() {
                    Some(ExistingFile::Loaded(cur)) if cur == item.bytes.as_slice() => {}
                    Some(ExistingFile::PathOnly) => return Ok(IncrementalEncoded::Declined),
                    _ => writes.push(FolderFile {
                        path: item.path,
                        bytes: item.bytes,
                    }),
                }
            }
        }
        let deletes = input
            .existing
            .keys()
            .filter(|p| !live_paths.contains(*p))
            .cloned()
            .collect();
        Ok(IncrementalEncoded::Encoded(Encoded {
            patch: FolderPatch {
                writes,
                deletes,
                keys,
            },
            state: CodecState::default(),
        }))
    }

    fn check(
        &self,
        _paths: &[String],
        _files: &[FolderFile],
        _delta: &GraphDelta,
        _ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        Ok(CheckAnswer::Admit)
    }
}
