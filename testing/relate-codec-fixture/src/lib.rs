//! The `lines` folder codec (ADR-0834), a test fixture: plain-text files
//! as a keyed graph.
//!
//! It selects every visible `*.txt` file (never a hidden one, which no
//! encode could write back). Every such file decodes into a
//! `:File {path}` node keyed by its path, and every non-blank line into a
//! `:Line {text}` node keyed `<path>#<line number>`, joined by
//! `HAS_LINE {order: <line number>}`. Blank lines carry no node. A file
//! encode could not write back — not UTF-8, a lone `\r` inside a line, a
//! non-blank line past line 1,000,000 — is malformed.
//!
//! Encode writes line `order` at line number `order`, filling the gaps
//! with blank lines, so a decode of the written file gives back the graph
//! it was encoded from: an edited text, a created line, a deleted line (a
//! blank line in its place), a created, renamed (`SET f.path`) or deleted
//! file. A file whose lines are unchanged is never written. Every other
//! state — another label, relationship type or property, a line without
//! exactly one file, two lines at one order, an order past 1,000,000 (a
//! file encode would render that long), two files at one path, a
//! text that is blank or spans lines — is refused as unsupported.
//!
//! It refuses at commit: `check` judges the pending delta alone — every
//! written node, every relationship at one, the keys of their other ends
//! (read back as the file or line they key) — through the same placement
//! encode runs, and names
//! the file at a path a written file node takes over from a node the
//! delta does not hold, refusing when the folder holds it.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecRel,
    CodecSettings, CodecState, DecodeInput, Decoded, EncodeGraph, EncodeInput, EncodeNode,
    EncodeRel, Encoded, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    NodeKey,
};
use relate_model::CypherValue;

/// The package's name and version: `package/extension.json`'s, which a
/// test pins them to.
const NAME: &str = "lines-codec";
const VERSION: &str = "0.1.0";

const EXTENSION: &str = "txt";
const FILE: &str = "File";
const LINE: &str = "Line";
const HAS_LINE: &str = "HAS_LINE";
const PATH: &str = "path";
const TEXT: &str = "text";
const ORDER: &str = "order";

/// The `lines` codec: the crate's one public surface, served by the
/// child's `main`. It refuses at commit, the default refusal point.
#[derive(Debug)]
pub struct LinesCodec {
    info: CodecInfo,
}

impl LinesCodec {
    /// The codec the `initialize` handshake builds: it takes no settings,
    /// so any it is handed refuse the handshake.
    pub fn open(settings: &CodecSettings) -> Result<Self, FolderCodecError> {
        if let Some(name) = settings.0.keys().next() {
            return Err(CodecError::malformed(format!(
                "the lines codec takes no settings, not '{name}'"
            ))
            .into());
        }
        Ok(Self {
            info: CodecInfo {
                file_extensions: vec![EXTENSION.to_string()],
                ..CodecInfo::new(NAME, VERSION)
            },
        })
    }
}

impl FolderCodec for LinesCodec {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn select(
        &self,
        paths: &[String],
        _ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        Ok(paths
            .iter()
            .filter(|path| selectable(path))
            .cloned()
            .collect())
    }

    /// The codec keeps no state and writes no tagged values: the recorded
    /// state and the value-encoding marker go unread, and the answer
    /// carries no state.
    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        Ok(Decoded {
            graph: decode(input.files)?,
            state: CodecState::default(),
        })
    }

    /// No state, as [`Self::decode`]; a line's text is a string, never a
    /// vector, so the vector-indexed properties go unread.
    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        Ok(Encoded {
            patch: encode(input.files, input.graph)?,
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        _ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        Ok(check(paths, files, delta)?)
    }
}

/// One file's lines: line number to text, blank lines absent.
type Lines = BTreeMap<i64, String>;

fn line_key(path: &str, order: i64) -> String {
    format!("{path}#{order}")
}

/// A file's non-blank lines, refusing as malformed what encode could not
/// write back: a line past [`MAX_ORDER`], or one [`check_text`] refuses (a
/// lone `\r`).
fn read_lines(file: &FolderFile) -> Result<Lines, CodecError> {
    let path = &file.path;
    let text = std::str::from_utf8(&file.bytes)
        .map_err(|_| CodecError::malformed(format!("{path}: not UTF-8 text")))?;
    let mut lines = Lines::new();
    for (order, line) in (1..).zip(text.lines()) {
        if line.trim().is_empty() {
            continue;
        }
        if order > MAX_ORDER {
            return Err(CodecError::malformed(format!(
                "{path}: a line past line {MAX_ORDER}"
            )));
        }
        check_text(line).map_err(|refusal| {
            CodecError::malformed(format!("{path}:{order}: {}", refusal.message))
        })?;
        lines.insert(order, line.to_string());
    }
    Ok(lines)
}

