//! Shared reader and error type for optional local JSON files (the
//! provenance marker and the per-user trust store).

use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Read or JSON-decode failure for an optional local JSON file.
#[derive(Debug)]
pub(crate) enum JsonFileError {
    Unreadable {
        path: PathBuf,
        source: std::io::Error,
    },
    Invalid {
        path: PathBuf,
        source: serde_json::Error,
    },
}

impl JsonFileError {
    /// Format this failure naming the file's domain `noun` (e.g. `"provenance
    /// marker"` or `"extension trust store"`).
    pub(crate) fn display_as(&self, f: &mut fmt::Formatter<'_>, noun: &str) -> fmt::Result {
        match self {
            Self::Unreadable { path, source } => {
                write!(f, "cannot read the {noun} {}: {source}", path.display())
            }
            Self::Invalid { path, source } => {
                write!(f, "invalid {noun} {}: {source}", path.display())
            }
        }
    }
}

/// Read and JSON-decode `path`: `Ok(None)` when absent, `Err` when unreadable
/// or malformed.
pub(crate) fn read_optional_json<T: DeserializeOwned>(
    path: &Path,
) -> Result<Option<T>, JsonFileError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(JsonFileError::Unreadable {
                path: path.to_path_buf(),
                source,
            })
        }
    };
    let parsed = serde_json::from_str(&text).map_err(|source| JsonFileError::Invalid {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(Some(parsed))
}
