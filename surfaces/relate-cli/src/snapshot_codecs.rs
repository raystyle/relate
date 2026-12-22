//! The built-in snapshot-codec vocabulary (ADR-0163, ADR-0834 §2): the
//! codec-name parse and the accepted-name list every help row and
//! usage-error text renders — one owner below both the argv grammar
//! (`flags`, `serve_args`) and the extension registry, so the vocabulary
//! cannot drift between them. The names a codec extension's format may
//! never claim are the storage vocabulary's own
//! (`relate::SnapshotCodecKind::builtin_named`).

/// Parse one built-in snapshot codec name. An uncompiled choice parses
/// here and fails closed at open (ADR-0105), like every codec spelling.
/// The flag's one vocabulary owns its unknown-value error: the expected
/// list is what this build's [`codec_names`] renders — never the codec
/// parser's narrower set.
pub(crate) fn parse(value: &str) -> Result<relate::SnapshotCodecKind, relate::Error> {
    value
        .parse::<relate::SnapshotCodecKind>()
        .map_err(|_| relate::Error::storage(unknown_format(value)))
}

/// The flag's unknown-value text without the extension system: the
/// built-in names this build renders ([`codec_names`]).
fn unknown_format(value: &str) -> String {
    format!(
        "unknown snapshot format '{value}' (expected {})",
        codec_names(" or ")
    )
}

/// The flag's unknown-value text with the extension system: the built-in
/// names this build renders ([`codec_names`]), then the installed codecs'
/// `formats` — or that none is installed.
#[cfg(feature = "extensions")]
pub(crate) fn unknown_installed_format(value: &str, formats: &[&str]) -> String {
    let builtin = codec_names(" or ");
    match formats {
        [] => format!(
            "unknown snapshot format '{value}' (expected {builtin}, or the format of an installed \
             codec extension; none is installed)"
        ),
        formats => format!(
            "unknown snapshot format '{value}' (expected {builtin}, or an installed codec \
             format: {})",
            formats.join(", ")
        ),
    }
}

/// The compiled-codec names, joined by `separator` — the one name
/// derivation the clone page's codec list, the `--snapshot-format` and
/// `--to-snapshot-format` help rows and their "requires" texts share.
pub(crate) fn codec_names(separator: &str) -> String {
    relate::SnapshotCodecKind::compiled()
        .iter()
        .map(|codec| codec.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}