fn render(lines: &Lines) -> Vec<u8> {
    let last = lines.keys().next_back().copied().unwrap_or(0);
    let mut out = String::new();
    for order in 1..=last {
        if let Some(text) = lines.get(&order) {
            out.push_str(text);
        }
        out.push('\n');
    }
    out.into_bytes()
}

fn decode(files: &[FolderFile]) -> Result<CodecGraph, CodecError> {
    let mut graph = CodecGraph::default();
    for file in files {
        graph.nodes.push(CodecNode {
            key: file.path.clone(),
            labels: vec![FILE.to_string()],
            props: IndexMap::from([(PATH.to_string(), CypherValue::Str(file.path.clone()))]),
        });
        for (order, text) in read_lines(file)? {
            let key = line_key(&file.path, order);
            graph.nodes.push(CodecNode {
                key: key.clone(),
                labels: vec![LINE.to_string()],
                props: IndexMap::from([(TEXT.to_string(), CypherValue::Str(text))]),
            });
            graph.rels.push(CodecRel {
                rel_type: HAS_LINE.to_string(),
                start: file.path.clone(),
                end: key,
                props: IndexMap::from([(ORDER.to_string(), CypherValue::Int(order))]),
            });
        }
    }
    Ok(graph)
}

/// The node's one string property `name`, refusing any other property.
fn only_string<'a>(node: &'a EncodeNode, label: &str, name: &str) -> Result<&'a str, CodecError> {
    if let Some(other) = node.props.keys().find(|key| *key != name) {
        return Err(CodecError::unsupported(format!(
            "a :{label} carries only '{name}', not '{other}'"
        )));
    }
    match node.props.get(name) {
        Some(CypherValue::Str(value)) => Ok(value),
        _ => Err(CodecError::unsupported(format!(
            "a :{label} needs a string '{name}' property"
        ))),
    }
}

/// Whether `path` is one the codec reads: a relative, non-hidden
/// `*.txt` path.
fn selectable(path: &str) -> bool {
    path.ends_with(&format!(".{EXTENSION}"))
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

/// [`selectable`] as an encode refusal naming the path.
fn check_path(path: &str) -> Result<(), CodecError> {
    if selectable(path) {
        Ok(())
    } else {
        Err(CodecError::unsupported(format!(
            "'{path}' is not a relative, non-hidden *.{EXTENSION} path"
        )))
    }
}

fn check_text(text: &str) -> Result<(), CodecError> {
    if text.trim().is_empty() || text.contains(['\n', '\r']) {
        Err(CodecError::unsupported(format!(
            "{text:?} is not one non-blank line"
        )))
    } else {
        Ok(())
    }
}

fn encode(files: &[FolderFile], graph: &EncodeGraph) -> Result<FolderPatch, CodecError> {
    let nodes = classify_nodes(&graph.nodes)?;
    // Every end of the encode graph is one of its own nodes.
    let placement = place_lines(&nodes, &graph.rels, |id| {
        nodes
            .get(&id)
            .map(|classified| classified.kind.end())
            .ok_or_else(not_file_to_line)
    })?;
    let new_files: BTreeMap<&str, Lines> = placement
        .files
        .iter()
        .map(|(path, orders)| {
            let lines = orders
                .iter()
                .map(|(order, id)| (*order, line_text(&nodes, *id).to_string()))
                .collect();
            (*path, lines)
        })
        .collect();
    let mut patch = file_patch(files, &new_files)?;
    patch.keys = node_keys(&nodes, &placement.slots);
    Ok(patch)
}

/// What one node is, decided once by [`classify_nodes`]: a file with its
/// path, or a line with its text.
#[derive(Clone, Copy)]
enum NodeKind<'g> {
    File(&'g str),
    Line(&'g str),
}

impl<'g> NodeKind<'g> {
    /// This node as a relationship end.
    fn end(self) -> End<'g> {
        match self {
            Self::File(path) => End::File(path),
            Self::Line(_) => End::Line,
        }
    }
}

/// What a relationship end is, as [`place_lines`] asks: a file at its
/// path, or a line.
#[derive(Clone, Copy)]
enum End<'g> {
    File(&'g str),
    Line,
}

/// One classified node: the node and what it is.
struct Classified<'g> {
    node: &'g EncodeNode,
    kind: NodeKind<'g>,
}

