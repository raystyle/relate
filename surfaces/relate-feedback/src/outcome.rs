//! The submit result model (ADR-0588 §1): the coarse outcome, the reason a
//! submit ended as it did, the phase-specific detail, and the receipt status
//! shared by [`crate::submit`] and `crate::receipt`.

use std::path::PathBuf;

use serde::{Serialize, Serializer};

use crate::policy;
use crate::report::Payload;

/// The coarse result of a submit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The sink confirmed the report.
    Sent,
    /// Nothing was attempted: no live grant.
    Skipped,
    /// The report was refused locally or by the sink.
    Rejected,
    /// The send failed and is safe to retry with a fresh id.
    Failed,
    /// No answer: the send may or may not have landed.
    Unknown,
}

impl Outcome {
    /// Only `sent` is a success: a report that did not go out never exits
    /// 0. The CLI's exit code derives from this one predicate.
    pub fn is_success(self) -> bool {
        matches!(self, Outcome::Sent)
    }
}

/// Why a submit was skipped before validation or sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NotEnabled,
    AuthorizationExpired,
}

/// Why a report was refused locally before any send attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRejectionReason {
    InvalidInput,
    PolicyViolation,
}

/// Why a network send attempt ended without sink confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptFailure {
    ServerRejected,
    ServerError,
    Unreachable,
    Timeout,
}

/// Why [`crate::submit::Sender::send`] did not confirm delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailure {
    NotConfigured,
    Attempt(AttemptFailure),
}

/// Why the outcome is what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Sent,
    Skipped(SkipReason),
    Rejected(LocalRejectionReason),
    Failed(SendFailure),
}

/// The phase-specific data of a submit that passed the consent gate and writes
/// a local receipt.
#[derive(Debug, Clone)]
pub(crate) enum ReceiptedDetail {
    /// Local validation or redaction refused the report before any send.
    Rejected {
        reason: LocalRejectionReason,
        violations: Vec<policy::Violation>,
    },
    /// The sink confirmed the report.
    Sent { payload: Box<Payload> },
    /// No permitted destination was configured; nothing was transmitted.
    NotConfigured,
    /// A network send attempt ended without sink confirmation; carries the transmitted payload.
    AttemptFailed {
        reason: AttemptFailure,
        payload: Box<Payload>,
    },
}

impl ReceiptedDetail {
    /// The reason for this receipted phase.
    pub(crate) fn reason(&self) -> Reason {
        match self {
            Self::Rejected { reason, .. } => Reason::Rejected(*reason),
            Self::Sent { .. } => Reason::Sent,
            Self::NotConfigured => Reason::Failed(SendFailure::NotConfigured),
            Self::AttemptFailed { reason, .. } => Reason::Failed(SendFailure::Attempt(*reason)),
        }
    }

    /// The payload transmitted over the network, if a send attempt reached the wire.
    pub(crate) fn transmitted(&self) -> Option<&Payload> {
        match self {
            Self::Sent { payload } | Self::AttemptFailed { payload, .. } => Some(payload.as_ref()),
            Self::Rejected { .. } | Self::NotConfigured => None,
        }
    }

    /// The sink-confirmed payload echoed on the stdout outcome document.
    pub(crate) fn confirmed_payload(&self) -> Option<&Payload> {
        match self {
            Self::Sent { payload } => Some(payload.as_ref()),
            Self::Rejected { .. } | Self::NotConfigured | Self::AttemptFailed { .. } => None,
        }
    }

    /// The report id on the wire and in receipts: present iff the sink confirmed delivery.
    pub(crate) fn report_id(&self) -> Option<&str> {
        self.confirmed_payload().map(|p| p.request_id.as_str())
    }

    /// Local validation/policy violations (non-empty only on local rejection).
    pub(crate) fn violations(&self) -> &[policy::Violation] {
        match self {
            Self::Rejected { violations, .. } => violations.as_slice(),
            Self::Sent { .. } | Self::NotConfigured | Self::AttemptFailed { .. } => &[],
        }
    }
}

/// The phase-specific data of one submit outcome.
#[derive(Debug, Clone)]
pub(crate) enum OutcomeDetail {
    /// Consent prevented the submit before validation or sending; no receipt is written.
    Skipped(SkipReason),
    /// Consent passed; carries the receipted phase data.
    Receipted(ReceiptedDetail),
}

