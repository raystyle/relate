use std::cell::OnceCell;
use std::sync::{Arc, OnceLock};

use indexmap::IndexMap;
use relate_codec_yaml::{Node, Syntax};
use relate_model::folder_codec::{CodecError, FolderFile};
use relate_model::CypherValue;

use super::csv::{read_csv, CachedCsvLayout};
use super::{doc_rows_from_node, line_cells, Cells};
use crate::csv::{self, Csv};
use crate::keys::{doc_key, text_key, KeyValue};
use crate::lines::{self, Line};
use crate::mapping::{Mapping, Prop};
use crate::path::Seg;
use crate::table::{Column, DocView, LinesView, Table, TextCol, View};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileIndex(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SourceIndex(pub usize);

pub(crate) type Props = IndexMap<String, CypherValue>;

pub(crate) struct CachedElement {
    pub map: usize,
    pub local_row: usize,
    pub key: String,
    pub values: Vec<KeyValue>,
    pub props: Props,
}

#[derive(Debug)]
pub(crate) struct LineIndex {
    newlines: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let newlines = text
            .bytes()
            .enumerate()
            .filter_map(|(i, b)| (b == b'\n').then_some(i))
            .collect();
        Self { newlines }
    }

    pub fn line_at(&self, pos: usize) -> usize {
        self.newlines.partition_point(|&nl| nl < pos) + 1
    }

    pub fn locate(&self, path: &str, pos: usize) -> String {
        format!("{path}:{}", self.line_at(pos))
    }
}

pub(crate) struct Doc {
    pub syntax: Syntax,
    pub node: Node,
}

pub(crate) enum CachedKind {
    Csv(CachedCsvLayout),
    Lines {
        view: Arc<LinesView>,
        lines: Vec<Line>,
    },
    Doc {
        view: Arc<DocView>,
        segs: Vec<Vec<Seg>>,
    },
}

pub(crate) struct CachedTable {
    pub table: usize,
    pub kind: CachedKind,
    pub cells: Vec<Cells>,
    pub elements: Vec<CachedElement>,
}

pub(crate) struct CachedFile {
    pub path: String,
    pub text: String,
    pub tables: Vec<CachedTable>,
    line_index: OnceLock<LineIndex>,
}

impl CachedFile {
    pub fn build(path: &str, text: String, mapping: &Mapping) -> Result<Self, CodecError> {
        let mut csv: Option<Arc<Csv>> = None;
        let mut doc_node: Option<Node> = None;
        let line_index: OnceLock<LineIndex> = OnceLock::new();
        let ctx = BuildCtx {
            path,
            text: &text,
            mapping,
            line_index: &line_index,
        };
        let mut tables = Vec::new();
        for (t, table) in mapping.tables.iter().enumerate() {
            if !table.claims(path) {
                continue;
            }
            let node_map = mapping.node_map_of_table[t];
            let (kind, cells, elements) = match &table.view {
                View::Csv { columns } => build_csv(&ctx, table, columns, node_map, &mut csv)?,
                View::Lines(view) => build_lines(&ctx, view, node_map)?,
                View::Doc(view) => build_doc(&ctx, table, view, node_map, &mut doc_node)?,
            };
            tables.push(CachedTable {
                table: t,
                kind,
                cells,
                elements,
            });
        }
        Ok(Self {
            path: path.to_string(),
            text,
            tables,
            line_index,
        })
    }

    pub fn at(&self, pos: usize) -> String {
        locate_in(&self.line_index, &self.path, &self.text, pos)
    }
}

fn locate_in(line_index: &OnceLock<LineIndex>, path: &str, text: &str, pos: usize) -> String {
    line_index
        .get_or_init(|| LineIndex::new(text))
        .locate(path, pos)
}

struct BuildCtx<'a> {
    path: &'a str,
    text: &'a str,
    mapping: &'a Mapping,
    line_index: &'a OnceLock<LineIndex>,
}

impl BuildCtx<'_> {
    fn locate(&self, pos: usize) -> String {
        locate_in(self.line_index, self.path, self.text, pos)
    }
}

fn parsed_once<T>(
    slot: &mut Option<T>,
    parse: impl FnOnce() -> Result<T, CodecError>,
) -> Result<&T, CodecError> {
    if slot.is_none() {
        *slot = Some(parse()?);
    }
    Ok(slot.as_ref().expect("slot initialized above"))
}

