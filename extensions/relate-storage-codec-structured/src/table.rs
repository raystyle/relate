//! A `data_source_tables` entry compiled into a view over files: the
//! files its glob selects, how each file reads as rows, and where each
//! column reads its cell.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use ontology_graph_spec::model::custom::CustomMap;
use ontology_graph_spec::model::source::Table as SpecTable;
use relate_codec_yaml::Syntax;
use relate_core::glob::{PathGlob, TextGlob};
use relate_core::{bare_type_name, cypher_to_value};
use relate_model::CypherValue;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::lines::{holes, invertible, parse_template, Piece, Template};
use crate::path::{parse_path, Binding, Seg, Step};

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    Csv,
    Lines,
    Json,
    Yaml,
}

/// The file extensions a table's format defaults by, which are also the
/// extensions a host offers files by.
pub(crate) const EXTENSIONS: [(&str, Format); 4] = [
    ("csv", Format::Csv),
    ("yaml", Format::Yaml),
    ("yml", Format::Yaml),
    ("json", Format::Json),
];

/// Where a CSV or line column reads its cell: a field, or the file's
/// path. A view's field is a line template's hole by index, or a CSV
/// field by its place among the table's fields; a CSV file's layout
/// resolves that place to a [`RecordField`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextCol<F = usize> {
    Field(F),
    File,
}

/// A field's index in a CSV record, as a file's header (or its absence)
/// resolves a column's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordField(pub usize);

/// A placeholder's index in a line template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hole(pub usize);

/// What a rows-path wildcard binds: a `.*` entry's name, or a `[*]` item's index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound {
    Key,
    Index,
}

/// The `n`-th wildcard of a rows path a `$key(n)` or `$index(n)` column
/// binds, and its step in the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wild {
    pub bound: Bound,
    pub n: usize,
    pub step: usize,
}

impl fmt::Display for Wild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.bound {
            Bound::Key => write!(f, "$key({})", self.n),
            Bound::Index => write!(f, "$index({})", self.n),
        }
    }
}

/// Where a document column reads its cell: a path under the row, what a
/// wildcard of the rows path binds, or the file's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DocCol {
    Path(Vec<Seg>),
    Wild(Wild),
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column<B> {
    pub name: String,
    pub binding: B,
}

pub(crate) struct LinesView {
    pub template: Template<usize>,
    pub skip: Option<TextGlob>,
    pub columns: Vec<Column<TextCol<Hole>>>,
}

pub(crate) struct DocView {
    pub syntax: Syntax,
    pub rows: Vec<Step>,
    pub columns: Vec<Column<DocCol>>,
}

pub(crate) enum View {
    Csv { columns: Vec<Column<TextCol>> },
    Lines(Arc<LinesView>),
    Doc(Arc<DocView>),
}

pub(crate) struct Table {
    pub id: String,
    pub files: PathGlob,
    pub view: View,
}

enum Columns<'a> {
    Csv(&'a [Column<TextCol>]),
    Lines(&'a [Column<TextCol<Hole>>]),
    Doc(&'a [Column<DocCol>]),
}

impl<'a> Columns<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Csv(cols) => cols.len(),
            Self::Lines(cols) => cols.len(),
            Self::Doc(cols) => cols.len(),
        }
    }

    fn name(&self, index: usize) -> &'a str {
        match self {
            Self::Csv(cols) => &cols[index].name,
            Self::Lines(cols) => &cols[index].name,
            Self::Doc(cols) => &cols[index].name,
        }
    }

    fn index(&self, name: &str) -> Option<usize> {
        match self {
            Self::Csv(cols) => cols.iter().position(|c| c.name == name),
            Self::Lines(cols) => cols.iter().position(|c| c.name == name),
            Self::Doc(cols) => cols.iter().position(|c| c.name == name),
        }
    }

    fn is_file(&self, index: usize) -> bool {
        match self {
            Self::Csv(cols) => cols[index].binding == TextCol::File,
            Self::Lines(cols) => cols[index].binding == TextCol::File,
            Self::Doc(cols) => cols[index].binding == DocCol::File,
        }
    }
}

impl View {
    fn columns(&self) -> Columns<'_> {
        match self {
            Self::Csv { columns } => Columns::Csv(columns),
            Self::Lines(view) => Columns::Lines(&view.columns),
            Self::Doc(view) => Columns::Doc(&view.columns),
        }
    }
}

impl Table {
    pub fn column_count(&self) -> usize {
        self.view.columns().len()
    }

    pub fn column_name(&self, column: usize) -> &str {
        self.view.columns().name(column)
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.view.columns().index(name)
    }

    pub fn claims(&self, path: &str) -> bool {
        self.files.matches(path)
    }

    pub fn is_file(&self, column: usize) -> bool {
        self.view.columns().is_file(column)
    }

    /// The first `$file` column: the one a new row is placed by.
    pub fn file_column(&self) -> Option<usize> {
        (0..self.column_count()).find(|&c| self.is_file(c))
    }

