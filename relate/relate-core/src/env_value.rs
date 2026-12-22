//! The one triage every environment value variable shares: unset, empty and
//! whitespace-only are absent; anything else is a present value; a value
//! that is not valid UTF-8 is a typed refusal the caller words with its own
//! variable name and error kind. The policy lives here, below the engine
//! facade and the storage layer, so no crate keeps a mirrored copy. Pure in
//! the raw result, so tests never touch the process environment.

use std::ffi::OsStr;

/// A set environment value that is not valid UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvValueNotUtf8;

/// Triage one already-read environment value: `Ok(None)` for unset, empty
/// and whitespace-only, `Ok(Some(value))` for a present value (untrimmed),
/// [`EnvValueNotUtf8`] for a value that is not valid UTF-8.
pub fn present_env_value(
    raw: Result<String, std::env::VarError>,
) -> Result<Option<String>, EnvValueNotUtf8> {
    match raw {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(EnvValueNotUtf8),
        Ok(value) if is_blank_env_value(OsStr::new(&value)) => Ok(None),
        Ok(value) => Ok(Some(value)),
    }
}

/// Whether a raw value is the blank (absent) spelling: empty or only
/// whitespace. The one blank test, shared with variables whose value is a
/// path and so is read as an `OsStr` (a non-UTF-8 path stays valid).
pub fn is_blank_env_value(value: &OsStr) -> bool {
    value.to_string_lossy().trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env::VarError;

    #[test]
    fn unset_empty_and_whitespace_are_absent() {
        for raw in [
            Err(VarError::NotPresent),
            Ok(String::new()),
            Ok(" \t".into()),
        ] {
            assert_eq!(present_env_value(raw), Ok(None));
        }
    }

    #[test]
    fn a_value_is_kept_untrimmed_and_non_utf8_is_refused() {
        assert_eq!(present_env_value(Ok(" 7 ".into())), Ok(Some(" 7 ".into())));
        assert_eq!(
            present_env_value(Err(VarError::NotUnicode("x".into()))),
            Err(EnvValueNotUtf8)
        );
    }

    #[test]
    fn blank_is_the_one_test_for_os_values() {
        assert!(is_blank_env_value(OsStr::new("  ")));
        assert!(!is_blank_env_value(OsStr::new("/data")));
    }
}