fn elements_for(
    mapping: &Mapping,
    node_map: Option<usize>,
    cells: &[Cells],
    place: impl Fn(usize) -> String,
    key_of: impl Fn(usize, &[KeyValue]) -> String,
) -> Result<Vec<CachedElement>, CodecError> {
    match node_map {
        Some(m) => decode_table_elements(mapping, m, cells, place, key_of),
        None => Ok(Vec::new()),
    }
}

fn build_csv(
    ctx: &BuildCtx<'_>,
    table: &Table,
    columns: &[Column<TextCol>],
    node_map: Option<usize>,
    csv: &mut Option<Arc<Csv>>,
) -> Result<(CachedKind, Vec<Cells>, Vec<CachedElement>), CodecError> {
    let parsed = Arc::clone(parsed_once(csv, || {
        csv::scan(ctx.path, ctx.text).map(Arc::new)
    })?);
    let (layout, cells) = read_csv(ctx.path, parsed, table, columns)?;
    let elements = elements_for(
        ctx.mapping,
        node_map,
        &cells,
        |i| ctx.locate(layout.records()[i].span.start),
        |_, values| text_key(ctx.path, values),
    )?;
    Ok((CachedKind::Csv(layout), cells, elements))
}

fn build_lines(
    ctx: &BuildCtx<'_>,
    view: &Arc<LinesView>,
    node_map: Option<usize>,
) -> Result<(CachedKind, Vec<Cells>, Vec<CachedElement>), CodecError> {
    let lines = lines::scan(ctx.text, &view.template, view.skip.as_ref());
    let cells: Vec<Cells> = lines
        .iter()
        .map(|line| line_cells(ctx.path, ctx.text, line, &view.columns))
        .collect();
    let elements = elements_for(
        ctx.mapping,
        node_map,
        &cells,
        |i| ctx.locate(lines[i].span.start),
        |_, values| text_key(ctx.path, values),
    )?;
    Ok((
        CachedKind::Lines {
            view: Arc::clone(view),
            lines,
        },
        cells,
        elements,
    ))
}

fn build_doc(
    ctx: &BuildCtx<'_>,
    table: &Table,
    view: &Arc<DocView>,
    node_map: Option<usize>,
    doc_node: &mut Option<Node>,
) -> Result<(CachedKind, Vec<Cells>, Vec<CachedElement>), CodecError> {
    let node = parsed_once(doc_node, || relate_codec_yaml::parse(ctx.path, ctx.text))?;
    let (segs, cells) = doc_rows_from_node(ctx.path, node, table, &view.rows, &view.columns)?;
    let elements = elements_for(
        ctx.mapping,
        node_map,
        &cells,
        |i| doc_key(ctx.path, &view.rows, &segs[i]),
        |i, _| doc_key(ctx.path, &view.rows, &segs[i]),
    )?;
    Ok((
        CachedKind::Doc {
            view: Arc::clone(view),
            segs,
        },
        cells,
        elements,
    ))
}

pub(crate) fn decode_row_props(
    cells: &Cells,
    mapped: &[Prop],
    table: &Table,
    owner: &str,
    place: impl Fn() -> String,
) -> Result<Props, CodecError> {
    let mut props = Props::with_capacity(mapped.len());
    for prop in mapped {
        let Some(raw) = &cells[prop.column] else {
            continue;
        };
        let value = prop.declared.read(raw).map_err(|misfit| {
            let item = misfit.item.map_or(String::new(), |i| format!(", item {i}"));
            CodecError::malformed(format!(
                "{}: property '{}' of {owner} (column '{}'{item}) {}",
                place(),
                prop.name,
                table.column_name(prop.column),
                misfit.detail
            ))
        })?;
        props.insert(prop.name.clone(), value);
    }
    Ok(props)
}

