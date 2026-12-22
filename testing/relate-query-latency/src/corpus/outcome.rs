//! Explicit per-entry outcome model for corpus runs.

use super::{Classification, CorpusQuery};
use crate::run::Status;

/// Timing statistics over repeated executions of a cheap corpus query.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RepeatStats {
    pub min_ms: f64,
    pub med_ms: f64,
    /// Timed repeats that errored or timed out, so a median over a
    /// degraded sample is visible in the report — never silently
    /// smaller than the configured repeats.
    pub failed_repeats: usize,
}

/// Answer-check verdict of a completed corpus execution.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecutedVerdict {
    Ok { repeats: Option<RepeatStats> },
    Wrong { detail: String },
}

/// Result of EXPLAIN-planning a `kept` corpus entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanOutcome {
    Ok { detail: String },
    Error { detail: String },
}

/// Result of running an `error-pin` corpus entry.
#[derive(Debug, Clone, PartialEq)]
pub enum PinOutcome {
    Matched,
    UnexpectedSuccess { detail: String },
    WrongError { detail: String },
    TimedOut { bound_ms: f64, detail: String },
}

/// Phase-specific outcome of one corpus entry.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryOutcome {
    Executed {
        rows: usize,
        first_ms: f64,
        verdict: ExecutedVerdict,
    },
    TimedOut {
        bound_ms: f64,
        detail: String,
    },
    Planned(PlanOutcome),
    Pinned(PinOutcome),
    Failed {
        detail: String,
    },
}

/// Flat read-only projection of an [`EntryOutcome`] for table rendering,
/// report serialization, and ratchet checking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryFacts<'a> {
    pub status: Status,
    pub expectation_met: bool,
    pub rows: Option<usize>,
    pub first_ms: Option<f64>,
    pub timeout_ms: Option<f64>,
    pub repeats: Option<RepeatStats>,
    pub detail: Option<&'a str>,
}

impl EntryOutcome {
    pub(super) fn facts(&self, classification: &Classification) -> EntryFacts<'_> {
        match self {
            Self::Executed {
                rows,
                first_ms,
                verdict,
            } => match verdict {
                ExecutedVerdict::Ok { repeats } => EntryFacts {
                    status: Status::Ok,
                    expectation_met: matches!(classification, Classification::Ok),
                    rows: Some(*rows),
                    first_ms: Some(*first_ms),
                    timeout_ms: None,
                    repeats: *repeats,
                    detail: None,
                },
                ExecutedVerdict::Wrong { detail } => EntryFacts {
                    status: Status::Wrong,
                    expectation_met: false,
                    rows: Some(*rows),
                    first_ms: Some(*first_ms),
                    timeout_ms: None,
                    repeats: None,
                    detail: Some(detail.as_str()),
                },
            },
            Self::TimedOut { bound_ms, detail } => EntryFacts {
                status: Status::Timeout,
                expectation_met: false,
                rows: None,
                first_ms: None,
                timeout_ms: Some(*bound_ms),
                repeats: None,
                detail: Some(detail.as_str()),
            },
            Self::Planned(plan) => {
                let (status, expectation_met, detail) = match plan {
                    PlanOutcome::Ok { detail } => (
                        Status::Ok,
                        matches!(classification, Classification::Kept),
                        detail.as_str(),
                    ),
                    PlanOutcome::Error { detail } => (Status::Error, false, detail.as_str()),
                };
                EntryFacts {
                    status,
                    expectation_met,
                    rows: None,
                    first_ms: None,
                    timeout_ms: None,
                    repeats: None,
                    detail: Some(detail),
                }
            }
            Self::Pinned(pin) => {
                let (status, expectation_met, timeout_ms, detail) = match pin {
                    PinOutcome::Matched => (
                        Status::Error,
                        matches!(classification, Classification::ErrorPin { .. }),
                        None,
                        None,
                    ),
                    PinOutcome::UnexpectedSuccess { detail } => {
                        (Status::Ok, false, None, Some(detail.as_str()))
                    }
                    PinOutcome::WrongError { detail } => {
                        (Status::Wrong, false, None, Some(detail.as_str()))
                    }
                    PinOutcome::TimedOut { bound_ms, detail } => (
                        Status::Timeout,
                        false,
                        Some(*bound_ms),
                        Some(detail.as_str()),
                    ),
                };
                EntryFacts {
                    status,
                    expectation_met,
                    rows: None,
                    first_ms: None,
                    timeout_ms,
                    repeats: None,
                    detail,
                }
            }
            Self::Failed { detail } => EntryFacts {
                status: Status::Error,
                expectation_met: false,
                rows: None,
                first_ms: None,
                timeout_ms: None,
                repeats: None,
                detail: Some(detail.as_str()),
            },
        }
    }
}

