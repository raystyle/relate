use std::fmt;

/// Failure returned to a CLI client or a JSON-RPC caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelateError {
    message: String,
}

impl RelateError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for RelateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RelateError {}

impl From<std::io::Error> for RelateError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<serde_json::Error> for RelateError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(error.to_string())
    }
}
