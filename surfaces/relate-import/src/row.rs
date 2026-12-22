//! What every input reader yields and how a file is named in an error: the
//! leaf the readers (CSV, Parquet), the mapping reader and the run share.

use crate::error::Location;
use crate::header::Cell;

pub struct Row {
    pub line: u64,
    pub cells: Vec<Cell>,
}

pub fn locate(name: &str) -> Location {
    Location {
        file: name.to_string(),
        ..Location::default()
    }
}

pub fn locate_line(name: &str, line: u64) -> Location {
    Location {
        file: name.to_string(),
        line: Some(line),
        column: None,
    }
}
