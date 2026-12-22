//! One import run: nodes first (building the id map), then relationships
//! resolved against it, then the checkpoint and an empty WAL (ADR-0724).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use relate_catalog::{index_schema_text, IndexDef};
use relate_core::Value;
use rustc_hash::FxHashMap;

use crate::error::{ImportError, Location, Result};
use crate::graph::{GraphBuilder, SchemaEntries};
use crate::graph_type::TypeDraft;
use crate::header::{
    coerce_col, coerce_id, col_err, group_labels, group_text, Cell, IdKey, ResolvedColumn,
    CELL_SEPARATOR,
};
use crate::layout::{Endpoint, Kind, Layout, NodeKey, Shape};
use crate::mapping::{split_inline_mapping, Mapping};
use crate::mapping_file::resolve_mapping;
use crate::report::{peak_rss_bytes, GroupSchema, Report};
use crate::row::{locate, locate_line, Row};
use crate::source::{expand, open, Input};

mod phase;

use phase::{GroupPhase, ResolvedGroup};

const PROGRESS_EVERY: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    Fail,
    Skip,
}

#[derive(Debug, Clone)]
pub struct FileGroup {
    /// Labels (`A:B`) for node files, the type for relationship files; may
    /// be empty when the file carries `:LABEL` / `:TYPE` columns.
    pub tag: String,
    pub files: Vec<String>,
    /// An inline `{header=COLUMN;...}` mapping for the group's Parquet files.
    pub mapping: Option<Mapping>,
}

/// Parse `TAG=file[,file...]`. A left side containing a path separator is
/// not a tag (`https://h/x?a=b` stays one file spec).
pub fn parse_group(arg: &str) -> Result<FileGroup> {
    let arg = arg.trim_start();
    let (tag, files) = match arg.split_once('=') {
        Some((tag, files)) if !arg.starts_with('{') && !tag.contains(['/', '\\']) => {
            (tag.trim(), files.trim_start())
        }
        _ => ("", arg),
    };
    let (mapping, files) = match split_inline_mapping(files)
        .map_err(|e| ImportError::Usage(format!("'{arg}': {e}")))?
    {
        Some((mapping, rest)) => (Some(mapping), rest),
        None => (None, files),
    };
    let files: Vec<String> = files
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect();
    if files.is_empty() {
        return Err(ImportError::Usage(format!(
            "'{arg}' names no file; use TAG=FILE[,FILE...]"
        )));
    }
    Ok(FileGroup {
        tag: tag.to_string(),
        files,
        mapping,
    })
}

#[derive(Debug, Clone)]
pub struct Options {
    pub database: String,
    pub nodes: Vec<FileGroup>,
    pub relationships: Vec<FileGroup>,
    pub on_error: OnError,
    pub check: bool,
    pub progress: bool,
    /// A CSV cell equal to this text is a null (`--null`).
    pub null: Option<String>,
    /// Derive and install a graph type from the headers (`--graph-type`,
    /// ADR-0751).
    pub graph_type: bool,
}

enum Sink {
    Count { nodes: i64 },
    Build(Box<GraphBuilder>),
}

impl Sink {
    fn add_node(&mut self, labels: &[String], props: &[(&str, Value)]) -> Result<i64> {
        match self {
            Self::Count { nodes } => {
                *nodes += 1;
                Ok(*nodes - 1)
            }
            Self::Build(b) => b.add_node(labels, props).map_err(ImportError::fatal),
        }
    }

    fn add_rel(&mut self, start: i64, end: i64, ty: &str, props: &[(&str, Value)]) -> Result<()> {
        match self {
            Self::Count { .. } => Ok(()),
            Self::Build(b) => b
                .add_rel(start, end, ty, props)
                .map(|_| ())
                .map_err(ImportError::fatal),
        }
    }
}

enum Draft {
    Off,
    On(TypeDraft),
}