    /// The file a value of `$file` column `column` names; `None` when
    /// absent. A value that is no string, or names a file the table does
    /// not read, is refused.
    pub fn named_file<'v>(
        &self,
        column: usize,
        value: Option<&'v CypherValue>,
    ) -> Result<Option<&'v str>, String> {
        let name = self.column_name(column);
        match value {
            None => Ok(None),
            Some(CypherValue::Str(path)) if self.claims(path) => Ok(Some(path)),
            Some(CypherValue::Str(path)) => Err(format!(
                "column '{name}' names the file '{path}', which table '{}' does not read",
                self.id
            )),
            Some(other) => Err(format!(
                "column '{name}' reads $file and takes a path, not {}",
                bare_type_name(&cypher_to_value(other))
            )),
        }
    }

    /// The file a new row goes in before any file is read: the one its
    /// `$file` cell names, else the table's one literal file; `None` for a
    /// wildcard glob and no named file.
    pub fn placement<'a>(&'a self, named: Option<&'a str>) -> Option<&'a str> {
        named.or(self.files.literal())
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TableRelate {
    files: Option<String>,
    format: Option<Format>,
    template: Option<String>,
    skip: Option<String>,
    rows: Option<String>,
}

impl TableRelate {
    /// Refuses a view option set for a format that does not take it.
    fn check_options(&self, format: Format) -> Result<(), String> {
        let lines: &[Format] = &[Format::Lines];
        let docs: &[Format] = &[Format::Json, Format::Yaml];
        let options = [
            ("template", self.template.is_some(), lines, "lines"),
            ("skip", self.skip.is_some(), lines, "lines"),
            ("rows", self.rows.is_some(), docs, "json and yaml"),
        ];
        for (option, set, formats, label) in options {
            if set && !formats.contains(&format) {
                return Err(format!("custom.relate.{option} is for {label} tables only"));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ColumnRelate {
    path: Option<String>,
}

/// The `relate` entry of a `custom` map, in the shape `T` reads.
pub(crate) fn relate_custom<T: DeserializeOwned + Default>(
    custom: &CustomMap,
) -> Result<T, String> {
    let Some(value) = custom.get("relate") else {
        return Ok(T::default());
    };
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    T::deserialize(&value).map_err(|e| e.to_string())
}

fn format_of(files: &str) -> Result<Format, String> {
    let ext = std::path::Path::new(files)
        .extension()
        .and_then(|e| e.to_str());
    EXTENSIONS
        .iter()
        .find(|(known, _)| Some(*known) == ext)
        .map(|&(_, format)| format)
        .ok_or_else(|| {
            format!("files '{files}' name no csv, json or yaml extension; set custom.relate.format")
        })
}

fn glob(text: &str) -> Result<PathGlob, String> {
    if text.is_empty() || text.starts_with('/') {
        return Err(format!("'{text}' is not a folder-relative glob"));
    }
    Ok(PathGlob::compile(text))
}

/// A declared column: its name and its `custom.relate.path`.
struct Declared {
    name: String,
    path: Option<String>,
}

pub(crate) fn compile(id: &str, raw: &SpecTable) -> Result<Table, String> {
    let relate: TableRelate = relate_custom(&raw.custom)?;
    let files_text = relate.files.as_deref().unwrap_or(id);
    let files = glob(files_text)?;
    let format = match relate.format {
        Some(format) => format,
        None => format_of(files_text)?,
    };
    relate.check_options(format)?;
    let declared = declared(raw)?;
    let view = match format {
        Format::Csv => View::Csv {
            columns: text_columns(&declared)?,
        },
        Format::Lines => lines_view(&relate, &declared)?,
        Format::Json => doc_view(Syntax::Json, &relate, &declared)?,
        Format::Yaml => doc_view(Syntax::Yaml, &relate, &declared)?,
    };
    Ok(Table {
        id: id.to_string(),
        files,
        view,
    })
}

fn declared(raw: &SpecTable) -> Result<Vec<Declared>, String> {
    let mut out: Vec<Declared> = Vec::new();
    for column in &raw.columns {
        if out.iter().any(|c| c.name == column.name) {
            return Err(format!("column '{}' is declared twice", column.name));
        }
        let path = relate_custom::<ColumnRelate>(&column.custom)
            .map_err(|e| format!("column '{}': {e}", column.name))?
            .path;
        out.push(Declared {
            name: column.name.clone(),
            path,
        });
    }
    Ok(out)
}

fn is_file_column(column: &Declared) -> Result<bool, String> {
    match &column.path {
        None => Ok(false),
        Some(path) => match Binding::parse(path) {
            Ok(Binding::File) => Ok(true),
            Ok(_) => Err("a csv or lines column reads its own field or $file".into()),
            Err(e) => Err(e),
        },
    }
    .map_err(|e| format!("column '{}': {e}", column.name))
}

/// The CSV view's columns: a `$file` binding, or a field by its place
/// among the fields.
fn text_columns(declared: &[Declared]) -> Result<Vec<Column<TextCol>>, String> {
    let mut fields = 0;
    let mut columns = Vec::with_capacity(declared.len());
    for column in declared {
        let binding = if is_file_column(column)? {
            TextCol::File
        } else {
            let place = fields;
            fields += 1;
            TextCol::Field(place)
        };
        columns.push(Column {
            name: column.name.clone(),
            binding,
        });
    }
    Ok(columns)
}

fn lines_view(relate: &TableRelate, declared: &[Declared]) -> Result<View, String> {
    let text = relate
        .template
        .as_deref()
        .ok_or("a lines table needs custom.relate.template")?;
    let parsed = parse_template(text)?;
    if holes(&parsed).next().is_none() {
        return Err(format!("template '{text}' has no placeholder"));
    }
    if !invertible(&parsed) {
        return Err(format!(
            "template '{text}' has two placeholders with no text between them"
        ));
    }
    let (template, columns) = place_holes(parsed, declared)?;
    Ok(View::Lines(Arc::new(LinesView {
        template,
        skip: relate.skip.as_deref().map(TextGlob::compile),
        columns,
    })))
}

type LineColumns = Vec<Column<TextCol<Hole>>>;

fn place_holes(
    parsed: Template<String>,
    declared: &[Declared],
) -> Result<(Template<usize>, LineColumns), String> {
    enum HoleSlot {
        File,
        Unplaced,
        Placed(Hole),
    }

    let mut slots: Vec<HoleSlot> = declared
        .iter()
        .map(|col| {
            Ok(if is_file_column(col)? {
                HoleSlot::File
            } else {
                HoleSlot::Unplaced
            })
        })
        .collect::<Result<_, String>>()?;
    let by_name: HashMap<&str, usize> = declared
        .iter()
        .enumerate()
        .map(|(i, col)| (col.name.as_str(), i))
        .collect();
    let mut template = Vec::new();
    let mut hole_at = 0;
    for piece in parsed {
        template.push(match piece {
            Piece::Text(text) => Piece::Text(text),
            Piece::Hole(hole) => {
                let Some(&column) = by_name.get(hole.as_str()) else {
                    return Err(format!("the template places '{hole}', which is no column"));
                };
                match slots[column] {
                    HoleSlot::Unplaced => {
                        slots[column] = HoleSlot::Placed(Hole(hole_at));
                        hole_at += 1;
                    }
                    HoleSlot::Placed(_) => {
                        return Err(format!("the template places column '{hole}' twice"));
                    }
                    HoleSlot::File => {
                        return Err(format!("the template places '{hole}', which reads $file"));
                    }
                }
                Piece::Hole(column)
            }
        });
    }
    let columns = slots
        .into_iter()
        .zip(declared)
        .map(|(slot, col)| {
            let binding = match slot {
                HoleSlot::File => TextCol::File,
                HoleSlot::Placed(hole) => TextCol::Field(hole),
                HoleSlot::Unplaced => {
                    return Err(format!("column '{}' has no template placeholder", col.name));
                }
            };
            Ok(Column {
                name: col.name.clone(),
                binding,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((template, columns))
}

fn doc_view(syntax: Syntax, relate: &TableRelate, declared: &[Declared]) -> Result<View, String> {
    let rows = parse_path(relate.rows.as_deref().unwrap_or("$"), '$')?;
    let wilds: Vec<(usize, &Step)> = rows
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_wild())
        .collect();
    let columns = declared
        .iter()
        .map(|column| {
            let binding = match &column.path {
                Some(path) => Binding::parse(path),
                None => Ok(Binding::Path(vec![Step::Member(column.name.clone())])),
            };
            binding
                .and_then(|binding| doc_column(&wilds, binding))
                .map(|binding| Column {
                    name: column.name.clone(),
                    binding,
                })
                .map_err(|e| format!("column '{}': {e}", column.name))
        })
        .collect::<Result<_, _>>()?;
    Ok(View::Doc(Arc::new(DocView {
        syntax,
        rows,
        columns,
    })))
}

/// A document column's binding checked against the rows path's
/// wildcards, each with its step.
fn doc_column(wilds: &[(usize, &Step)], binding: Binding) -> Result<DocCol, String> {
    let wild = |bound, n: usize, want: &Step| {
        wilds
            .get(n)
            .filter(|(_, at)| *at == want)
            .map(|&(step, _)| DocCol::Wild(Wild { bound, n, step }))
    };
    match binding {
        Binding::Path(steps) => steps
            .iter()
            .map(Step::seg)
            .collect::<Option<_>>()
            .map(DocCol::Path)
            .ok_or_else(|| {
                "a column path selects one value; map a list as a table of its own".into()
            }),
        Binding::Key(n) => wild(Bound::Key, n, &Step::Entries)
            .ok_or_else(|| format!("$key({n}) needs wildcard {n} of the rows path to be '.*'")),
        Binding::Index(n) => wild(Bound::Index, n, &Step::Items)
            .ok_or_else(|| format!("$index({n}) needs wildcard {n} of the rows path to be '[*]'")),
        Binding::File => Ok(DocCol::File),
    }
}
