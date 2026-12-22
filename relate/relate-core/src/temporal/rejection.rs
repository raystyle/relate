//! The temporal decodes' rejection policy: the classes a decoded clock
//! can name, their error texts, and the one classification — in
//! precedence order — with its classify→error step, that both decode
//! seams read (the time kinds' funnel and the wall ladder, both in
//! `parse.rs`); and the per-type unparseable-text constructors every
//! temporal parser's own rejections answer — the clock kinds' core
//! class, the fraction family's `ArgumentError` sibling, the duration
//! kind's delegate. The grammar ladders and the offset splits stay in
//! `parse.rs`; this module is the rejection vocabulary's one home.

use chrono::{NaiveTime, Timelike};

use crate::{Error, Result};

use super::{decimal_comma_as_dot, TemporalKind};

/// The one spelling of the reference engine's per-type temporal-text
/// rejection, parameterized by the kind's own type name — the sentence
/// from the one CamelCase vocabulary
/// ([`TemporalKind::text_cannot_be_parsed_to`]) on the class the kind
/// family's own rejections carry: the clock kinds' parse-fault class
/// ([`Error::ty`] — a literal's compile-time construction re-classes
/// it to the reference engine's `SyntaxError`, while a per-row value
/// keeps the runtime class), the duration kind's `ArgumentError`
/// family (the class its earlier fraction-policy pin live-verified).
/// The kind→class routing is this constructor's single match — the
/// one statement of which class a kind's rejection answers with —
/// and every per-kind rejection routes through it, the string kinds'
/// seconds-fraction budget ([`ClockRejection`]) included.
pub(super) fn unparseable_temporal_text(kind: TemporalKind) -> Error {
    match kind {
        TemporalKind::Duration => Error::argument_error(kind.text_cannot_be_parsed_to()),
        other => Error::ty(other.text_cannot_be_parsed_to()),
    }
}

/// The duration text's own rejection — the zero-arg delegate that
/// exists only to name the Duration kind at the duration grammar's own
/// call sites, routing through the one kind→class match
/// ([`unparseable_temporal_text`], whose Duration arm is the single
/// statement of the argument class this family answers with).
pub(super) fn unparseable_duration_text() -> Error {
    unparseable_temporal_text(TemporalKind::Duration)
}

/// The one spelling of the reference engine's bracketed zone-name
/// rejection: the bracket's content passes the zone-name character
/// grammar but names no zone region — a `GMT`/`UTC` prefix carrying an
/// offset tail (`GMT+2`) leaves the region parse's remainder unparsed at
/// the prefix's end. The clock kinds' parse-fault class ([`Error::ty`] —
/// a literal's compile-time construction re-classes it to the
/// `SyntaxError` class), like every unparseable temporal text.
pub(super) fn invalid_timezone_value(zone: &str, unparsed_at: usize) -> Error {
    Error::ty(format!(
        "Invalid value for TimeZone: Text '{zone}' could not be parsed, \
         unparsed text found at index {unparsed_at}"
    ))
}

/// The rejection classes a decoded clock can name, in the one precedence
/// order [`classify_clock_rejection`] reads: the leap second first — a
/// body naming both a `:60` second and an over-wide fraction stays a
/// leap second, the more specific rejection — then the seconds-fraction
/// budget.
enum ClockRejection {
    /// A second-of-minute 60, the leap second the reference engine
    /// rejects everywhere ([`second_of_minute`]'s component message).
    LeapSecond,
    /// A seconds fraction wider than the nanosecond tier's decimal
    /// width, the sub-nanosecond text the reference engine rejects
    /// everywhere — the decodes would otherwise silently truncate it to
    /// the nanosecond tier. Answers the rejecting kind's own class,
    /// routed through [`unparseable_temporal_text`]'s per-kind match:
    /// the clock kinds' parse-fault class with the same per-type
    /// sentence, the duration kind's `ArgumentError` family. The budget
    /// counts digits, not value — the documented maximum is a
    /// nine-digit fraction, so a trailing zero beyond nine (`…7890`)
    /// rejects like any wider spelling.
    OverwideSecondsFraction,
}

