//! The folder host tests' fixtures: one hookable in-process line codec,
//! a tapping VFS, and the store helpers every case shares.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use relate_core::{Error, Result, Value};
use relate_executor::Graph;
use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecRel, CodecState,
    DecodeInput, Decoded, EncodeInput, EncodeNode, Encoded, FolderCodec, FolderCodecError,
    FolderFile, FolderPatch, GraphDelta, NodeKey,
};
use relate_model::CypherValue;
use relate_test_support::read_log::ReadLog;

use super::super::FolderOpen;
use crate::vfs::{read_to_vec, VfsMeta, VfsOpen};
use crate::{
    atomic_write, CodecOpenConfig, OpenMode, SnapshotCodecKind, StoreTarget, Vfs, VfsFile,
};

type Pick = Box<dyn Fn(&str) -> bool + Send + Sync>;
type Rewrite = Box<dyn Fn(&mut FolderPatch) + Send + Sync>;
type Needs = Box<dyn Fn(&GraphDelta, &[String]) -> Option<Vec<String>> + Send + Sync>;

/// One `check` call as the codec received it: the paths, the paths of the
/// files, and the delta.
#[derive(Clone, Debug)]
pub(super) struct CheckCall {
    pub(super) paths: Vec<String>,
    pub(super) files: Vec<String>,
    pub(super) delta: GraphDelta,
}

/// `node <key> <Label,...> <name>` and `rel <start> <TYPE> <end>` lines.
/// Encode re-renders every file from the graph (nodes sorted by key,
/// then the relationships they start) and answers every file it holds,
/// changed or not. The hooks make it misbehave: `pick` decides which
/// offered path it selects (by default every `*.<extension>` file),
/// `stray` is answered beside every selection, `rewrite` edits every
/// patch, and `seen` — set only for a codec that asks for the ontology
/// — records every ontology a call carries. Every offer is recorded.
/// `check` refuses a delta node encode would refuse, and answers `need`
/// with what `needs` (given the delta and the paths asked so far) names.
/// Every check call is recorded, and every ask for a relationship's
/// legacy identity counted (it answers none).
pub(super) struct LineCodec {
    info: CodecInfo,
    extension: &'static str,
    pick: Option<Pick>,
    stray: Option<&'static str>,
    rewrite: Option<Rewrite>,
    seen: Option<Arc<Mutex<Vec<serde_json::Value>>>>,
    offers: Mutex<Vec<Vec<String>>>,
    needs: Option<Needs>,
    checks: Mutex<Vec<CheckCall>>,
    legacy_asks: AtomicUsize,
}

impl fmt::Debug for LineCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LineCodec")
            .field("name", &self.info.name)
            .field("extension", &self.extension)
            .finish_non_exhaustive()
    }
}

impl LineCodec {
    /// The plain codec: `lines`, over `*.fake` files, offered hidden
    /// files.
    pub(super) fn new() -> Self {
        Self {
            info: CodecInfo {
                walks_hidden_files: true,
                ..CodecInfo::new("lines", "1.0.0")
            },
            extension: ".fake",
            pick: None,
            stray: None,
            rewrite: None,
            seen: None,
            offers: Mutex::default(),
            needs: None,
            checks: Mutex::default(),
            legacy_asks: AtomicUsize::new(0),
        }
    }

    /// The codec selecting exactly `picks` among the offered paths.
    pub(super) fn picking(picks: &[&str]) -> Self {
        let picks: BTreeSet<String> = picks.iter().map(|pick| pick.to_string()).collect();
        Self::new().pick(move |path| picks.contains(path))
    }

    pub(super) fn named(self, name: &'static str) -> Self {
        Self {
            info: CodecInfo {
                name: name.to_string(),
                ..self.info
            },
            ..self
        }
    }

    pub(super) fn extension(self, extension: &'static str) -> Self {
        Self { extension, ..self }
    }

    pub(super) fn without_hidden_files(mut self) -> Self {
        self.info.walks_hidden_files = false;
        self
    }

    pub(super) fn pick(self, pick: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Self {
            pick: Some(Box::new(pick)),
            ..self
        }
    }

    pub(super) fn stray(self, stray: &'static str) -> Self {
        Self {
            stray: Some(stray),
            ..self
        }
    }

    pub(super) fn rewrite(
        self,
        rewrite: impl Fn(&mut FolderPatch) + Send + Sync + 'static,
    ) -> Self {
        Self {
            rewrite: Some(Box::new(rewrite)),
            ..self
        }
    }

    pub(super) fn seeing(self, seen: Arc<Mutex<Vec<serde_json::Value>>>) -> Self {
        Self {
            info: CodecInfo {
                wants_ontology: true,
                ..self.info
            },
            seen: Some(seen),
            ..self
        }
    }

