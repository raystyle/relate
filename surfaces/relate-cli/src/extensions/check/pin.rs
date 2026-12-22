//! The closing pin line (ADR-0449): the checked package's recorded GitHub
//! pin against the per-user trust store — an advisory report, never a
//! stage.

use std::path::Path;

use relate_formatter::sanitize_error_text;

use crate::extensions::provenance::{tier_label, Pin, Provenance, Tier};
use crate::extensions::trust::TrustStore;

/// What the checked package's recorded GitHub pin is, against the per-user
/// trust store: the three states the line reports, and `unknown` for a
/// marker or store that refused to be read.
///
/// A status report, not a stage: a drifted pin does not stop the installed
/// package from mounting — the bytes on disk are the ones that were
/// approved, and the mount never consults the marker — so it never changes
/// the check's exit code. Drift is refused where it matters, before a
/// fetch, by the install path (`install --github` compares the resolved pin
/// against the store); the check's job is to say that it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PinStatus {
    /// The marker's pin is exactly the trust store's entry for this name.
    Approved(Pin),
    /// The marker's pin is not the store's entry for the name.
    Drifted {
        /// The pin the package's marker records.
        installed: Pin,
        /// The pin the trust store records for the name.
        approved: Pin,
    },
    /// The trust store holds no pin for the name at all; the payload is
    /// the pin the package's marker records.
    Unapproved(Pin),
    /// The package did not arrive by the GitHub tier: its tier, or `None`
    /// when the package carries no marker.
    NotGithub(Option<Tier>),
    /// The marker or the trust store could not be read, or a github-pin
    /// marker carries no pin; the refusal's text rides along.
    Unknown(String),
}

impl PinStatus {
    /// The status line, `pin: <state> (<detail>)`: the state word — the
    /// three the verb's contract names, plus `unknown` for a read that
    /// refused — and its detail, from one match. `name` is the package's
    /// mount name the drift remedy names.
    fn line(&self, name: &str) -> String {
        let (state, detail) = match self {
            Self::Approved(pin) => ("approved", pin_facts(pin)),
            Self::Drifted {
                installed,
                approved,
            } => (
                "drifted",
                format!(
                    "installed {}; the trust store holds {} — re-approve with \
                     'relate extension install {} --github {}@{} --re-approve'",
                    pin_facts(installed),
                    pin_facts(approved),
                    sanitize_error_text(name),
                    sanitize_error_text(&installed.repo),
                    sanitize_error_text(&installed.tag)
                ),
            ),
            Self::Unapproved(installed) => (
                "drifted",
                format!(
                    "the trust store holds no pin for '{}'; the package carries {}",
                    sanitize_error_text(name),
                    pin_facts(installed)
                ),
            ),
            Self::NotGithub(tier) => ("not from a GitHub source", tier_label(*tier).to_string()),
            Self::Unknown(detail) => ("unknown", sanitize_error_text(detail)),
        };
        format!("pin: {state} ({detail})")
    }
}

/// The package's pin state: the provenance marker's recorded pin against
/// the trust store's entry for the package's mount name. Two local JSON
/// reads — no store opened, no fetch (ADR-0449's trust data is local).
fn pin_status(package_dir: &Path, name: &str, trust_file: Option<&Path>) -> PinStatus {
    let installed = match Provenance::read(package_dir) {
        Ok(Some(Provenance::GithubPin { pin, .. })) => pin,
        Ok(Some(other)) => return PinStatus::NotGithub(Some(other.tier())),
        Ok(None) => return PinStatus::NotGithub(None),
        Err(error) => return PinStatus::Unknown(error.to_string()),
    };
    let Some(trust_file) = trust_file else {
        return PinStatus::Unknown(crate::config_dir::no_config_dir_text());
    };
    let store = match TrustStore::load(trust_file) {
        Ok(store) => store,
        Err(error) => return PinStatus::Unknown(error.to_string()),
    };
    match store.get(name) {
        Some(approved) if *approved == installed => PinStatus::Approved(installed),
        Some(approved) => PinStatus::Drifted {
            installed,
            approved: approved.clone(),
        },
        None => PinStatus::Unapproved(installed),
    }
}

/// One pin's facts as the line renders them: `repo@tag commit <sha>`.
/// Every fragment is package data, so it passes the shared sanitizer.
fn pin_facts(pin: &Pin) -> String {
    format!(
        "{}@{} commit {}",
        sanitize_error_text(&pin.repo),
        sanitize_error_text(&pin.tag),
        sanitize_error_text(&pin.commit)
    )
}

/// The closing status line: `pin: <state> (<facts>)`. Advisory by design —
/// see [`PinStatus`] for why it never touches the exit code.
pub(super) fn pin_line(name: &str, package_dir: &Path, trust_file: Option<&Path>) -> String {
    pin_status(package_dir, name, trust_file).line(name)
}
