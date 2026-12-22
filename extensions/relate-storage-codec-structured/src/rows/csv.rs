use std::sync::Arc;

use relate_model::folder_codec::CodecError;

use super::{file_cell, Cells};
use crate::csv::{Csv, Record};
use crate::declared::Raw;
use crate::table::{Column, RecordField, Table, TextCol};

pub(crate) struct CachedCsvLayout {
    pub columns: Vec<Column<TextCol<RecordField>>>,
    csv: Arc<Csv>,
}

impl CachedCsvLayout {
    pub fn records(&self) -> &[Record] {
        match self.csv.as_ref() {
            Csv::Empty => &[],
            Csv::Table { records, .. } => records,
        }
    }

    pub fn width(&self) -> usize {
        match self.csv.as_ref() {
            Csv::Empty => self
                .columns
                .iter()
                .filter(|c| matches!(c.binding, TextCol::Field(_)))
                .count(),
            Csv::Table { header, .. } => header.fields.len(),
        }
    }

    pub fn pending_header(&self) -> Option<Vec<&str>> {
        match self.csv.as_ref() {
            Csv::Empty => Some(
                self.columns
                    .iter()
                    .filter(|c| matches!(c.binding, TextCol::Field(_)))
                    .map(|c| c.name.as_str())
                    .collect(),
            ),
            Csv::Table { .. } => None,
        }
    }

    pub fn csv(&self) -> &Csv {
        &self.csv
    }
}

pub(super) fn read_csv(
    path: &str,
    csv: Arc<Csv>,
    table: &Table,
    columns: &[Column<TextCol>],
) -> Result<(CachedCsvLayout, Vec<Cells>), CodecError> {
    let resolved = resolve_layout(path, csv, table, columns)?;
    let cells = resolved
        .records()
        .iter()
        .map(|record| {
            resolved
                .columns
                .iter()
                .map(|column| match column.binding {
                    TextCol::Field(RecordField(i)) => {
                        let field = &record.fields[i];
                        (field.quoted || !field.value.is_empty())
                            .then(|| Raw::Text(field.value.clone()))
                    }
                    TextCol::File => file_cell(path),
                })
                .collect()
        })
        .collect();
    Ok((resolved, cells))
}

fn resolve_layout(
    path: &str,
    csv: Arc<Csv>,
    table: &Table,
    columns: &[Column<TextCol>],
) -> Result<CachedCsvLayout, CodecError> {
    let existing = match csv.as_ref() {
        Csv::Empty => None,
        Csv::Table { header, .. } => Some(header.fields.as_slice()),
    };
    let mut resolved = Vec::with_capacity(columns.len());
    for column in columns {
        let binding = match column.binding {
            TextCol::File => TextCol::File,
            TextCol::Field(place) => match existing {
                None => TextCol::Field(RecordField(place)),
                Some(fields) => {
                    let mut at = fields
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| f.value == column.name);
                    match (at.next(), at.next()) {
                        (Some((i, _)), None) => TextCol::Field(RecordField(i)),
                        (None, _) => {
                            return Err(CodecError::malformed(format!(
                                "{path}: the header has no column '{}' (table '{}')",
                                column.name, table.id
                            )));
                        }
                        (Some(_), Some(_)) => {
                            return Err(CodecError::malformed(format!(
                                "{path}: the header names column '{}' twice",
                                column.name
                            )));
                        }
                    }
                }
            },
        };
        resolved.push(Column {
            name: column.name.clone(),
            binding,
        });
    }
    Ok(CachedCsvLayout {
        columns: resolved,
        csv,
    })
}

#[cfg(test)]
mod tests {
    use relate_core::glob::PathGlob;

    use super::*;
    use crate::csv::scan;
    use crate::table::View;

    fn csv_table(columns: Vec<Column<TextCol>>) -> Table {
        Table {
            id: "items".into(),
            files: PathGlob::compile("*.csv"),
            view: View::Csv { columns },
        }
    }

    #[test]
    fn layout_builds_empty_and_table_states_and_rejects_bad_headers() {
        let cols = vec![
            Column {
                name: "id".into(),
                binding: TextCol::Field(0),
            },
            Column {
                name: "file".into(),
                binding: TextCol::File,
            },
            Column {
                name: "name".into(),
                binding: TextCol::Field(1),
            },
        ];
        let table = csv_table(cols.clone());

        let empty_csv = Arc::new(scan("a.csv", "").unwrap());
        let empty_layout = resolve_layout("a.csv", empty_csv, &table, &cols).unwrap();
        let empty_bindings: Vec<_> = empty_layout.columns.iter().map(|c| c.binding).collect();
        assert_eq!(
            empty_bindings,
            vec![
                TextCol::Field(RecordField(0)),
                TextCol::File,
                TextCol::Field(RecordField(1)),
            ]
        );
        assert!(empty_layout.records().is_empty());
        assert_eq!(empty_layout.width(), 2);
        assert_eq!(empty_layout.pending_header(), Some(vec!["id", "name"]));

        let table_csv = Arc::new(scan("b.csv", "name,extra,id\nAda,x,1\n").unwrap());
        let table_layout = resolve_layout("b.csv", table_csv, &table, &cols).unwrap();
        assert_eq!(table_layout.records().len(), 1);
        assert_eq!(table_layout.width(), 3);
        assert!(table_layout.pending_header().is_none());
        let table_bindings: Vec<_> = table_layout.columns.iter().map(|c| c.binding).collect();
        assert_eq!(
            table_bindings,
            vec![
                TextCol::Field(RecordField(2)),
                TextCol::File,
                TextCol::Field(RecordField(0)),
            ]
        );

        let missing_csv = Arc::new(scan("c.csv", "id\n1\n").unwrap());
        let err = resolve_layout("c.csv", missing_csv, &table, &cols)
            .err()
            .unwrap();
        assert!(err.message.contains("has no column 'name'"), "{err}");

        let dup_csv = Arc::new(scan("d.csv", "id,name,name\n1,a,b\n").unwrap());
        let err = resolve_layout("d.csv", dup_csv, &table, &cols)
            .err()
            .unwrap();
        assert!(err.message.contains("names column 'name' twice"), "{err}");
    }
}
