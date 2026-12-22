//! Shared table rendering policy (plain text and Markdown) consumed by
//! [`crate::report`] and `crate::timings`.

use std::fmt::Write;

pub(crate) struct Column<R> {
    pub(crate) header: &'static str,
    pub(crate) markdown_separator: &'static str,
    pub(crate) cell: fn(&R) -> String,
}

pub(crate) fn render_text<R>(columns: &[Column<R>], rows: &[R]) -> String {
    let mut widths: Vec<usize> = columns.iter().map(|c| c.header.chars().count()).collect();
    let body: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .zip(&mut widths)
                .map(|(col, width)| {
                    let cell = (col.cell)(row);
                    *width = (*width).max(cell.chars().count());
                    cell
                })
                .collect()
        })
        .collect();
    let mut text = text_row(columns.iter().map(|c| c.header).zip(&widths));
    for cells in &body {
        text.push_str(&text_row(cells.iter().map(String::as_str).zip(&widths)));
    }
    text
}

pub(crate) fn render_markdown<R>(columns: &[Column<R>], rows: &[R]) -> String {
    let mut md = markdown_row(columns.iter().map(|c| c.header));
    md.push_str(&markdown_row(columns.iter().map(|c| c.markdown_separator)));
    for row in rows {
        let cells: Vec<String> = columns.iter().map(|c| (c.cell)(row)).collect();
        md.push_str(&markdown_row(cells.iter().map(String::as_str)));
    }
    md
}

fn text_row<'a>(cells: impl IntoIterator<Item = (&'a str, &'a usize)>) -> String {
    let mut iter = cells.into_iter().peekable();
    let mut line = String::new();
    while let Some((cell, &width)) = iter.next() {
        if iter.peek().is_some() {
            let _ = write!(line, "{cell:<width$}  ");
        } else {
            line.push_str(cell);
        }
    }
    line.push('\n');
    line
}

fn markdown_row<'a>(cells: impl IntoIterator<Item = &'a str>) -> String {
    let joined = cells.into_iter().collect::<Vec<_>>().join(" | ");
    format!("| {joined} |\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SampleRow {
        name: &'static str,
        count: usize,
    }

    const SAMPLE_COLUMNS: [Column<SampleRow>; 2] = [
        Column {
            header: "name",
            markdown_separator: "---",
            cell: |r| r.name.to_string(),
        },
        Column {
            header: "n",
            markdown_separator: "---:",
            cell: |r| r.count.to_string(),
        },
    ];

    #[test]
    fn render_text_and_markdown_share_one_column_descriptor() {
        let rows = [
            SampleRow {
                name: "café!",
                count: 100,
            },
            SampleRow {
                name: "b",
                count: 2,
            },
        ];
        assert_eq!(
            render_text(&SAMPLE_COLUMNS, &rows),
            "name   n\ncafé!  100\nb      2\n"
        );
        assert_eq!(
            render_markdown(&SAMPLE_COLUMNS, &rows),
            "| name | n |\n| --- | ---: |\n| café! | 100 |\n| b | 2 |\n"
        );
    }
}