/// One entry's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusEntry {
    pub id: String,
    pub classification: Classification,
    pub query_sha256: String,
    pub outcome: EntryOutcome,
}

impl CorpusEntry {
    /// Construct an entry from its query identity and explicit outcome.
    pub(super) fn new(q: &CorpusQuery, outcome: EntryOutcome) -> Self {
        Self {
            id: q.id.clone(),
            classification: q.classification.clone(),
            query_sha256: q.sha256.clone(),
            outcome,
        }
    }

    /// Flat read-only projection of this entry's outcome and ratchet verdict.
    pub fn facts(&self) -> EntryFacts<'_> {
        self.outcome.facts(&self.classification)
    }

    /// Whether the entry met its classification's expectation: the
    /// ratchet for `ok`, a successful plan for `kept`, the authored
    /// error for `error-pin`.
    pub fn expectation_met(&self) -> bool {
        self.facts().expectation_met
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_constructor_carries_the_querys_identity() {
        let q = CorpusQuery {
            id: "r008".into(),
            classification: Classification::Kept,
            text: "RETURN 1".into(),
            sha256: "abc".into(),
        };
        let e = CorpusEntry::new(
            &q,
            EntryOutcome::Planned(PlanOutcome::Ok {
                detail: "planned (X)".into(),
            }),
        );
        let f = e.facts();
        assert_eq!((e.id.as_str(), e.query_sha256.as_str()), ("r008", "abc"));
        assert_eq!(e.classification, Classification::Kept);
        assert_eq!(f.status, Status::Ok);
        assert!(f.expectation_met);
        assert_eq!(f.rows, None);
        assert_eq!(f.first_ms, None);
        assert_eq!(f.timeout_ms, None);
        assert_eq!(f.repeats, None);
        assert_eq!(f.detail, Some("planned (X)"));
    }

    #[test]
    fn the_ratchet_judges_each_classification_by_its_own_expectation() {
        let entry = |classification: Classification, outcome: EntryOutcome| CorpusEntry {
            id: "x".into(),
            classification,
            query_sha256: String::new(),
            outcome,
        };
        let executed_ok = EntryOutcome::Executed {
            rows: 1,
            first_ms: 1.0,
            verdict: ExecutedVerdict::Ok { repeats: None },
        };
        let executed_wrong = EntryOutcome::Executed {
            rows: 1,
            first_ms: 1.0,
            verdict: ExecutedVerdict::Wrong {
                detail: "mismatch".into(),
            },
        };
        let timed_out = EntryOutcome::TimedOut {
            bound_ms: 10_000.0,
            detail: "cancelled".into(),
        };
        let failed = EntryOutcome::Failed {
            detail: "engine error".into(),
        };
        let planned_ok = EntryOutcome::Planned(PlanOutcome::Ok {
            detail: "planned (Argument)".into(),
        });
        let planned_err = EntryOutcome::Planned(PlanOutcome::Error {
            detail: "plan failed".into(),
        });
        let pin_matched = EntryOutcome::Pinned(PinOutcome::Matched);
        let pin_ok = EntryOutcome::Pinned(PinOutcome::UnexpectedSuccess {
            detail: "succeeded".into(),
        });
        let pin_wrong = EntryOutcome::Pinned(PinOutcome::WrongError {
            detail: "other error".into(),
        });
        let pin_timeout = EntryOutcome::Pinned(PinOutcome::TimedOut {
            bound_ms: 5_000.0,
            detail: "timed out".into(),
        });

        assert!(entry(Classification::Ok, executed_ok.clone()).expectation_met());
        assert!(!entry(Classification::Ok, executed_wrong).expectation_met());
        assert!(!entry(Classification::Ok, timed_out).expectation_met());
        assert!(!entry(Classification::Ok, failed.clone()).expectation_met());
        assert!(!entry(Classification::Ok, planned_ok.clone()).expectation_met());
        assert!(!entry(Classification::Ok, pin_matched.clone()).expectation_met());

        assert!(entry(Classification::Kept, planned_ok).expectation_met());
        assert!(!entry(Classification::Kept, planned_err).expectation_met());
        assert!(!entry(Classification::Kept, executed_ok).expectation_met());
        assert!(!entry(Classification::Kept, failed.clone()).expectation_met());

        let pin = Classification::ErrorPin {
            error: "UnsafeRepeatableElements".into(),
        };
        assert!(entry(pin.clone(), pin_matched).expectation_met());
        assert!(!entry(pin.clone(), pin_ok).expectation_met());
        assert!(!entry(pin.clone(), pin_wrong).expectation_met());
        let pin_timed_out = entry(pin.clone(), pin_timeout);
        assert!(!pin_timed_out.expectation_met());
        assert_eq!(pin_timed_out.facts().timeout_ms, Some(5_000.0));
        assert!(!entry(pin, failed).expectation_met());
    }
}
