//! The shared rule behind every cap-boundary table (one home, three
//! surfaces): a row that pins a declared resource cap at exactly `N`
//! accepted and `N + 1` refused, plus the shrink-only known-gap list.
//!
//! A row carries exactly one [`Expectation`]: the target behaviour, or a
//! [`KnownGap`] naming the target, the documented current behaviour and the
//! ticket that tracks the difference (an off-by-one cap, an untyped refusal,
//! a wire status that is a contract question). A gap row asserts the
//! *current* behaviour and fails the moment the target is reached, so
//! fixing the ticket forces the row out of the list: the list can only
//! shrink. Each layer's table owns its rows and the typed refusal `T` they
//! expect; this module owns the verdict and the ticket-id check.

use std::collections::HashSet;

/// A documented deviation of a cap's behaviour from its target.
#[derive(Clone, Copy, Debug)]
pub struct KnownGap<T> {
    /// The tracking ticket, a filed `REL8-<digits>` id; one ticket may cover
    /// several rows.
    pub ticket: &'static str,
    /// What the current behaviour is and what the target is.
    pub reason: &'static str,
    /// What `N + 1` does once the gap is closed.
    pub target: T,
    /// What `N + 1` does today.
    pub current: T,
}

/// The one expectation of a row at `N + 1`.
#[derive(Clone, Copy, Debug)]
pub enum Expectation<T> {
    /// The target behaviour holds today.
    Target(T),
    /// The target does not hold yet; the current behaviour is pinned.
    Gap(KnownGap<T>),
}

impl<T> Expectation<T> {
    /// The row's known gap, if it has one.
    pub fn gap(&self) -> Option<&KnownGap<T>> {
        match self {
            Self::Target(_) => None,
            Self::Gap(gap) => Some(gap),
        }
    }
}

/// What a probe of `N + 1` observed, against a row's expectation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The target behaviour.
    MeetsTarget,
    /// The documented current behaviour of a gap row.
    DocumentedCurrent,
    /// Neither.
    Neither,
}

/// Classify an observation: `matches` says whether the observation fits a
/// given expected value.
pub fn classify<T>(expectation: &Expectation<T>, matches: impl Fn(&T) -> bool) -> Verdict {
    match expectation {
        Expectation::Target(target) if matches(target) => Verdict::MeetsTarget,
        Expectation::Target(_) => Verdict::Neither,
        Expectation::Gap(gap) if matches(&gap.target) => Verdict::MeetsTarget,
        Expectation::Gap(gap) if matches(&gap.current) => Verdict::DocumentedCurrent,
        Expectation::Gap(_) => Verdict::Neither,
    }
}

/// Judge one row.
///
/// # Panics
///
/// When a row without a gap does not meet its target, when a gap row now
/// meets its target (remove the row), or when a gap row shows neither
/// behaviour; the message names the row and the action to take.
pub fn judge<T>(row: &str, expectation: &Expectation<T>, matches: impl Fn(&T) -> bool) {
    match (classify(expectation, matches), expectation) {
        (Verdict::MeetsTarget, Expectation::Target(_))
        | (Verdict::DocumentedCurrent, Expectation::Gap(_)) => {}
        (Verdict::MeetsTarget, Expectation::Gap(gap)) => panic!(
            "cap row `{row}` now meets its target: remove the known-gap row, ticket {} ({})",
            gap.ticket, gap.reason
        ),
        (Verdict::Neither, Expectation::Target(_)) => panic!(
            "cap row `{row}` does not meet its target: fix the cap, or record the \
             deviation as a known-gap row with a ticket"
        ),
        (Verdict::Neither, Expectation::Gap(gap)) => panic!(
            "cap row `{row}` changed to neither the target nor the documented current \
             behaviour: update the known-gap row, ticket {} ({})",
            gap.ticket, gap.reason
        ),
        (Verdict::DocumentedCurrent, Expectation::Target(_)) => {
            unreachable!("only a gap row has a current behaviour")
        }
    }
}

