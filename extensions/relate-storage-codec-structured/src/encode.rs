mod doc;
mod plan;
mod readback;
mod render;
mod text;

use std::collections::HashMap;

use relate_model::folder_codec::{CodecError, EncodeGraph, FolderFile, FolderPatch, NodeKey};
use relate_model::CypherValue;

use self::readback::ReadbackInput;
use self::render::Rendered;
use crate::cache::{CodecCache, CompiledMapping};
use crate::declared::{same, Declared};
use crate::decode::{Model, Scope};
use crate::path::Seg;
use crate::refuse;
use crate::rows::{Props, Source, SourceIndex};
use crate::table::Table;

pub(crate) enum CellEdit<'m> {
    Keep,
    Clear,
    Set {
        value: CypherValue,
        declared: &'m Declared,
    },
}

impl CellEdit<'_> {
    pub fn value(&self) -> Option<&CypherValue> {
        match self {
            CellEdit::Set { value, .. } => Some(value),
            CellEdit::Keep | CellEdit::Clear => None,
        }
    }
}

pub(crate) type Cells<'m> = Vec<CellEdit<'m>>;

pub(crate) enum RowChange<'m> {
    Keep,
    Write(Cells<'m>),
    Delete,
}

pub(crate) struct NewRow<'m> {
    pub table: usize,
    pub cells: Cells<'m>,
}

pub(crate) struct Append<'m> {
    pub row: NewRow<'m>,
    pub source: SourceIndex,
}

pub(crate) struct Changes<'m> {
    pub rows: Vec<RowChange<'m>>,
    pub appends: Vec<Append<'m>>,
    pub by_group: Vec<Vec<usize>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Slot {
    Row(usize),
    New(usize),
}

pub(crate) type Placed = HashMap<Slot, Vec<Seg>>;

pub(crate) struct Batch<'b, 'm, K> {
    pub source: &'b Source,
    pub table: &'b Table,
    pub first: usize,
    pub changes: &'b Changes<'m>,
    pub new: &'b [usize],
    pub kind: K,
}

impl<K> Batch<'_, '_, K> {
    pub fn at_rows<'a, T>(&self, items: &'a [T]) -> impl Iterator<Item = (usize, &'a T)> {
        (self.first..).zip(items)
    }
}

pub(crate) fn encode(
    files: &[FolderFile],
    graph: &EncodeGraph,
    compiled: &CompiledMapping,
    scope: Scope,
    cache: &CodecCache,
) -> Result<FolderPatch, CodecError> {
    let sources = cache.sources(files, compiled)?;
    let model = Model::decode(&sources, &compiled.mapping, scope)?;
    encode_with_model(&sources, &model, graph, compiled, scope, cache)
}

pub(crate) fn encode_with_model(
    sources: &[Source],
    model: &Model<'_>,
    graph: &EncodeGraph,
    compiled: &CompiledMapping,
    scope: Scope,
    cache: &CodecCache,
) -> Result<FolderPatch, CodecError> {
    let mapping = &compiled.mapping;
    let plan = plan::plan(sources, model, mapping, graph)?;
    let (rendered, placed) = render::render(sources, model, mapping, &plan.changes)?;
    let mut keys = HashMap::with_capacity(graph.nodes.len());
    for node in &graph.nodes {
        keys.insert(node.id, plan.key(node.id, &placed)?);
    }
    let mut modified = Vec::new();
    let mut writes = Vec::new();
    debug_assert_eq!(rendered.len(), sources.len());
    for (idx, outcome) in rendered {
        if let Rendered::Changed(text) = outcome {
            writes.push(FolderFile {
                path: sources[idx.0].path().to_string(),
                bytes: text.as_bytes().to_vec(),
            });
            modified.push((idx, text));
        }
    }
    readback::readback(ReadbackInput {
        old_sources: sources,
        old_model: model,
        modified,
        graph,
        compiled,
        keys: &keys,
        scope,
        cache,
    })?;
    let keys = graph
        .nodes
        .iter()
        .filter(|n| n.key.as_ref() != Some(&keys[&n.id]))
        .map(|n| NodeKey {
            id: n.id,
            key: keys[&n.id].clone(),
        })
        .collect();
    Ok(FolderPatch {
        writes,
        deletes: Vec::new(),
        keys,
    })
}

fn unmovable(what: &str, binding: &str) -> CodecError {
    refuse(format!(
        "{what}: {binding} is the row's place, which an edit does not move"
    ))
}

fn pin_file(edit: &CellEdit, path: &str, what: impl FnOnce() -> String) -> Result<(), CodecError> {
    match edit {
        CellEdit::Keep => Ok(()),
        CellEdit::Set {
            value: CypherValue::Str(named),
            ..
        } if named == path => Ok(()),
        CellEdit::Clear | CellEdit::Set { .. } => Err(unmovable(&what(), "$file")),
    }
}

pub(crate) fn same_props(a: &Props, b: &Props) -> bool {
    a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
}
