//! The wording of the `LOAD CSV` source errors that more than one `csv`
//! module raises: the one over-limit message a local file and a remote body
//! share, and the remote capability's own denials (ADR-0723). One home, so the
//! local policy and the remote hook import it one way and neither imports the
//! other. Every message is generic and free of the source (ADR-0081's no-leak
//! rule); the over-limit line stays inside that rule — the cap and the
//! ceiling it names are configuration, never the source, its path, or any
//! OS text.

use relate_core::Error;

use super::LOAD_CSV_MAX_BYTES_CEILING;

/// The one wording of an over-limit source, local or remote: one cap governs
/// both. ADR-0081's refusal sentence stays the prefix; the suffix names the
/// configured cap and the ways past it (the expression-memory refusal's
/// shape, so the operator who hit the cap can act on the message alone).
pub(super) fn byte_limit_exceeded(limit: u64) -> Error {
    let cap = exact_bytes(limit);
    Error::execution(format!(
        "LOAD CSV file exceeds byte limit: the per-file cap is {cap}; split \
         the file, raise it with --load-csv-max-bytes or \
         RELATE_LOAD_CSV_MAX_BYTES (up to {} MiB), or build a new store \
         with relate import",
        LOAD_CSV_MAX_BYTES_CEILING >> 20
    ))
}

/// A cap, stated exactly: the whole-MiB form first (the default and the
/// ceiling are whole MiB), the byte count always beside it so an operator
/// can compute the split. A cap the reader must act on is never rounded —
/// which is why this is not the capacity renderer's approximate MB form.
fn exact_bytes(limit: u64) -> String {
    const MIB: u64 = 1 << 20;
    if limit.is_multiple_of(MIB) {
        format!("{} MiB ({limit} bytes)", limit / MIB)
    } else {
        format!("{limit} bytes")
    }
}

/// A local source while no CSV directory is configured: the generic
/// `LOAD CSV file unavailable` stays the prefix (the wording the specs
/// quote) and the suffix names the ways to enable local files. It states
/// configuration only — never the source, a path, or OS text — so it keeps
/// ADR-0081's no-leak rule; every other local denial stays the bare generic
/// line.
pub(super) fn local_files_not_enabled() -> Error {
    Error::execution(
        "LOAD CSV file unavailable: local files are not enabled; set a directory \
         with --load-csv-dir DIR or RELATE_LOAD_CSV_DIR",
    )
}

/// An http(s) source while no remote capability is configured.
pub(super) fn not_enabled() -> Error {
    Error::execution("LOAD CSV remote sources are not enabled")
}

pub(super) fn malformed_url() -> Error {
    Error::execution("LOAD CSV remote URL is not valid")
}

pub(super) fn credentials_refused() -> Error {
    Error::execution("LOAD CSV remote URL must not carry credentials")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal keeps ADR-0081's sentence as its prefix (the wording the
    /// ADR and the specs quote) and names the configured cap, the two
    /// raise-spellings, the ceiling, and the bulk-import alternative.
    #[test]
    fn the_refusal_keeps_its_prefix_and_names_the_cap() {
        let message = byte_limit_exceeded(8_388_608).to_string();
        assert!(
            message.starts_with("LOAD CSV file exceeds byte limit:"),
            "{message}"
        );
        assert!(
            message.contains("the per-file cap is 8 MiB (8388608 bytes)"),
            "{message}"
        );
        assert!(message.contains("--load-csv-max-bytes"), "{message}");
        assert!(message.contains("RELATE_LOAD_CSV_MAX_BYTES"), "{message}");
        assert!(message.contains("up to 64 MiB"), "{message}");
        assert!(message.contains("relate import"), "{message}");
    }

    /// The no-directory denial keeps the generic prefix and names the flag
    /// and the variable, and never a source or path.
    #[test]
    fn the_no_directory_denial_names_the_flag_and_the_variable() {
        let message = local_files_not_enabled().to_string();
        assert!(
            message.starts_with("LOAD CSV file unavailable"),
            "{message}"
        );
        assert!(message.contains("--load-csv-dir DIR"), "{message}");
        assert!(message.contains("RELATE_LOAD_CSV_DIR"), "{message}");
    }

    /// A cap that is not a whole MiB is stated in exact bytes, never
    /// rounded to a nearby MiB.
    #[test]
    fn a_non_whole_mib_cap_is_stated_in_bytes() {
        assert!(byte_limit_exceeded(20_000_000)
            .to_string()
            .contains("the per-file cap is 20000000 bytes"));
    }
}
