mod csv;
mod source;

use std::ops::Range;

use relate_codec_yaml::{Node, Syntax};
use relate_model::folder_codec::CodecError;
use relate_model::CypherValue;

pub(crate) use self::csv::CachedCsvLayout;
pub(crate) use self::source::{
    claimed_files, decode_row_props, merge_doc_syntax, CachedElement, CachedFile, CachedKind,
    CachedTable, Doc, FileIndex, Props, Source, SourceIndex,
};
use crate::declared::Raw;
use crate::keys::doc_key;
use crate::lines::{Line, Template};
use crate::path::{descend, select, spell_segs, Located, Seg, Step};
use crate::table::{Column, DocCol, Hole, Table, TextCol};

pub(crate) type Cells = Vec<Option<Raw>>;

pub(crate) enum TextKind<'a> {
    Csv {
        layout: &'a CachedCsvLayout,
    },
    Lines {
        template: &'a Template<usize>,
        columns: &'a [Column<TextCol<Hole>>],
        lines: &'a [Line],
    },
}

pub(crate) struct DocGroup<'a> {
    pub syntax: Syntax,
    pub rows: &'a [Step],
    pub columns: &'a [Column<DocCol>],
    pub segs: &'a [Vec<Seg>],
}

pub(crate) enum Kind<'a> {
    Text(TextKind<'a>),
    Doc(DocGroup<'a>),
}

impl Kind<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Text(TextKind::Csv { layout }) => layout.records().len(),
            Self::Text(TextKind::Lines { lines, .. }) => lines.len(),
            Self::Doc(group) => group.segs.len(),
        }
    }
}

pub(crate) struct Group<'a> {
    pub table: usize,
    pub source: SourceIndex,
    pub first: usize,
    pub kind: Kind<'a>,
}

impl<'a> Group<'a> {
    pub fn from_cached(
        source: SourceIndex,
        t: usize,
        cached: &'a CachedTable,
        first: usize,
    ) -> Self {
        let kind = match &cached.kind {
            CachedKind::Csv(layout) => Kind::Text(TextKind::Csv { layout }),
            CachedKind::Lines { view, lines } => Kind::Text(TextKind::Lines {
                template: &view.template,
                columns: &view.columns,
                lines,
            }),
            CachedKind::Doc { view, segs } => Kind::Doc(DocGroup {
                syntax: view.syntax,
                rows: &view.rows,
                columns: &view.columns,
                segs,
            }),
        };
        Self {
            table: t,
            source,
            first,
            kind,
        }
    }

    pub fn doc_segs(&self, r: usize) -> Option<&[Seg]> {
        let Kind::Doc(group) = &self.kind else {
            return None;
        };
        let idx = r.checked_sub(self.first)?;
        group.segs.get(idx).map(Vec::as_slice)
    }

    pub fn rows(&self) -> Range<usize> {
        self.first..self.first + self.kind.len()
    }

    pub fn place(&self, r: usize, sources: &[Source]) -> String {
        let source = &sources[self.source.0];
        let i = r - self.first;
        match &self.kind {
            Kind::Text(TextKind::Csv { layout }) => source.at(layout.records()[i].span.start),
            Kind::Text(TextKind::Lines { lines, .. }) => source.at(lines[i].span.start),
            Kind::Doc(group) => doc_key(source.path(), group.rows, &group.segs[i]),
        }
    }
}

pub(super) fn file_cell(path: &str) -> Option<Raw> {
    Some(Raw::Text(path.to_string()))
}

pub(super) fn line_cells(
    path: &str,
    text: &str,
    line: &Line,
    columns: &[Column<TextCol<Hole>>],
) -> Cells {
    columns
        .iter()
        .map(|column| match column.binding {
            TextCol::Field(Hole(hole)) => {
                let slice = &text[line.holes[hole].clone()];
                (!slice.is_empty()).then(|| Raw::Text(slice.to_string()))
            }
            TextCol::File => file_cell(path),
        })
        .collect()
}

pub(super) fn doc_rows_from_node(
    path: &str,
    doc_node: &Node,
    table: &Table,
    rows: &[Step],
    columns: &[Column<DocCol>],
) -> Result<(Vec<Vec<Seg>>, Vec<Cells>), CodecError> {
    let fail = |at: String, detail: String| CodecError::malformed(format!("{at}: {detail}"));
    let nodes =
        select(doc_node, rows).map_err(|e| fail(format!("{path} (table '{}')", table.id), e))?;
    let mut segs_out = Vec::with_capacity(nodes.len());
    let mut cells_out = Vec::with_capacity(nodes.len());
    for located in nodes {
        let mut cells = Vec::with_capacity(columns.len());
        for column in columns {
            cells.push(match &column.binding {
                DocCol::Path(segs) => cell(&located, segs).map_err(|e| {
                    let key = doc_key(path, rows, &located.segs);
                    let at = format!("{key}{}", &spell_segs('@', segs)[1..]);
                    fail(at, format!("column '{}' {e}", column.name))
                })?,
                DocCol::Wild(wild) => Some(bound(&located.segs[wild.step])),
                DocCol::File => file_cell(path),
            });
        }
        segs_out.push(located.segs);
        cells_out.push(cells);
    }
    Ok((segs_out, cells_out))
}

fn bound(seg: &Seg) -> Raw {
    match seg {
        Seg::Member(name) => Raw::Text(name.clone()),
        Seg::Item(i) => Raw::Value(CypherValue::Int(
            i64::try_from(*i).expect("an item index fits an INTEGER"),
        )),
    }
}

fn cell(row: &Located, segs: &[Seg]) -> Result<Option<Raw>, String> {
    let Some(node) = descend(row.node, segs) else {
        return Ok(None);
    };
    let Some(items) = node.items() else {
        return Ok(scalar(node)?.map(Raw::Value));
    };
    let items = items
        .map(|item| scalar(item)?.ok_or_else(|| "holds a list with a null".to_string()))
        .collect::<Result<_, _>>()?;
    Ok(Some(Raw::Value(CypherValue::List(items))))
}

fn scalar(node: &Node) -> Result<Option<CypherValue>, String> {
    match node.typed() {
        Some(CypherValue::Null) => Ok(None),
        Some(value) => Ok(Some(value)),
        None if node.items().is_some() => Err("holds a nested list".into()),
        None => Err("holds a mapping".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_segs_returns_none_for_text_groups_and_out_of_range_rows() {
        let segs = vec![vec![Seg::Member("a".into())], vec![Seg::Item(1)]];
        let doc_group = Group {
            table: 0,
            source: SourceIndex(0),
            first: 5,
            kind: Kind::Doc(DocGroup {
                syntax: Syntax::Yaml,
                rows: &[],
                columns: &[],
                segs: &segs,
            }),
        };
        assert_eq!(doc_group.doc_segs(4), None);
        assert_eq!(doc_group.doc_segs(5), Some(segs[0].as_slice()));
        assert_eq!(doc_group.doc_segs(6), Some(segs[1].as_slice()));
        assert_eq!(doc_group.doc_segs(7), None);

        let template = Template::new();
        let text_group = Group {
            table: 0,
            source: SourceIndex(0),
            first: 0,
            kind: Kind::Text(TextKind::Lines {
                template: &template,
                columns: &[],
                lines: &[],
            }),
        };
        assert_eq!(text_group.doc_segs(0), None);
    }
}
