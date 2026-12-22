//! The provenance marker (ADR-0431 §7): the small JSON file every verb
//! install writes beside the manifest, recording the tier the package
//! arrived at and the source reference — the channel tag, the URL, or the
//! directory path. `extension list` reads it (`extensions`-feature,
//! dependency-free); `remove` requires it; `install` writes it
//! (`extension-install`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::extensions::json_file::{read_optional_json, JsonFileError};

/// The provenance marker's filename, beside `extension.json` in the
/// package directory (ADR-0431 §7).
pub(crate) const MARKER_FILE: &str = ".relate-provenance.json";

/// A refused marker read (ADR-0431 §7): every variant carries the marker path.
#[derive(Debug)]
pub(crate) enum ProvenanceError {
    File(JsonFileError),
    MissingPin { path: PathBuf },
    UnexpectedPin { path: PathBuf, tier: Tier },
}

impl From<JsonFileError> for ProvenanceError {
    fn from(error: JsonFileError) -> Self {
        Self::File(error)
    }
}

impl std::fmt::Display for ProvenanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(error) => error.display_as(f, "provenance marker"),
            Self::MissingPin { path } => write!(
                f,
                "invalid provenance marker {}: records the github-pin tier without a pin",
                path.display()
            ),
            Self::UnexpectedPin { path, tier } => write!(
                f,
                "invalid provenance marker {}: tier '{}' cannot carry a pin",
                path.display(),
                tier.as_str()
            ),
        }
    }
}

/// The trust tier a package arrived by (ADR-0431 §7, ADR-0449).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Tier {
    FirstParty,
    GithubPin,
    ThirdParty,
    Local,
}

impl Tier {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Tier::FirstParty => "first-party",
            Tier::GithubPin => "github-pin",
            Tier::ThirdParty => "third-party",
            Tier::Local => "local",
        }
    }
}

/// The tier label a package's provenance shows, `unmarked` when it carries
/// no marker — the one spelling `extension check` and `extension list` share.
pub(crate) fn tier_label(tier: Option<Tier>) -> &'static str {
    tier.map_or("unmarked", Tier::as_str)
}

/// A GitHub install's resolved pin (ADR-0449).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Pin {
    pub(crate) repo: String,
    pub(crate) tag: String,
    pub(crate) commit: String,
    pub(crate) asset_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProvenance {
    tier: Tier,
    source: String,
    #[serde(default)]
    pin: Option<Pin>,
}

#[derive(Serialize)]
struct RawProvenanceRef<'a> {
    tier: Tier,
    source: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pin: Option<&'a Pin>,
}

/// The marker's content: each variant carries only the fields legal for its
/// tier (ADR-0431 §7, ADR-0449).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Provenance {
    FirstParty { source: String },
    GithubPin { source: String, pin: Pin },
    ThirdParty { source: String },
    Local { source: String },
}

impl Provenance {
    pub(crate) fn tier(&self) -> Tier {
        match self {
            Self::FirstParty { .. } => Tier::FirstParty,
            Self::GithubPin { .. } => Tier::GithubPin,
            Self::ThirdParty { .. } => Tier::ThirdParty,
            Self::Local { .. } => Tier::Local,
        }
    }

    pub(crate) fn source(&self) -> &str {
        match self {
            Self::FirstParty { source }
            | Self::GithubPin { source, .. }
            | Self::ThirdParty { source }
            | Self::Local { source } => source,
        }
    }

    pub(crate) fn pin(&self) -> Option<&Pin> {
        match self {
            Self::GithubPin { pin, .. } => Some(pin),
            Self::FirstParty { .. } | Self::ThirdParty { .. } | Self::Local { .. } => None,
        }
    }

    pub(crate) fn read(package_dir: &Path) -> Result<Option<Self>, ProvenanceError> {
        let marker_path = package_dir.join(MARKER_FILE);
        let Some(raw) = read_optional_json::<RawProvenance>(&marker_path)? else {
            return Ok(None);
        };
        let provenance = match (raw.tier, raw.pin) {
            (Tier::FirstParty, None) => Self::FirstParty { source: raw.source },
            (Tier::GithubPin, Some(pin)) => Self::GithubPin {
                source: raw.source,
                pin,
            },
            (Tier::ThirdParty, None) => Self::ThirdParty { source: raw.source },
            (Tier::Local, None) => Self::Local { source: raw.source },
            (Tier::GithubPin, None) => {
                return Err(ProvenanceError::MissingPin { path: marker_path })
            }
            (tier, Some(_)) => {
                return Err(ProvenanceError::UnexpectedPin {
                    path: marker_path,
                    tier,
                })
            }
        };
        Ok(Some(provenance))
    }

