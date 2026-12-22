//! The codec package's manifest (ADR-0834 §2, §5): the `kind: codec`
//! payload of `extension.json`, the fields every package kind shares
//! ([`PackagePayload`]), and the refusals a payload makes of itself.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::protocol::ProtocolMismatch;

/// The fields every kind's payload carries, and the protocol this host
/// speaks at the kind's mount point.
pub trait PackagePayload {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    /// The protocol the manifest declares.
    fn protocol(&self) -> &str;
    /// The executable, relative to the package directory.
    fn executable(&self) -> &Path;
    /// The protocol this host speaks at the kind's mount point.
    fn served_protocol(&self) -> &'static str;

    /// The payload's own refusals, whatever else is installed — the
    /// kind-specific half of the registry's per-manifest validator. None
    /// by default.
    fn validate(&self) -> Result<(), PayloadRefusal> {
        Ok(())
    }

    /// The one served-protocol check (ADR-0447, ADR-0834 §5): the
    /// manifest's `protocol` must be the one this host speaks at the
    /// kind's mount point — the install, the `run` mount, the `check` verb
    /// and the codec bridge all refuse with its text.
    fn check_protocol(&self) -> Result<(), ProtocolMismatch> {
        ProtocolMismatch::check(
            self.name(),
            self.version(),
            self.protocol(),
            self.served_protocol(),
            &[],
        )
    }
}

/// A refusal a kind's payload makes of itself ([`PackagePayload::validate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadRefusal {
    /// A codec's format is no codec name a store can record
    /// ([`relate::folder_codec::is_codec_name`]).
    InvalidFormat { format: String },
    /// A codec's format spells a built-in snapshot codec (ADR-0834 §2): the
    /// format would shadow it.
    FormatShadowsBuiltin {
        format: String,
        builtin: relate::SnapshotCodecKind,
    },
}

impl std::fmt::Display for PayloadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFormat { format } => write!(
                f,
                "codec format '{}' must be 1 to 64 characters of A-Z, a-z, 0-9, '.', '_' and '-'",
                relate_formatter::sanitize_error_text(format)
            ),
            Self::FormatShadowsBuiltin { format, builtin } => write!(
                f,
                "codec format '{format}' collides with the built-in snapshot codec '{}'",
                builtin.as_str()
            ),
        }
    }
}

/// The codec-stratum payload (ADR-0834 §2, §5). Every field is required
/// and known: an unknown field fails the decode naming it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CodecManifest {
    /// The package's name; the child's `initialize` must answer it.
    pub name: String,
    /// The package's own version, recorded as the store's
    /// `codec_version`.
    pub version: String,
    /// `relate-codec/1`, the one revision this host speaks.
    pub protocol: String,
    /// The `--snapshot-format` value that selects this codec, recorded
    /// as the store's `codec_name`. Unique among installed codecs and
    /// never a built-in codec name.
    pub format: String,
    /// The executable: a path relative to the package directory.
    pub executable: PathBuf,
}

impl CodecManifest {
    /// `relate-codec/1`: the one codec revision this host speaks.
    pub const SERVED_PROTOCOL: &'static str = relate_wire::codec::CODEC_PROTOCOL;
}

impl PackagePayload for CodecManifest {
    fn name(&self) -> &str {
        &self.name
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn protocol(&self) -> &str {
        &self.protocol
    }

    fn executable(&self) -> &Path {
        &self.executable
    }

    /// `relate-codec/1`: the one codec revision this host speaks.
    fn served_protocol(&self) -> &'static str {
        Self::SERVED_PROTOCOL
    }

    /// The format never spells a built-in snapshot codec (ADR-0834 §2) and
    /// is a codec name.
    fn validate(&self) -> Result<(), PayloadRefusal> {
        if let Some(builtin) = relate::SnapshotCodecKind::builtin_named(&self.format) {
            return Err(PayloadRefusal::FormatShadowsBuiltin {
                format: self.format.clone(),
                builtin,
            });
        }
        if !relate::folder_codec::is_codec_name(&self.format) {
            return Err(PayloadRefusal::InvalidFormat {
                format: self.format.clone(),
            });
        }
        Ok(())
    }
}