impl Draft {
    fn keyed_label<'a>(&self, tag: &'a str) -> Option<&'a str> {
        match self {
            Self::Off => None,
            Self::On(_) => TypeDraft::keyed_label(tag),
        }
    }

    fn saw_type(&mut self, ty: &str) {
        if let Self::On(draft) = self {
            draft.saw_type(ty);
        }
    }

    fn declare(
        &mut self,
        file: &str,
        group: &FileGroup,
        columns: &[ResolvedColumn],
        shape: &Shape,
        accepted_nodes: u64,
    ) -> Result<()> {
        let Self::On(draft) = self else {
            return Ok(());
        };
        match shape {
            Shape::Node { key, .. } => {
                draft.node_group(file, &group.tag, columns, key, accepted_nodes)
            }
            Shape::Rel { start, end, .. } => {
                draft.rel_group(file, columns, &start.group, &end.group);
                Ok(())
            }
        }
    }

    fn finish(self, labels: &BTreeMap<String, u64>) -> Result<Option<String>> {
        match self {
            Self::Off => Ok(None),
            Self::On(draft) => draft.spec(labels).map(Some),
        }
    }
}

struct BoundNode<'a> {
    ep: &'a Endpoint,
    gid: u32,
    labels: &'a [usize],
}

struct BoundRel<'a> {
    start: (&'a Endpoint, u32),
    end: (&'a Endpoint, u32),
    types: &'a [usize],
}

enum BoundShape<'a> {
    Node(BoundNode<'a>),
    Rel(BoundRel<'a>),
}

enum RowErr {
    Skip,
    Fatal(ImportError),
}

impl From<ImportError> for RowErr {
    fn from(err: ImportError) -> Self {
        Self::Fatal(err)
    }
}

type RowResult<T> = std::result::Result<T, RowErr>;

/// One id index and the facts that decide whether it can be a constraint's.
struct IdIndex {
    def: IndexDef,
    /// The id groups that declared it.
    groups: BTreeSet<Option<String>>,
    /// The nodes those declarations accepted.
    nodes: u64,
    /// Whether a group also stores another column under the id's name, so
    /// the stored value is not the id.
    shadowed: bool,
}

struct Run<'a> {
    opts: &'a Options,
    sink: Sink,
    ids: FxHashMap<(u32, IdKey), i64>,
    groups: FxHashMap<Option<String>, u32>,
    report: Report,
    /// The id indexes, one per `(label, id property)`, each carrying what the
    /// uniqueness decision reads.
    id_indexes: Vec<IdIndex>,
    draft: Draft,
}

pub fn run(opts: &Options) -> Result<Report> {
    let started = Instant::now();
    if opts.nodes.is_empty() {
        return Err(ImportError::Usage(
            "no input: pass --nodes TAG=FILE[,FILE...] (and --relationships TYPE=FILE...)".into(),
        ));
    }
    let sink = if opts.check {
        Sink::Count { nodes: 0 }
    } else {
        refuse_existing(&opts.database)?;
        Sink::Build(Box::new(GraphBuilder::new().map_err(ImportError::fatal)?))
    };
    let mut run = Run {
        opts,
        sink,
        ids: FxHashMap::default(),
        groups: FxHashMap::default(),
        report: Report {
            check: opts.check,
            store: opts.database.clone(),
            ..Report::default()
        },
        id_indexes: Vec::new(),
        draft: if opts.graph_type {
            Draft::On(TypeDraft::default())
        } else {
            Draft::Off
        },
    };
    for group in &opts.nodes {
        run.group(group, Kind::Nodes)?;
    }
    for group in &opts.relationships {
        run.group(group, Kind::Rels)?;
    }
    let Run {
        sink,
        mut report,
        id_indexes,
        draft,
        ..
    } = run;
    report.graph_type = draft.finish(&report.nodes_by_label)?;
    // An id is unique per id group. An id index is the owned index of a
    // uniqueness constraint (ADR-0940) only when every node carrying its
    // label came from the one group that declared it: another group
    // sharing the label (by tag or by a per-row `:LABEL`) may hold the same
    // value, or an ordinary property of that name, so the index stays plain.
    let (unique, indexes): (Vec<IndexDef>, Vec<IndexDef>) = {
        let (unique, plain): (Vec<IdIndex>, Vec<IdIndex>) = id_indexes.into_iter().partition(|i| {
            !i.shadowed
                && i.groups.len() == 1
                && report.nodes_by_label.get(&i.def.label) == Some(&i.nodes)
        });
        (
            unique.into_iter().map(|i| i.def).collect(),
            plain.into_iter().map(|i| i.def).collect(),
        )
    };
    let spelled = |defs: &[IndexDef]| -> Vec<String> {
        defs.iter()
            .map(|i| index_schema_text(&i.label, &i.property))
            .collect()
    };
    report.constraints = spelled(&unique);
    report.indexes = report
        .constraints
        .iter()
        .cloned()
        .chain(spelled(&indexes))
        .collect();
    if let Sink::Build(builder) = sink {
        crate::store::publish(
            &opts.database,
            *builder,
            SchemaEntries { indexes, unique },
            report.graph_type.as_deref(),
        )?;
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report.peak_rss_bytes = peak_rss_bytes();
    Ok(report)
}

fn refuse_existing(path: &str) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(ImportError::Conflict(format!(
            "'{path}' already exists; import builds a new store: choose a new --database path or remove it"
        )));
    }
    Ok(())
}