fn decode_table_elements(
    mapping: &Mapping,
    m: usize,
    rows_cells: &[Cells],
    place: impl Fn(usize) -> String,
    key_of: impl Fn(usize, &[KeyValue]) -> String,
) -> Result<Vec<CachedElement>, CodecError> {
    let map = &mapping.nodes[m];
    let table = &mapping.tables[map.table];
    let owner = format!(":{}", map.label);
    let mut out = Vec::with_capacity(rows_cells.len());
    for (local_row, cells) in rows_cells.iter().enumerate() {
        let at = || place(local_row);
        let props = decode_row_props(cells, &map.props, table, &owner, at)?;
        let values = map
            .key
            .iter()
            .map(|k| {
                let name = &map.props[k.prop].name;
                let value = props.get(name).ok_or_else(|| {
                    CodecError::malformed(format!(
                        "{}: key property '{name}' of {owner} has no value",
                        at()
                    ))
                })?;
                k.kind.value(value).ok_or_else(|| {
                    CodecError::malformed(format!(
                        "{}: key property '{name}' of {owner} holds no {}",
                        at(),
                        k.kind.token()
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let key = key_of(local_row, &values);
        out.push(CachedElement {
            map: m,
            local_row,
            key,
            values,
            props,
        });
    }
    Ok(out)
}

pub(crate) struct Source {
    pub file: FileIndex,
    pub cached: Arc<CachedFile>,
    pub doc_syntax: Option<Syntax>,
    doc: OnceCell<Doc>,
}

impl Source {
    pub fn from_cached(
        file: FileIndex,
        cached: Arc<CachedFile>,
        doc_syntax: Option<Syntax>,
    ) -> Self {
        Self {
            file,
            cached,
            doc_syntax,
            doc: OnceCell::new(),
        }
    }

    pub fn path(&self) -> &str {
        &self.cached.path
    }

    pub fn text(&self) -> &str {
        &self.cached.text
    }

    pub fn doc(&self, syntax: Syntax) -> Result<&Doc, CodecError> {
        if let Some(held) = self.doc_syntax {
            if held != syntax {
                return Err(syntax_conflict(self.path(), held, syntax));
            }
        }
        if let Some(doc) = self.doc.get() {
            if doc.syntax != syntax {
                return Err(syntax_conflict(self.path(), doc.syntax, syntax));
            }
            return Ok(doc);
        }
        let doc = Doc {
            syntax,
            node: relate_codec_yaml::parse(self.path(), self.text())?,
        };
        Ok(self.doc.get_or_init(|| doc))
    }

    pub fn at(&self, pos: usize) -> String {
        self.cached.at(pos)
    }
}

pub(crate) struct ClaimedFile<'f> {
    pub index: FileIndex,
    pub file: &'f FolderFile,
    pub doc_syntax: Option<Syntax>,
}

pub(crate) fn merge_doc_syntax(
    path: &str,
    current: &mut Option<Syntax>,
    next: Syntax,
) -> Result<(), CodecError> {
    match *current {
        None => {
            *current = Some(next);
            Ok(())
        }
        Some(held) if held == next => Ok(()),
        Some(held) => Err(syntax_conflict(path, held, next)),
    }
}

pub(crate) fn claimed_files<'f>(
    files: &'f [FolderFile],
    mapping: &Mapping,
) -> Result<Vec<ClaimedFile<'f>>, CodecError> {
    let mut claimed = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let path = &file.path;
        let mut matched = false;
        let mut doc_syntax = None;
        for table in mapping.tables.iter().filter(|t| t.claims(path)) {
            matched = true;
            if let View::Doc(view) = &table.view {
                merge_doc_syntax(path, &mut doc_syntax, view.syntax)?;
            }
        }
        if matched {
            claimed.push(ClaimedFile {
                index: FileIndex(index),
                file,
                doc_syntax,
            });
        }
    }
    Ok(claimed)
}

fn syntax_conflict(path: &str, held: Syntax, next: Syntax) -> CodecError {
    CodecError::malformed(format!(
        "{path}: one table reads it as {} and another as {}",
        syntax_name(held),
        syntax_name(next)
    ))
}

fn syntax_name(syntax: Syntax) -> &'static str {
    match syntax {
        Syntax::Json => "JSON",
        Syntax::Yaml => "YAML",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv::locate;

    #[test]
    fn line_index_matches_linear_locate_at_every_byte() {
        for text in [
            "",
            "abc",
            "\n",
            "a\nb\n",
            "\u{feff}id,name\r\n1,Ada\r\n2,Bob",
        ] {
            let index = LineIndex::new(text);
            for pos in 0..=text.len() {
                if text.is_char_boundary(pos) {
                    assert_eq!(index.locate("f.csv", pos), locate("f.csv", text, pos));
                }
            }
        }
    }
}