    pub(crate) fn write(&self, package_dir: &Path) -> std::io::Result<()> {
        let view = RawProvenanceRef {
            tier: self.tier(),
            source: self.source(),
            pin: self.pin(),
        };
        let mut text = serde_json::to_string(&view).expect("provenance marker serializes to JSON");
        text.push('\n');
        std::fs::write(package_dir.join(MARKER_FILE), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tiers_label_is_its_serde_spelling() {
        for tier in [
            Tier::FirstParty,
            Tier::GithubPin,
            Tier::ThirdParty,
            Tier::Local,
        ] {
            let decoded: Tier = serde_json::from_str(&format!("\"{}\"", tier.as_str())).unwrap();
            assert_eq!(decoded, tier);
        }
    }

    fn package(tmp: &tempfile::TempDir, marker: Option<&str>) -> PathBuf {
        let dir = tmp.path().join("pkg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("extension.json"),
            r#"{"kind":"command","name":"greet","version":"1.2.3","protocol":"2025-06-18","flags":[],"commit":"per-batch","executable":"greet.sh"}"#,
        )
        .unwrap();
        if let Some(marker) = marker {
            std::fs::write(dir.join(MARKER_FILE), marker).unwrap();
        }
        dir
    }

    #[test]
    fn the_marker_roundtrips() {
        let tmp = tempfile::tempdir().unwrap();
        let provenance = Provenance::ThirdParty {
            source: "https://example.test/greet.tar.gz".to_string(),
        };
        provenance.write(&package(&tmp, None)).unwrap();
        assert_eq!(
            Provenance::read(&tmp.path().join("pkg")).unwrap(),
            Some(provenance)
        );
    }

    #[test]
    fn the_written_marker_is_the_flat_two_field_object() {
        let tmp = tempfile::tempdir().unwrap();
        Provenance::FirstParty {
            source: "relate-extensions-greet-1.0.0".to_string(),
        }
        .write(&package(&tmp, None))
        .unwrap();
        let text = std::fs::read_to_string(tmp.path().join("pkg").join(MARKER_FILE)).unwrap();
        assert_eq!(
            text,
            "{\"tier\":\"first-party\",\"source\":\"relate-extensions-greet-1.0.0\"}\n"
        );
    }

    #[test]
    fn a_missing_marker_is_the_copied_in_state() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(&tmp, None);
        assert_eq!(Provenance::read(&dir).unwrap(), None);
    }

    #[test]
    fn a_malformed_marker_is_a_refusal_naming_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(&tmp, Some("{ nope"));
        let err = Provenance::read(&dir).unwrap_err().to_string();
        assert!(err.starts_with("invalid provenance marker "), "{err}");
        assert!(err.contains(MARKER_FILE), "{err}");
    }

    #[test]
    fn an_unknown_tier_fails_the_decode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(&tmp, Some("{\"tier\":\"enterprise\",\"source\":\"x\"}"));
        let err = Provenance::read(&dir).unwrap_err().to_string();
        assert!(err.contains("unknown variant"), "{err}");
        assert!(err.contains("enterprise"), "{err}");
    }

    #[test]
    fn an_unknown_marker_field_fails_the_decode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(
            &tmp,
            Some("{\"tier\":\"local\",\"source\":\"x\",\"extra\":1}"),
        );
        let err = Provenance::read(&dir).unwrap_err().to_string();
        assert!(
            err.contains("unknown field") && err.contains("extra"),
            "{err}"
        );
    }

    #[test]
    fn an_older_two_field_marker_decodes_with_no_pin() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(
            &tmp,
            Some("{\"tier\":\"third-party\",\"source\":\"https://x.test/p.tar.gz\"}"),
        );
        assert_eq!(
            Provenance::read(&dir).unwrap(),
            Some(Provenance::ThirdParty {
                source: "https://x.test/p.tar.gz".to_string(),
            })
        );
    }

    #[test]
    fn the_github_pin_marker_records_the_resolved_pin() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = Pin {
            repo: "owner/repo".to_string(),
            tag: "v1.0.0".to_string(),
            commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
            asset_sha256: "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
                .to_string(),
        };
        let provenance = Provenance::GithubPin {
            source: "owner/repo@v1.0.0".to_string(),
            pin: pin.clone(),
        };
        provenance.write(&package(&tmp, None)).unwrap();
        let text = std::fs::read_to_string(tmp.path().join("pkg").join(MARKER_FILE)).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\"tier\":\"github-pin\",\"source\":\"owner/repo@v1.0.0\",\
                 \"pin\":{{\"repo\":\"owner/repo\",\"tag\":\"v1.0.0\",\
                 \"commit\":\"{}\",\"assetSha256\":\"{}\"}}}}\n",
                pin.commit, pin.asset_sha256
            )
        );
        assert_eq!(
            Provenance::read(&tmp.path().join("pkg")).unwrap(),
            Some(provenance)
        );
    }

    #[test]
    fn tier_pin_mismatches_fail_decode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = package(
            &tmp,
            Some("{\"tier\":\"github-pin\",\"source\":\"owner/repo@v1.0.0\"}"),
        );
        let err = Provenance::read(&dir).unwrap_err();
        assert!(matches!(err, ProvenanceError::MissingPin { .. }), "{err}");
        assert!(err.to_string().contains(MARKER_FILE), "{err}");

        for tier in ["first-party", "third-party", "local"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = package(
                &tmp,
                Some(&format!(
                    "{{\"tier\":\"{tier}\",\"source\":\"x\",\"pin\":{{\"repo\":\"o/r\",\"tag\":\"v1\",\"commit\":\"{}\",\"assetSha256\":\"{}\"}}}}",
                    "0".repeat(40),
                    "1".repeat(64)
                )),
            );
            let err = Provenance::read(&dir).unwrap_err();
            assert!(
                matches!(err, ProvenanceError::UnexpectedPin { .. }),
                "{tier}: {err}"
            );
            assert!(err.to_string().contains(MARKER_FILE), "{err}");
        }
    }
}