    pub(super) fn offers(&self) -> Vec<Vec<String>> {
        self.offers.lock().unwrap().clone()
    }

    pub(super) fn needing(
        self,
        needs: impl Fn(&GraphDelta, &[String]) -> Option<Vec<String>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            needs: Some(Box::new(needs)),
            ..self
        }
    }

    pub(super) fn legacy_asks(&self) -> usize {
        self.legacy_asks.load(Ordering::SeqCst)
    }

    pub(super) fn checks(&self) -> Vec<CheckCall> {
        self.checks.lock().unwrap().clone()
    }

    /// Record the ontology a call carries; one the codec never asked
    /// for is a refusal.
    fn see(&self, ontology: Option<&CodecOntology>) -> std::result::Result<(), FolderCodecError> {
        match (&self.seen, ontology) {
            (Some(seen), Some(ontology)) => {
                seen.lock().unwrap().push(ontology.0.clone());
                Ok(())
            }
            (None, Some(_)) => {
                Err(CodecError::malformed("an ontology the codec never asked for").into())
            }
            (_, None) => Ok(()),
        }
    }

    fn picks(&self, path: &str) -> bool {
        match &self.pick {
            Some(pick) => pick(path),
            None => path.ends_with(self.extension),
        }
    }
}

impl FolderCodec for LineCodec {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> std::result::Result<Vec<Option<String>>, FolderCodecError> {
        self.legacy_asks.fetch_add(rels.len(), Ordering::SeqCst);
        Ok(vec![None; rels.len()])
    }

    fn select(
        &self,
        paths: &[String],
        ontology: Option<&CodecOntology>,
    ) -> std::result::Result<Vec<String>, FolderCodecError> {
        self.see(ontology)?;
        self.offers.lock().unwrap().push(paths.to_vec());
        let mut chosen: Vec<String> = paths
            .iter()
            .filter(|path| self.picks(path))
            .cloned()
            .collect();
        chosen.extend(self.stray.map(str::to_string));
        Ok(chosen)
    }