/// Sort every node into a file or a line (by node id), refusing any other
/// node.
fn classify_nodes(graph: &[EncodeNode]) -> Result<BTreeMap<i64, Classified<'_>>, CodecError> {
    let mut nodes = BTreeMap::new();
    for node in graph {
        let kind = match node.labels.as_slice() {
            [label] if label == FILE => {
                let path = only_string(node, FILE, PATH)?;
                check_path(path)?;
                NodeKind::File(path)
            }
            [label] if label == LINE => {
                let text = only_string(node, LINE, TEXT)?;
                check_text(text)?;
                NodeKind::Line(text)
            }
            labels => {
                return Err(CodecError::unsupported(format!(
                    "a node must be exactly :{FILE} or :{LINE}, not {labels:?}"
                )))
            }
        };
        nodes.insert(node.id, Classified { node, kind });
    }
    Ok(nodes)
}

/// The text of the line node `id` — a line [`place_lines`] placed from
/// the encode graph's own nodes.
fn line_text<'g>(nodes: &BTreeMap<i64, Classified<'g>>, id: i64) -> &'g str {
    match nodes.get(&id).map(|classified| classified.kind) {
        Some(NodeKind::Line(text)) => text,
        _ => panic!("an encode places only its own :{LINE} nodes, and {id} is none"),
    }
}

/// Where one line sits: its file's path and its order there.
struct LineSlot<'g> {
    path: &'g str,
    order: i64,
}

/// Where every line sits (by line node id), and each file's lines (by
/// path, order to line node id) — a file with none is an empty file.
struct Placement<'g> {
    slots: BTreeMap<i64, LineSlot<'g>>,
    files: BTreeMap<&'g str, BTreeMap<i64, i64>>,
}

/// Seed every file among `nodes` (refusing two files at one path) and
/// place every line through its one `HAS_LINE` in `rels`, refusing any
/// other relationship, a line in two files or at a taken order, and a line
/// among `nodes` in no file — so every line node has its slot. `end`
/// resolves what a relationship end is: the one placement both encode
/// (every end one of its own nodes) and check (an end outside the delta
/// read from its key) run.
fn place_lines<'g>(
    nodes: &BTreeMap<i64, Classified<'g>>,
    rels: &[EncodeRel],
    end: impl Fn(i64) -> Result<End<'g>, CodecError>,
) -> Result<Placement<'g>, CodecError> {
    let mut placement = Placement {
        slots: BTreeMap::new(),
        files: BTreeMap::new(),
    };
    for classified in nodes.values() {
        if let NodeKind::File(path) = classified.kind {
            if placement.files.insert(path, BTreeMap::new()).is_some() {
                return Err(two_files(path));
            }
        }
    }
    for rel in rels {
        check_rel_type(rel)?;
        let (End::File(path), End::Line) = (end(rel.start)?, end(rel.end)?) else {
            return Err(not_file_to_line());
        };
        let order = line_order(rel)?;
        if placement
            .slots
            .insert(rel.end, LineSlot { path, order })
            .is_some()
        {
            return Err(CodecError::unsupported(format!(
                "a :{LINE} belongs to two files"
            )));
        }
        if placement
            .files
            .entry(path)
            .or_default()
            .insert(order, rel.end)
            .is_some()
        {
            return Err(CodecError::unsupported(format!(
                "{path}: two lines at order {order}"
            )));
        }
    }
    if let Some(orphan) = nodes.iter().find_map(|(id, classified)| {
        (matches!(classified.kind, NodeKind::Line(_)) && !placement.slots.contains_key(id))
            .then_some(id)
    }) {
        return Err(CodecError::unsupported(format!(
            "the :{LINE} {orphan} has no file"
        )));
    }
    Ok(placement)
}

fn check_rel_type(rel: &EncodeRel) -> Result<(), CodecError> {
    if rel.rel_type == HAS_LINE {
        Ok(())
    } else {
        Err(CodecError::unsupported(format!(
            "only :{HAS_LINE} relationships, not :{}",
            rel.rel_type
        )))
    }
}

fn not_file_to_line() -> CodecError {
    CodecError::unsupported(format!("a :{HAS_LINE} runs from a :{FILE} to a :{LINE}"))
}

/// The highest line order a file may hold: encode writes a line per order
/// up to its last, so the order bounds the file it renders.
const MAX_ORDER: i64 = 1_000_000;

fn line_order(rel: &EncodeRel) -> Result<i64, CodecError> {
    match (rel.props.len(), rel.props.get(ORDER)) {
        (1, Some(CypherValue::Int(order))) if (1..=MAX_ORDER).contains(order) => Ok(*order),
        _ => Err(CodecError::unsupported(format!(
            "a {HAS_LINE} carries exactly one integer '{ORDER}' from 1 to {MAX_ORDER}"
        ))),
    }
}

