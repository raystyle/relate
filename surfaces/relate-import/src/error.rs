//! The importer's typed errors. Each variant maps to one ADR-0194 exit
//! class in the CLI: `Usage` = 2, `Validation` = 6, `Conflict` = 5,
//! `Fatal` = 1. Every message names the file, line and column where it has
//! them, and the fix.

/// Where in an input a problem sits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: Option<u64>,
    pub column: Option<String>,
}

impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.file)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        if let Some(column) = &self.column {
            write!(f, " column '{column}'")?;
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// A bad flag or argument shape (exit 2).
    #[error("{0}")]
    Usage(String),
    /// An input the importer rejects (exit 6).
    #[error("{location}: {message}")]
    Validation { location: Location, message: String },
    /// The target store already exists (exit 5).
    #[error("{0}")]
    Conflict(String),
    /// IO, storage or internal failure (exit 1).
    #[error("{0}")]
    Fatal(String),
}

pub type Result<T> = std::result::Result<T, ImportError>;

impl ImportError {
    pub fn validation(location: Location, message: impl Into<String>) -> Self {
        Self::Validation {
            location,
            message: message.into(),
        }
    }

    pub fn fatal(message: impl std::fmt::Display) -> Self {
        Self::Fatal(message.to_string())
    }
}