    fn decode(&self, input: DecodeInput<'_>) -> std::result::Result<Decoded, FolderCodecError> {
        let (files, ontology) = (input.files, input.ontology);
        self.see(ontology)?;
        let mut graph = CodecGraph::default();
        for file in files {
            let text = std::str::from_utf8(&file.bytes)
                .map_err(|e| CodecError::malformed(e.to_string()))?;
            for line in text.lines() {
                match line.split(' ').collect::<Vec<_>>().as_slice() {
                    ["node", key, labels, name] => graph.nodes.push(CodecNode {
                        key: key.to_string(),
                        labels: labels.split(',').map(str::to_string).collect(),
                        props: [("name".to_string(), CypherValue::Str(name.to_string()))]
                            .into_iter()
                            .collect(),
                    }),
                    ["rel", start, rel_type, end] => graph.rels.push(CodecRel {
                        rel_type: rel_type.to_string(),
                        start: start.to_string(),
                        end: end.to_string(),
                        props: Default::default(),
                    }),
                    _ => {
                        return Err(CodecError::malformed(format!("{}: '{line}'", file.path)).into())
                    }
                }
            }
        }
        Ok(Decoded {
            graph,
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> std::result::Result<Encoded, FolderCodecError> {
        let (files, graph, ontology) = (input.files, input.graph, input.ontology);
        self.see(ontology)?;
        let mut home: BTreeMap<String, String> = BTreeMap::new();
        for file in files {
            for line in std::str::from_utf8(&file.bytes).unwrap().lines() {
                if let ["node", key, ..] = line.split(' ').collect::<Vec<_>>().as_slice() {
                    home.insert(key.to_string(), file.path.clone());
                }
            }
        }
        let mut keys = Vec::new();
        let mut key_of: BTreeMap<i64, String> = BTreeMap::new();
        let mut rendered: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for node in &graph.nodes {
            let name = node_name(node)?;
            let key = node.key.clone().unwrap_or_else(|| {
                let key = format!("n{}", node.id);
                keys.push(NodeKey {
                    id: node.id,
                    key: key.clone(),
                });
                key
            });
            let path = home
                .get(&key)
                .cloned()
                .unwrap_or_else(|| format!("new{}", self.extension));
            rendered.entry(path).or_default().insert(
                key.clone(),
                format!("node {key} {} {name}\n", node.labels.join(",")),
            );
            key_of.insert(node.id, key);
        }
        let mut rels: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for rel in &graph.rels {
            let (start, end) = (&key_of[&rel.start], &key_of[&rel.end]);
            rels.entry(start.clone())
                .or_default()
                .push(format!("rel {start} {} {end}\n", rel.rel_type));
        }
        let mut writes = Vec::new();
        for (path, nodes) in &rendered {
            let mut text: String = nodes.values().cloned().collect();
            for key in nodes.keys() {
                let mut lines = rels.remove(key).unwrap_or_default();
                lines.sort();
                text.extend(lines);
            }
            writes.push(FolderFile {
                path: path.clone(),
                bytes: text.into_bytes(),
            });
        }
        let deletes = files
            .iter()
            .filter(|file| !rendered.contains_key(&file.path))
            .map(|file| file.path.clone())
            .collect();
        let mut patch = FolderPatch {
            writes,
            deletes,
            keys,
        };
        if let Some(rewrite) = &self.rewrite {
            rewrite(&mut patch);
        }
        Ok(Encoded {
            patch,
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        ontology: Option<&CodecOntology>,
    ) -> std::result::Result<CheckAnswer, FolderCodecError> {
        self.see(ontology)?;
        self.checks.lock().unwrap().push(CheckCall {
            paths: paths.to_vec(),
            files: files.iter().map(|file| file.path.clone()).collect(),
            delta: delta.clone(),
        });
        for node in &delta.nodes {
            node_name(node)?;
        }
        Ok(
            match self.needs.as_ref().and_then(|needs| needs(delta, paths)) {
                Some(paths) => CheckAnswer::Need(paths),
                None => CheckAnswer::Admit,
            },
        )
    }
}

/// A node's one string `name`, the only property the codec writes.
fn node_name(node: &EncodeNode) -> std::result::Result<&str, FolderCodecError> {
    if node.props.keys().any(|key| key != "name") {
        return Err(CodecError::unsupported(format!(
            "node {} carries a property other than name",
            node.id
        ))
        .into());
    }
    match node.props.get("name") {
        Some(CypherValue::Str(name)) => Ok(name),
        _ => Err(CodecError::unsupported(format!("node {} needs a string name", node.id)).into()),
    }
}

pub(super) const A: &str = "node ada Person Ada\nrel ada KNOWS grace\n";
pub(super) const B: &str = "node grace Person Grace\nnode lin Person Lin\n";

/// A VFS that counts the renames publishing each path, records every
/// open in the workspace's [`ReadLog`] (the recorder a fault-injecting
/// wrapper keeps), and fails the rename publishing `fail_rename` or the
/// removal of `fail_remove` — the crash a half-applied checkpoint
/// leaves.
pub(super) struct Tap {
    inner: Arc<dyn Vfs>,
    published: Mutex<BTreeMap<String, usize>>,
    pub(super) opened: ReadLog,
    fail_rename: Mutex<Option<String>>,
    fail_remove: Mutex<Option<String>>,
}

impl Tap {
    pub(super) fn new(inner: Arc<dyn Vfs>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            published: Mutex::new(BTreeMap::new()),
            opened: ReadLog::default(),
            fail_rename: Mutex::new(None),
            fail_remove: Mutex::new(None),
        })
    }

    /// Fail the rename publishing `path`.
    pub(super) fn fail_rename(&self, path: &str) {
        *self.fail_rename.lock().unwrap() = Some(path.to_string());
    }

    /// Fail the removal of `path`.
    pub(super) fn fail_remove(&self, path: &str) {
        *self.fail_remove.lock().unwrap() = Some(path.to_string());
    }

    /// Stop every injected failure.
    pub(super) fn stop_failing(&self) {
        *self.fail_rename.lock().unwrap() = None;
        *self.fail_remove.lock().unwrap() = None;
    }

    pub(super) fn take_published(&self) -> BTreeMap<String, usize> {
        std::mem::take(&mut self.published.lock().unwrap())
    }
}

impl Vfs for Tap {
    fn durable(&self) -> bool {
        self.inner.durable()
    }
    fn create_dir_all(&self, path: &str) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn create_dir_all_for_atomic(&self, path: &str) -> Result<()> {
        self.inner.create_dir_all_for_atomic(path)
    }
    fn list_dir(&self, path: &str) -> Result<Vec<String>> {
        self.inner.list_dir(path)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path)
    }
    fn metadata(&self, path: &str) -> Result<VfsMeta> {
        self.inner.metadata(path)
    }
    fn open(&self, path: &str, opts: VfsOpen) -> Result<Box<dyn VfsFile>> {
        self.opened.record_open(path, opts.reads_only());
        self.inner.open(path, opts)
    }
    fn remove_file(&self, path: &str) -> Result<()> {
        if self.fail_remove.lock().unwrap().as_deref() == Some(path) {
            return Err(Error::io(format!("injected crash removing {path}")));
        }
        self.inner.remove_file(path)
    }
    fn remove_dir_all(&self, path: &str) -> Result<()> {
        self.inner.remove_dir_all(path)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        if self.fail_rename.lock().unwrap().as_deref() == Some(to) {
            return Err(Error::io(format!("injected crash publishing {to}")));
        }
        *self
            .published
            .lock()
            .unwrap()
            .entry(to.to_string())
            .or_default() += 1;
        self.inner.rename(from, to)
    }
    fn sync_dir(&self, path: &str) -> Result<()> {
        self.inner.sync_dir(path)
    }
}

pub(super) fn seed(vfs: &dyn Vfs) {
    atomic_write(vfs, "a.fake", A.as_bytes()).unwrap();
    atomic_write(vfs, "sub/b.fake", B.as_bytes()).unwrap();
    atomic_write(vfs, "notes.txt", b"not the codec's").unwrap();
}

pub(super) fn on_vfs(vfs: Arc<dyn Vfs>, codec: Arc<dyn FolderCodec>) -> StoreTarget {
    StoreTarget::from_vfs_with_codec_opening(
        vfs,
        SnapshotCodecKind::Folder,
        OpenMode::OpenOrCreate,
        Some(CodecOpenConfig::Folder(FolderOpen::new(codec))),
    )
    .unwrap()
}

pub(super) fn lines() -> Arc<dyn FolderCodec> {
    Arc::new(LineCodec::new())
}

pub(super) fn open(target: &StoreTarget) -> Graph {
    crate::open_store::<Graph>(target).unwrap().0
}

pub(super) fn refused<T>(outcome: Result<T>) -> Error {
    match outcome {
        Ok(_) => panic!("the open must be refused"),
        Err(err) => err,
    }
}

pub(super) fn text(vfs: &dyn Vfs, path: &str) -> String {
    String::from_utf8(read_to_vec(vfs, path).unwrap()).unwrap()
}

/// The folder sidecar, parsed.
pub(super) fn sidecar(vfs: &dyn Vfs) -> serde_json::Value {
    serde_json::from_slice(&read_to_vec(vfs, ".relate/manifest.json").unwrap()).unwrap()
}

pub(super) fn id_of(graph: &Graph, name: &str) -> i64 {
    graph
        .all_node_ids_at(u64::MAX)
        .into_iter()
        .find(|id| {
            graph
                .node_at(*id, u64::MAX)
                .unwrap()
                .properties()
                .get("name")
                == Some(&Value::String(name.into()))
        })
        .unwrap_or_else(|| panic!("no node named {name}"))
}

pub(super) fn names_by_id(graph: &Graph) -> BTreeMap<i64, String> {
    graph
        .all_node_ids_at(u64::MAX)
        .into_iter()
        .map(|id| {
            let node = graph.node_at(id, u64::MAX).unwrap();
            let name = node.properties().get("name").unwrap().as_string().unwrap();
            (id, name.to_string())
        })
        .collect()
}

pub(super) fn set_name(graph: &Graph, id: i64, name: &str) {
    graph.begin_write().unwrap();
    graph
        .set_property_node(id, "name", Value::String(name.into()))
        .unwrap();
    graph.commit_write();
}

/// A VFS that resolves every path case-insensitively — a
/// case-insensitive filesystem: each path is stored and listed
/// lowercased, whatever spelling names it.
pub(super) struct CaseInsensitive(Arc<dyn Vfs>);

impl Vfs for CaseInsensitive {
    fn durable(&self) -> bool {
        self.0.durable()
    }
    fn create_dir_all(&self, path: &str) -> Result<()> {
        self.0.create_dir_all(&path.to_lowercase())
    }
    fn list_dir(&self, path: &str) -> Result<Vec<String>> {
        self.0.list_dir(&path.to_lowercase())
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.0.exists(&path.to_lowercase())
    }
    fn metadata(&self, path: &str) -> Result<VfsMeta> {
        self.0.metadata(&path.to_lowercase())
    }
    fn open(&self, path: &str, opts: VfsOpen) -> Result<Box<dyn VfsFile>> {
        self.0.open(&path.to_lowercase(), opts)
    }
    fn remove_file(&self, path: &str) -> Result<()> {
        self.0.remove_file(&path.to_lowercase())
    }
    fn remove_dir_all(&self, path: &str) -> Result<()> {
        self.0.remove_dir_all(&path.to_lowercase())
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.0.rename(&from.to_lowercase(), &to.to_lowercase())
    }
}

impl CaseInsensitive {
    pub(super) fn new(inner: Arc<dyn Vfs>) -> Arc<Self> {
        Arc::new(Self(inner))
    }
}
