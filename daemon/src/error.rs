use std::fmt;

/// Failure returned to a CLI client or a JSON-RPC caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelateError {
    message: String,
    /// The engine's `storage locked` family (a writer lease held by
    /// another opener), preserved from the source error so the routing
    /// decides on a typed fact instead of string-sniffing the message.
    locked: bool,
}

impl RelateError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            locked: false,
        }
    }

    pub fn locked(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            locked: true,
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether this failure is the store's writer lease being held by
    /// another opener — the daemon handoff window the routing re-probes.
    pub fn is_locked(&self) -> bool {
        self.locked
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
