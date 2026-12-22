//! The `--snapshot-format` value grammar (ADR-0163, ADR-0834): a built-in
//! codec name ([`crate::snapshot_codecs`]'s vocabulary) or — in a build
//! with the extension system — an installed codec extension's format. The
//! open plan (`load::resolve_open`) applies it.

/// A query session's `--snapshot-format` value: a built-in codec, or —
/// in a build with the extension system — the format an installed codec
/// extension declares (ADR-0834), resolved against the registry at open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SnapshotFormat {
    Builtin(relate::SnapshotCodecKind),
    #[cfg(feature = "extensions")]
    Codec(String),
}

/// Parse a `--snapshot-format` value: a built-in codec name first; in a
/// build with the extension system, any other value names an installed
/// codec's format, which the open resolves (an unknown one fails there,
/// exit 2, with the built-in list and the installed formats). Without
/// the extension system, the built-in parse's own error stands.
pub(crate) fn parse_session(value: &str) -> Result<SnapshotFormat, relate::Error> {
    match crate::snapshot_codecs::parse(value) {
        Ok(kind) => Ok(SnapshotFormat::Builtin(kind)),
        #[cfg(feature = "extensions")]
        Err(_) => Ok(SnapshotFormat::Codec(value.to_string())),
        #[cfg(not(feature = "extensions"))]
        Err(error) => Err(error),
    }
}