/// What a key names — the inverse of the keys [`decode`] gives: a file's
/// key is its path, a line's its [`line_key`]. `None` for a key neither
/// spells.
fn parse_key(key: &str) -> Option<End<'_>> {
    let line = key.rsplit_once('#').and_then(|(path, order)| {
        let order = order.parse::<i64>().ok().filter(|order| *order >= 1)?;
        (selectable(path) && line_key(path, order) == key).then_some(End::Line)
    });
    line.or_else(|| selectable(key).then_some(End::File(key)))
}

/// The pending delta's encode refusals, decided on the delta alone, and
/// the folder files to read first: the path of every written file node
/// that no written or deleted node held at the last checkpoint — taken,
/// when the folder holds it, by a node the delta does not hold.
fn check(
    paths: &[String],
    files: &[FolderFile],
    delta: &GraphDelta,
) -> Result<CheckAnswer, CodecError> {
    let nodes = classify_nodes(&delta.nodes)?;
    let ends: BTreeMap<i64, &str> = delta
        .endpoints
        .iter()
        .map(|end| (end.id, end.key.as_str()))
        .collect();
    // A written node is its classification; a node outside the delta is
    // what its key names.
    place_lines(&nodes, &delta.rels, |id| {
        if let Some(classified) = nodes.get(&id) {
            return Ok(classified.kind.end());
        }
        let key = ends.get(&id).ok_or_else(|| {
            CodecError::malformed(format!("the delta names node {id} without its key"))
        })?;
        parse_key(key).ok_or_else(|| {
            CodecError::malformed(format!(
                "the delta's node {id} has key '{key}', which no :{FILE} or :{LINE} has"
            ))
        })
    })?;
    let held: BTreeSet<&str> = delta
        .nodes
        .iter()
        .filter_map(|node| node.key.as_deref())
        .chain(delta.deleted.iter().map(|node| node.key.as_str()))
        .collect();
    let taken_over: BTreeSet<&str> = nodes
        .values()
        .filter_map(|classified| match classified.kind {
            NodeKind::File(path) => (!held.contains(path)).then_some(path),
            NodeKind::Line(_) => None,
        })
        .collect();
    // Ask for every taken-over path not asked for yet; once all are asked,
    // refuse on the first the folder holds.
    let missing: Vec<String> = taken_over
        .iter()
        .filter(|path| !paths.iter().any(|asked| asked == *path))
        .map(|path| path.to_string())
        .collect();
    if !missing.is_empty() {
        return Ok(CheckAnswer::Need(missing));
    }
    match files
        .iter()
        .find(|file| taken_over.contains(file.path.as_str()))
    {
        Some(file) => Err(two_files(&file.path)),
        None => Ok(CheckAnswer::Admit),
    }
}

fn two_files(path: &str) -> CodecError {
    CodecError::unsupported(format!("two :{FILE} nodes share path '{path}'"))
}

/// The writes and deletes that turn `files` into `new_files`: a file whose
/// lines are unchanged is never written.
fn file_patch(
    files: &[FolderFile],
    new_files: &BTreeMap<&str, Lines>,
) -> Result<FolderPatch, CodecError> {
    let mut patch = FolderPatch::default();
    let originals: BTreeMap<&str, &FolderFile> = files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    for (path, lines) in new_files {
        let unchanged = match originals.get(path) {
            Some(original) => read_lines(original)? == *lines,
            None => false,
        };
        if !unchanged {
            patch.writes.push(FolderFile {
                path: path.to_string(),
                bytes: render(lines),
            });
        }
    }
    patch.deletes = originals
        .keys()
        .filter(|path| !new_files.contains_key(*path))
        .map(|path| path.to_string())
        .collect();
    Ok(patch)
}

/// The key of every node that has none or whose key changed: a file's is
/// its path, a line's its file's path and its order.
fn node_keys(
    nodes: &BTreeMap<i64, Classified<'_>>,
    slots: &BTreeMap<i64, LineSlot<'_>>,
) -> Vec<NodeKey> {
    nodes
        .iter()
        .filter_map(|(id, classified)| {
            let key = match classified.kind {
                NodeKind::File(path) => path.to_string(),
                NodeKind::Line(_) => {
                    let slot = slots
                        .get(id)
                        .expect("every line is placed: place_lines refuses a line in no file");
                    line_key(slot.path, slot.order)
                }
            };
            (classified.node.key.as_deref() != Some(key.as_str()))
                .then_some(NodeKey { id: *id, key })
        })
        .collect()
}

#[cfg(test)]
mod tests;