impl Run<'_> {
    fn reject(&mut self, file: &str, line: u64, reason: String) -> RowErr {
        match self.opts.on_error {
            OnError::Fail => RowErr::Fatal(ImportError::validation(
                locate_line(file, line),
                format!("{reason}; fix the row or pass --on-error skip"),
            )),
            OnError::Skip => {
                self.report.reject(file, line, reason);
                RowErr::Skip
            }
        }
    }

    fn checked<T>(
        &mut self,
        file: &str,
        line: u64,
        value: std::result::Result<T, String>,
    ) -> RowResult<T> {
        value.map_err(|reason| self.reject(file, line, reason))
    }

    fn group_id(&mut self, group: Option<&str>) -> u32 {
        let next = crate::codec::to_u32(self.groups.len());
        *self.groups.entry(group.map(String::from)).or_insert(next)
    }

    fn lookup_group(&self, ep: &Endpoint, file: &str) -> Result<u32> {
        match self.groups.get(&ep.group) {
            Some(&gid) => Ok(gid),
            None => {
                let mut declared: Vec<&str> = self.groups.keys().map(group_text).collect();
                declared.sort_unstable();
                Err(ImportError::validation(
                    Location {
                        file: file.to_string(),
                        column: Some(ep.display.clone()),
                        line: None,
                    },
                    format!(
                        "no node file declares the id group '{}' (declared: {}); fix the header or the node file's :ID(group)",
                        group_text(&ep.group),
                        declared.join(", ")
                    ),
                ))
            }
        }
    }

    fn bind_shape<'s>(&mut self, shape: &'s Shape, path: &str) -> Result<BoundShape<'s>> {
        match shape {
            Shape::Node { key, labels } => {
                let gid = self.group_id(key.endpoint.group.as_deref());
                Ok(BoundShape::Node(BoundNode {
                    ep: &key.endpoint,
                    gid,
                    labels,
                }))
            }
            Shape::Rel { start, end, types } => Ok(BoundShape::Rel(BoundRel {
                start: (start, self.lookup_group(start, path)?),
                end: (end, self.lookup_group(end, path)?),
                types,
            })),
        }
    }

    fn group(&mut self, group: &FileGroup, kind: Kind) -> Result<()> {
        let files = group
            .files
            .iter()
            .map(|f| expand(f))
            .collect::<Result<Vec<_>>>()?
            .concat();
        let (mapping, files) =
            resolve_mapping(group.mapping.as_ref(), files, self.opts.null.as_deref())?;
        let mut phase = GroupPhase::Unprimed;
        let nodes_before = self.report.nodes;
        for path in &files {
            let mut input = open(path, self.opts.null.as_deref())?;
            if let Some(mapping) = &mapping {
                input.apply_mapping(mapping)?;
            }
            let Some(resolved) = phase.prime(&mut input, path, kind)? else {
                continue;
            };
            let bound = self.bind_shape(&resolved.layout.shape, path)?;
            self.stream(group, &resolved.layout.columns, &bound, path, input)?;
        }
        let GroupPhase::Resolved(ResolvedGroup {
            layout: Layout { columns, shape },
            file: layout_file,
            ..
        }) = phase
        else {
            return Err(ImportError::validation(
                locate(&group.files.join(",")),
                "no data rows found; the files hold only a header or nothing",
            ));
        };
        let accepted_nodes = self.report.nodes - nodes_before;
        if let Shape::Node { key, .. } = &shape {
            let shadowed = columns
                .iter()
                .filter(|c| {
                    c.stored_prop()
                        .is_some_and(|(n, _)| Some(n) == key.name.as_deref())
                })
                .count()
                > 1;
            self.schema_entries(group, key, accepted_nodes, shadowed);
        }
        self.draft
            .declare(layout_file, group, &columns, &shape, accepted_nodes)?;
        self.report.schema.push(GroupSchema {
            kind: kind.as_str(),
            tag: group.tag.clone(),
            files,
            columns: columns.iter().map(ResolvedColumn::schema_column).collect(),
        });
        Ok(())
    }

    fn stream(
        &mut self,
        group: &FileGroup,
        columns: &[ResolvedColumn],
        bound: &BoundShape<'_>,
        path: &str,
        mut input: Input,
    ) -> Result<()> {
        let mut count = 0u64;
        while let Some(row) = input.next_row()? {
            let step = match bound {
                BoundShape::Node(node) => self.node_row(group, columns, node, &row, path),
                BoundShape::Rel(rel) => self.rel_row(group, columns, rel, &row, path),
            };
            match step {
                Ok(()) | Err(RowErr::Skip) => {}
                Err(RowErr::Fatal(err)) => return Err(err),
            }
            count += 1;
            if self.opts.progress && count.is_multiple_of(PROGRESS_EVERY) {
                eprintln!(
                    "{}",
                    serde_json::json!({"progress": {"file": path, "rows": count}})
                );
            }
        }
        Ok(())
    }

    /// Schema entries (ADR-0724, ADR-0940): a range index on each named id
    /// property of each declared label, so id lookups are indexed from the
    /// first open; a uniqueness constraint owns it when one id group declares
    /// it (the import already rejected every duplicate id).
    fn schema_entries(&mut self, group: &FileGroup, node: &NodeKey, accepted: u64, shadowed: bool) {
        let Some(id_name) = node.name.as_deref() else {
            return;
        };
        let keyed = self.draft.keyed_label(&group.tag);
        // a tag may name a label twice: it is one label, counted once
        let mut seen = BTreeSet::new();
        for label in group_labels(&group.tag).filter(|l| Some(*l) != keyed && seen.insert(*l)) {
            let name = format!("import_{label}_{id_name}");
            let entry = match self.id_indexes.iter().position(|i| i.def.name == name) {
                Some(at) => &mut self.id_indexes[at],
                None => {
                    self.id_indexes.push(IdIndex {
                        def: IndexDef {
                            name,
                            label: label.to_string(),
                            property: id_name.to_string(),
                        },
                        groups: BTreeSet::new(),
                        nodes: 0,
                        shadowed: false,
                    });
                    self.id_indexes.last_mut().expect("just pushed")
                }
            };
            entry.groups.insert(node.endpoint.group.clone());
            entry.nodes += accepted;
            entry.shadowed |= shadowed;
        }
    }

    fn props<'c>(
        &self,
        columns: &'c [ResolvedColumn],
        row: &Row,
    ) -> std::result::Result<Vec<(&'c str, Value)>, String> {
        let mut props = Vec::with_capacity(columns.len());
        for (col, cell) in columns.iter().zip(&row.cells) {
            let Some((name, spec)) = col.stored_prop() else {
                continue;
            };
            if let Some(v) = coerce_col(col, cell, spec)? {
                props.push((name, v));
            }
        }
        Ok(props)
    }

    fn row_fits(&mut self, columns: &[ResolvedColumn], row: &Row, file: &str) -> RowResult<()> {
        if row.cells.len() == columns.len() {
            return Ok(());
        }
        let reason = format!(
            "{} fields but the header has {}",
            row.cells.len(),
            columns.len()
        );
        Err(self.reject(file, row.line, reason))
    }

    fn resolve_endpoint(
        &mut self,
        ep: &Endpoint,
        gid: u32,
        row: &Row,
        file: &str,
    ) -> RowResult<i64> {
        let key = self.checked(
            file,
            row.line,
            coerce_id(&ep.display, &row.cells[ep.idx], ep.ty, "endpoint id"),
        )?;
        let probe = (gid, key);
        match self.ids.get(&probe) {
            Some(&id) => Ok(id),
            None => Err(self.reject(
                file,
                row.line,
                col_err(
                    &ep.display,
                    format!(
                        "no node with id {} in group '{}'",
                        probe.1,
                        group_text(&ep.group)
                    ),
                ),
            )),
        }
    }

    fn node_row(
        &mut self,
        group: &FileGroup,
        columns: &[ResolvedColumn],
        node: &BoundNode<'_>,
        row: &Row,
        file: &str,
    ) -> RowResult<()> {
        self.row_fits(columns, row, file)?;
        let key = self.checked(
            file,
            row.line,
            coerce_id(&node.ep.display, &row.cells[node.ep.idx], node.ep.ty, "id"),
        )?;
        let slot = (node.gid, key);
        if self.ids.contains_key(&slot) {
            return Err(self.reject(
                file,
                row.line,
                format!("duplicate id in group '{}'", group_text(&node.ep.group)),
            ));
        }
        let props = self.checked(file, row.line, self.props(columns, row))?;
        let labels = self.checked(file, row.line, node_labels(group, node.labels, row))?;
        let node_id = self.sink.add_node(&labels, &props)?;
        self.ids.insert(slot, node_id);
        self.report.nodes += 1;
        for l in &labels {
            bump(&mut self.report.nodes_by_label, l);
        }
        Ok(())
    }

    fn rel_row(
        &mut self,
        group: &FileGroup,
        columns: &[ResolvedColumn],
        rel: &BoundRel<'_>,
        row: &Row,
        file: &str,
    ) -> RowResult<()> {
        self.row_fits(columns, row, file)?;
        let start_id = self.resolve_endpoint(rel.start.0, rel.start.1, row, file)?;
        let end_id = self.resolve_endpoint(rel.end.0, rel.end.1, row, file)?;
        let mut rel_type: &str = &group.tag;
        for &i in rel.types {
            match &row.cells[i] {
                Cell::Str(s) if !s.is_empty() => rel_type = s,
                Cell::Str(_) | Cell::Null => {}
                other => {
                    let reason = col_err(":TYPE", format!("a {} value is not text", other.kind()));
                    return Err(self.reject(file, row.line, reason));
                }
            }
        }
        if rel_type.is_empty() {
            return Err(self.reject(
                file,
                row.line,
                "no relationship type; use --relationships TYPE=FILE or a :TYPE column".into(),
            ));
        }
        let props = self.checked(file, row.line, self.props(columns, row))?;
        self.draft.saw_type(rel_type);
        self.sink.add_rel(start_id, end_id, rel_type, &props)?;
        self.report.relationships += 1;
        bump(&mut self.report.relationships_by_type, rel_type);
        Ok(())
    }
}

fn bump(counts: &mut BTreeMap<String, u64>, key: &str) {
    match counts.get_mut(key) {
        Some(n) => *n += 1,
        None => {
            counts.insert(key.to_string(), 1);
        }
    }
}

fn node_labels(
    group: &FileGroup,
    label_cols: &[usize],
    row: &Row,
) -> std::result::Result<Vec<String>, String> {
    let mut labels: Vec<String> = Vec::new();
    group_labels(&group.tag).for_each(|l| push_label(&mut labels, l));
    for &i in label_cols {
        match &row.cells[i] {
            Cell::Str(s) => s
                .split(CELL_SEPARATOR)
                .filter(|l| !l.is_empty())
                .for_each(|l| push_label(&mut labels, l)),
            Cell::Null => {}
            other => {
                return Err(col_err(
                    ":LABEL",
                    format!("a {} value is not text", other.kind()),
                ))
            }
        }
    }
    Ok(labels)
}

fn push_label(labels: &mut Vec<String>, label: &str) {
    if !labels.iter().any(|l| l == label) {
        labels.push(label.to_string());
    }
}