impl OutcomeDetail {
    /// The reason for this phase outcome.
    pub(crate) fn reason(&self) -> Reason {
        match self {
            Self::Skipped(reason) => Reason::Skipped(*reason),
            Self::Receipted(detail) => detail.reason(),
        }
    }

    /// The sink-confirmed payload echoed on the stdout outcome document.
    pub(crate) fn confirmed_payload(&self) -> Option<&Payload> {
        match self {
            Self::Skipped(_) => None,
            Self::Receipted(detail) => detail.confirmed_payload(),
        }
    }

    /// The report id on the wire: present iff the sink confirmed delivery.
    pub(crate) fn report_id(&self) -> Option<&str> {
        match self {
            Self::Skipped(_) => None,
            Self::Receipted(detail) => detail.report_id(),
        }
    }

    /// Local validation/policy violations (non-empty only on local rejection).
    pub(crate) fn violations(&self) -> &[policy::Violation] {
        match self {
            Self::Skipped(_) => &[],
            Self::Receipted(detail) => detail.violations(),
        }
    }
}

/// Whether a local receipt was recorded for a submit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReceiptStatus {
    /// No receipt applies (submit was skipped before validation).
    NotWritten,
    /// The receipt line was appended to this path.
    Recorded(PathBuf),
    /// Appending the receipt failed; the command still reports the submit outcome.
    WriteFailed(String),
}

impl ReceiptStatus {
    /// The recorded receipt log path, when written.
    pub(crate) fn path(&self) -> Option<&std::path::Path> {
        match self {
            Self::Recorded(path) => Some(path.as_path()),
            Self::NotWritten | Self::WriteFailed(_) => None,
        }
    }

    /// The receipt write error message, when appending failed.
    pub(crate) fn error(&self) -> Option<&str> {
        match self {
            Self::WriteFailed(err) => Some(err.as_str()),
            Self::NotWritten | Self::Recorded(_) => None,
        }
    }
}

/// The wire spelling is [`Reason::as_str`]'s: one author for the document, the
/// receipt and the CLI's refusal line.
impl Serialize for Reason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Declares one skipped reason's verdict and full wire message as
/// associated consts from the same two literals, so the sentence the CLI
/// refusal reuses can never drift from the one on the wire.
macro_rules! skip_text {
    ($verdict:ident, $message:ident, $lead:literal, $guide:literal) => {
        const $verdict: &'static str = $lead;
        const $message: &'static str = concat!($lead, " ", $guide);
    };
}

impl SkipReason {
    skip_text!(
        NOT_ENABLED_VERDICT,
        NOT_ENABLED_MESSAGE,
        "Not sent: agent feedback is not enabled.",
        "Only the person can grant it, at a terminal."
    );
    skip_text!(
        EXPIRED_VERDICT,
        EXPIRED_MESSAGE,
        "Not sent: the feedback grant has expired.",
        "Only the person can renew it, at a terminal."
    );

    /// Whether the report went out and why, without the guidance sentence.
    /// The CLI refusal pairs it with its own next step, so the guidance is
    /// stated once.
    pub fn verdict(self) -> &'static str {
        match self {
            Self::NotEnabled => Self::NOT_ENABLED_VERDICT,
            Self::AuthorizationExpired => Self::EXPIRED_VERDICT,
        }
    }

    /// The verdict and the guidance as one wire sentence.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NotEnabled => Self::NOT_ENABLED_MESSAGE,
            Self::AuthorizationExpired => Self::EXPIRED_MESSAGE,
        }
    }
}

