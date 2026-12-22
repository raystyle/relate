use crate::error::{ImportError, Result};
use crate::header::{looks_like_header, Cell};
use crate::layout::{Kind, Layout, Sample};
use crate::row::{locate, locate_line, Row};
use crate::source::{Head, Input};

const SAMPLE_ROWS: usize = 1000;

pub(super) struct ResolvedGroup<'a> {
    pub(super) header: Option<Vec<String>>,
    pub(super) layout: Layout,
    pub(super) file: &'a str,
}

pub(super) enum GroupPhase<'a> {
    Unprimed,
    HeaderOnly(Vec<String>),
    Resolved(ResolvedGroup<'a>),
}

fn check_parquet_header(expected: &[String], actual: &[String], path: &str) -> Result<()> {
    if expected != actual {
        return Err(ImportError::validation(
            locate(path),
            format!("columns {actual:?} differ from the group's first file {expected:?}"),
        ));
    }
    Ok(())
}

fn row_fields(row: &Row) -> Vec<String> {
    row.cells
        .iter()
        .map(|c| match c {
            Cell::Str(s) => s.clone(),
            _ => String::new(),
        })
        .collect()
}

fn check_csv_header(expected: &[String], first: &Row, path: &str) -> Result<bool> {
    let fields = row_fields(first);
    if expected == fields {
        return Ok(true);
    }
    if looks_like_header(&fields) {
        return Err(ImportError::validation(
            locate_line(path, first.line),
            format!("this file's header {fields:?} differs from the group's {expected:?}"),
        ));
    }
    Ok(false)
}

fn check_expected_head(expected: &[String], input: &mut Input, path: &str) -> Result<bool> {
    match input.peek_head()? {
        Head::Parquet(names) => {
            check_parquet_header(expected, &names, path)?;
            Ok(true)
        }
        Head::Csv(Some(row)) => {
            if check_csv_header(expected, row, path)? {
                input.drop_front();
            }
            Ok(false)
        }
        Head::Csv(None) => Ok(false),
    }
}

impl<'a> GroupPhase<'a> {
    fn as_resolved(&self) -> Option<&ResolvedGroup<'a>> {
        match self {
            Self::Resolved(resolved) => Some(resolved),
            Self::Unprimed | Self::HeaderOnly(_) => None,
        }
    }

    pub(super) fn prime(
        &mut self,
        input: &mut Input,
        path: &'a str,
        kind: Kind,
    ) -> Result<Option<&ResolvedGroup<'a>>> {
        let (header, is_parquet) = match self {
            Self::Resolved(resolved) => {
                match &resolved.header {
                    Some(h) => {
                        check_expected_head(h, input, path)?;
                    }
                    None => {
                        if let Head::Parquet(names) = input.peek_head()? {
                            resolved.header = Some(names);
                        }
                    }
                }
                return Ok(Some(resolved));
            }
            Self::Unprimed => match input.peek_head()? {
                Head::Parquet(names) => (Some(names), true),
                Head::Csv(Some(row)) => {
                    let fields = row_fields(row);
                    if looks_like_header(&fields) {
                        input.drop_front();
                        (Some(fields), false)
                    } else {
                        (None, false)
                    }
                }
                Head::Csv(None) => (None, false),
            },
            Self::HeaderOnly(h) => {
                let is_parquet = check_expected_head(h, input, path)?;
                (Some(std::mem::take(h)), is_parquet)
            }
        };

        let rows = input.sample_lookahead(SAMPLE_ROWS)?;
        if rows.is_empty() {
            *self = match header {
                Some(h) => Self::HeaderOnly(h),
                None => Self::Unprimed,
            };
            return Ok(None);
        }
        let sample = if is_parquet {
            Sample::Typed(rows)
        } else {
            Sample::Text(rows)
        };
        let layout = Layout::resolve(header.as_deref(), sample, kind, path)?;
        *self = Self::Resolved(ResolvedGroup {
            header,
            layout,
            file: path,
        });
        Ok(self.as_resolved())
    }
}

#[cfg(test)]
mod tests;