/// The placeholder id of a gap that was found but never filed: refused.
const UNFILED_TICKET: &str = "REL8-0000";

/// `true` when `ticket` is a filed `REL8-` id: one or more ASCII digits,
/// not the unfiled placeholder.
fn is_ticket_id(ticket: &str) -> bool {
    ticket != UNFILED_TICKET
        && ticket
            .strip_prefix("REL8-")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Well-formedness of a table: row keys are unique and every gap names a
/// filed `REL8-<digits>` ticket and a reason; one ticket may cover several
/// rows.
///
/// # Panics
///
/// On the first violation.
pub fn assert_table_well_formed<'a, T: 'a>(
    rows: impl IntoIterator<Item = (&'a str, &'a Expectation<T>)>,
) {
    let mut keys = HashSet::new();
    for (key, expectation) in rows {
        assert!(keys.insert(key), "duplicate cap row `{key}`");
        if let Some(gap) = expectation.gap() {
            assert!(
                is_ticket_id(gap.ticket),
                "cap row `{key}`: known-gap ticket `{}` is not a filed REL8-<digits> id",
                gap.ticket
            );
            assert!(!gap.reason.is_empty(), "cap row `{key}`: empty gap reason");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: Expectation<u8> = Expectation::Gap(KnownGap {
        ticket: "REL8-12",
        reason: "r",
        target: 1,
        current: 2,
    });
    const TARGET: Expectation<u8> = Expectation::Target(1);

    #[test]
    fn classification_is_three_valued() {
        assert_eq!(classify(&TARGET, |v| *v == 1), Verdict::MeetsTarget);
        assert_eq!(classify(&TARGET, |v| *v == 9), Verdict::Neither);
        assert_eq!(classify(&GAP, |v| *v == 1), Verdict::MeetsTarget);
        assert_eq!(classify(&GAP, |v| *v == 2), Verdict::DocumentedCurrent);
        assert_eq!(classify(&GAP, |v| *v == 3), Verdict::Neither);
    }

    #[test]
    fn a_target_row_must_meet_its_target() {
        judge("r", &TARGET, |v| *v == 1);
        assert!(std::panic::catch_unwind(|| judge("r", &TARGET, |v| *v == 2)).is_err());
    }

    #[test]
    fn a_gap_row_fails_when_the_target_is_reached() {
        judge("r", &GAP, |v| *v == 2);
        let err = std::panic::catch_unwind(|| judge("r", &GAP, |v| *v == 1)).unwrap_err();
        let text = err.downcast_ref::<String>().unwrap();
        assert!(
            text.contains("remove the known-gap row, ticket REL8-12"),
            "{text}"
        );
    }

    #[test]
    fn a_gap_row_fails_when_the_behaviour_changed_elsewhere() {
        assert!(std::panic::catch_unwind(|| judge("r", &GAP, |v| *v == 3)).is_err());
    }

    #[test]
    fn ticket_ids_are_filed_rel8_digits() {
        assert!(is_ticket_id("REL8-1"));
        for bad in [
            UNFILED_TICKET,
            "REL8-",
            "REL8-x",
            "LABS-1",
            "rel8-1",
            "REL8-1a",
            "",
        ] {
            assert!(!is_ticket_id(bad), "{bad}");
        }
    }

    #[test]
    fn duplicates_and_bad_ids_are_refused() {
        // One ticket may cover several rows.
        assert_table_well_formed([("a", &TARGET), ("b", &GAP), ("c", &GAP)]);
        let bad = |ticket| {
            Expectation::Gap(KnownGap {
                ticket,
                reason: "r",
                target: 1u8,
                current: 2,
            })
        };
        assert!(std::panic::catch_unwind(|| assert_table_well_formed([
            ("a", &TARGET),
            ("a", &TARGET)
        ]))
        .is_err());
        for ticket in ["T-1", UNFILED_TICKET] {
            let row = bad(ticket);
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    assert_table_well_formed([("a", &row)])
                }))
                .is_err(),
                "{ticket}"
            );
        }
    }
}