impl ClockRejection {
    /// The one mapping of a rejection class to its error, routed on the
    /// rejecting kind: the leap second's component message is
    /// kind-independent, the over-wide fraction answers the kind's own
    /// class through the one per-kind routing
    /// ([`unparseable_temporal_text`]). The one classify→error step
    /// ([`checked_clock`]) is its only caller.
    fn into_error(self, kind: TemporalKind) -> Error {
        match self {
            ClockRejection::LeapSecond => second_of_minute(),
            ClockRejection::OverwideSecondsFraction => unparseable_temporal_text(kind),
        }
    }
}

/// The one rejection classification a decoded clock's text answers, in
/// precedence order — the single ordering the one classify→error step
/// ([`checked_clock`]) reads for both decode seams. `None` accepts the
/// clock.
fn classify_clock_rejection(time: NaiveTime, time_part: &str) -> Option<ClockRejection> {
    if is_second_sixty(time) {
        return Some(ClockRejection::LeapSecond);
    }
    if seconds_fraction_over_budget(time_part) {
        return Some(ClockRejection::OverwideSecondsFraction);
    }
    None
}

/// The one classify→error step every decoded clock answers — the
/// classification in its precedence order, then the class→error
/// mapping ([`ClockRejection::into_error`]) on the rejecting kind, else
/// the decoded clock. Both decode seams call this — the time kinds'
/// funnel (`time_component`) returning it directly, the wall ladder
/// (`parse_wall`) for the check — so no seam hand-writes the mapping
/// and the classifier and the mapping are each stated once.
/// `time_part` is the time part of the decoded text, already split by
/// the seam that holds the grammar (a time kind's whole body; the
/// datetime kinds' split stays in `parse.rs`): this module reads only
/// the text it is handed, never re-deriving the split.
pub(super) fn checked_clock(
    kind: TemporalKind,
    time: NaiveTime,
    time_part: &str,
) -> Result<NaiveTime> {
    match classify_clock_rejection(time, time_part) {
        Some(rejection) => Err(rejection.into_error(kind)),
        None => Ok(time),
    }
}

/// Whether a decoded clock names a text second 60: chrono's decode models
/// the leap second as second 59 with a nanosecond count at or past one
/// second, for any minute — the marker is the nanosecond count alone.
fn is_second_sixty(time: NaiveTime) -> bool {
    time.nanosecond() >= 1_000_000_000
}

/// The one second-of-minute rejection, the reference engine's own
/// message: its second-of-minute range is 0 - 59, and the text names 60 —
/// the only out-of-range second the decode admits (61 is not a modeled
/// leap second and fails the ladder as unparseable text).
fn second_of_minute() -> Error {
    Error::ty("Invalid value for SecondOfMinute (valid values 0 - 59): 60")
}

/// Whether a decoded time part's seconds fraction is wider than the
/// nanosecond tier's decimal width — the string kinds' text arity of
/// the one budget predicate (the published digits arity in `mod.rs` is
/// the comparison's single home; the duration half counts its digits
/// off the numeral split). The comma spelling reads through the one
/// normalization ([`decimal_comma_as_dot`]); the part's tail after its
/// last decimal mark is the fraction — the only mark a decoded time
/// part can carry (the decodes' `%.f` rows consume no other), so no
/// second grammar re-reads the text. The part arrives already split:
/// the seam that decoded the clock holds the grammar, and this module
/// reads only the text it is handed.
fn seconds_fraction_over_budget(time_part: &str) -> bool {
    decimal_comma_as_dot(time_part)
        .rsplit_once('.')
        .is_some_and(|(_, fraction)| super::seconds_fraction_over_budget(fraction.len()))
}
