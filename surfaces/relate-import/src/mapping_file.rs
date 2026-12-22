//! A mapping given as a file: the two-row `MAPPING.csv` listed before the
//! Parquet files of a group, and the choice between it and an inline mapping
//! (ADR-0724). Built on [`crate::source`]; the pure model is in `mapping`.

use crate::error::{ImportError, Result};
use crate::header::Cell;
use crate::mapping::{MapEntry, Mapping};
use crate::row::locate;
use crate::source::{is_parquet_name, open};

/// A file list that is `MAPPING.csv` followed only by Parquet files: the
/// mapping file and the data files after it.
fn split_mapping_file(files: &[String]) -> Option<(&String, &[String])> {
    let (head, rest) = files.split_first()?;
    (!rest.is_empty() && !is_parquet_name(head) && rest.iter().all(|f| is_parquet_name(f)))
        .then_some((head, rest))
}

/// The group's mapping and its data files: the inline mapping (files as
/// given), a leading mapping file (read, and dropped from the list), or none.
/// Both forms together are a usage error.
pub fn resolve_mapping(
    inline: Option<&Mapping>,
    files: Vec<String>,
    null: Option<&str>,
) -> Result<(Option<Mapping>, Vec<String>)> {
    match (inline, split_mapping_file(&files)) {
        (Some(_), Some(_)) => Err(ImportError::Usage(format!(
            "'{}' carries an inline {{...}} mapping and a mapping file; use one",
            files.join(",")
        ))),
        (Some(inline), None) => Ok((Some(inline.clone()), files)),
        (None, Some((head, rest))) => Ok((Some(read_mapping(head, null)?), rest.to_vec())),
        (None, None) => Ok((None, files)),
    }
}

pub fn read_mapping(path: &str, null: Option<&str>) -> Result<Mapping> {
    let bad = |message: &str| ImportError::Validation {
        location: locate(path),
        message: message.into(),
    };
    let mut input = open(path, null)?;
    let mut row = || -> Result<Option<Vec<String>>> {
        let Some(row) = input.next_row()? else {
            return Ok(None);
        };
        row.cells
            .into_iter()
            .map(|c| match c {
                Cell::Str(s) => Ok(s.trim().to_string()),
                Cell::Null => Ok(String::new()),
                _ => Err(bad("a mapping file holds text only")),
            })
            .collect::<Result<Vec<_>>>()
            .map(Some)
    };
    let (Some(header), Some(source)) = (row()?, row()?) else {
        return Err(bad(
            "a mapping file has two rows: the header (e.g. id:ID(Tag),name) and the Parquet column each reads",
        ));
    };
    if row()?.is_some() {
        return Err(bad("a mapping file has exactly two rows; found a third"));
    }
    if header.len() != source.len() {
        return Err(bad(&format!(
            "the mapping's header row has {} fields but its column row has {}",
            header.len(),
            source.len()
        )));
    }
    let entries = header
        .into_iter()
        .zip(source)
        .map(|(header, source)| MapEntry { header, source })
        .collect();
    Mapping::new(entries).map_err(|e| bad(&e))
}