impl Reason {
    /// The snake_case word this reason carries on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Sent => "sent",
            Reason::Skipped(SkipReason::NotEnabled) => "not_enabled",
            Reason::Skipped(SkipReason::AuthorizationExpired) => "authorization_expired",
            Reason::Rejected(LocalRejectionReason::InvalidInput) => "invalid_input",
            Reason::Rejected(LocalRejectionReason::PolicyViolation) => "policy_violation",
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerRejected)) => {
                "server_rejected"
            }
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerError)) => "server_error",
            Reason::Failed(SendFailure::NotConfigured) => "not_configured",
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Unreachable)) => "unreachable",
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Timeout)) => "timeout",
        }
    }

    /// One plain sentence for the person or agent reading the outcome: what
    /// happened, whether the report went out, and the next step.
    pub fn message(self) -> &'static str {
        match self {
            Reason::Sent => {
                "Feedback sent: the sink confirmed the report. It can take a few minutes to \
                 appear in the maintainers' dashboard."
            }
            Reason::Skipped(skip) => skip.message(),
            Reason::Rejected(LocalRejectionReason::InvalidInput) => {
                "Not sent: the report was refused locally as invalid input; see violations."
            }
            Reason::Rejected(LocalRejectionReason::PolicyViolation) => {
                "Not sent: the report was refused locally by the content policy; see violations."
            }
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerRejected)) => {
                "Not sent: the sink refused the report."
            }
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerError)) => {
                "Not sent: the sink failed. Resending with the same request id is safe."
            }
            Reason::Failed(SendFailure::NotConfigured) => {
                "Not sent: no feedback destination is configured."
            }
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Unreachable)) => {
                "Not sent: the sink could not be reached. Check the network and resend with \
                 the same request id."
            }
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Timeout)) => {
                "Unknown: the sink did not answer in time, so the report may or may not have \
                 arrived. Resending with the same request id is safe."
            }
        }
    }

    /// The coarse outcome this reason reports — the one mapping, so the
    /// pair never drifts apart.
    pub(crate) fn outcome(self) -> Outcome {
        match self {
            Reason::Sent => Outcome::Sent,
            Reason::Skipped(_) => Outcome::Skipped,
            Reason::Rejected(_)
            | Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerRejected)) => {
                Outcome::Rejected
            }
            Reason::Failed(
                SendFailure::NotConfigured
                | SendFailure::Attempt(AttemptFailure::ServerError | AttemptFailure::Unreachable),
            ) => Outcome::Failed,
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Timeout)) => Outcome::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: [(Reason, Outcome, &str); 10] = [
        (Reason::Sent, Outcome::Sent, "sent"),
        (
            Reason::Skipped(SkipReason::NotEnabled),
            Outcome::Skipped,
            "not_enabled",
        ),
        (
            Reason::Skipped(SkipReason::AuthorizationExpired),
            Outcome::Skipped,
            "authorization_expired",
        ),
        (
            Reason::Rejected(LocalRejectionReason::InvalidInput),
            Outcome::Rejected,
            "invalid_input",
        ),
        (
            Reason::Rejected(LocalRejectionReason::PolicyViolation),
            Outcome::Rejected,
            "policy_violation",
        ),
        (
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerRejected)),
            Outcome::Rejected,
            "server_rejected",
        ),
        (
            Reason::Failed(SendFailure::Attempt(AttemptFailure::ServerError)),
            Outcome::Failed,
            "server_error",
        ),
        (
            Reason::Failed(SendFailure::NotConfigured),
            Outcome::Failed,
            "not_configured",
        ),
        (
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Unreachable)),
            Outcome::Failed,
            "unreachable",
        ),
        (
            Reason::Failed(SendFailure::Attempt(AttemptFailure::Timeout)),
            Outcome::Unknown,
            "timeout",
        ),
    ];

    #[test]
    fn every_reason_says_what_happened_and_only_sent_succeeds() {
        for (reason, outcome, _) in TABLE {
            assert!(
                !reason.message().trim().is_empty(),
                "{reason:?} has no message"
            );
            assert_eq!(outcome.is_success(), reason == Reason::Sent, "{reason:?}");
        }
    }

    #[test]
    fn a_skip_message_is_its_verdict_then_its_guidance() {
        for skip in [SkipReason::NotEnabled, SkipReason::AuthorizationExpired] {
            let (verdict, message) = (skip.verdict(), skip.message());
            assert!(verdict.starts_with("Not sent: "), "{skip:?}: {verdict}");
            let guidance = message
                .strip_prefix(verdict)
                .and_then(|rest| rest.strip_prefix(' '))
                .unwrap_or_else(|| panic!("{skip:?}: the message leads with its verdict"));
            assert!(
                !guidance.trim().is_empty(),
                "{skip:?}: no guidance sentence"
            );
            assert!(!verdict.contains(guidance), "{skip:?}: {verdict}");
            assert_eq!(Reason::Skipped(skip).message(), message, "{skip:?}");
        }
    }

    #[test]
    fn every_reason_has_its_class_and_wire_word() {
        for (reason, outcome, word) in TABLE {
            assert_eq!(reason.outcome(), outcome, "{reason:?}");
            assert_eq!(reason.as_str(), word, "{reason:?}");
            assert_eq!(serde_json::to_value(reason).unwrap(), word, "{reason:?}");
        }
    }
}
