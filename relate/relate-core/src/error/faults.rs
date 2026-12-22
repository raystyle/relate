//! Per-site typed fault enums carried by [`super::Error::ArgumentValue`] and
//! [`super::Error::TruncationUnit`] so the error classifier selects each site's
//! GQLSTATUS from data instead of scraping Display text.

use crate::error_kinds::ErrorKind;

/// The typed condition of a temporal truncation unit-vs-kind rejection
/// ([`super::Error::TruncationUnit`]): which side of the kind's reach the unit
/// fell on — the [`ArgumentFault`] shape, one table row per condition
/// ([`Self::kind`] selects the pinned detail token, the engine's one
/// classification maps the live GQLSTATUS). Live Neo4j Enterprise
/// 2026.10.1 (probed 2026-12-04) reports the too-small family (its
/// `UnsupportedTemporalUnitException`) under GQLSTATUS `22G05` and the
/// too-large one under `22000`, both the `TypeError` class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncationCondition {
    /// A truncation unit finer than the truncated kind carries: a
    /// time-granularity unit on the date kind, and on a date-only value
    /// under a datetime kind — live's `Unit too small for truncation:
    /// <Unit>` and `Cannot truncate <value> to date time with a time
    /// based unit.`
    TooSmall,
    /// A truncation unit coarser than a time-of-day kind carries: a
    /// date-granularity unit other than `day` on `time`/`localtime` —
    /// live's `Unit is too large to be used for truncation`.
    TooLarge,
}

impl TruncationCondition {
    /// The condition's pinned detail token — the [`ErrorKind`] row whose
    /// spelling the Display renders ahead of the detail, as
    /// [`ArgumentFault::kind`] does for the argument faults.
    pub fn kind(self) -> ErrorKind {
        match self {
            TruncationCondition::TooSmall => ErrorKind::TruncationUnitTooSmall,
            TruncationCondition::TooLarge => ErrorKind::TruncationUnitTooLarge,
        }
    }
}

/// The per-site fault of a run-time argument rejection
/// ([`super::Error::ArgumentValue`]): either one of the sites whose live GQLSTATUS
/// is its own, or [`Self::General`] for the kind-carrying sites that keep
/// the general one. Live Neo4j (2026.09/2026.10) reports `point()`'s in-map
/// rejections under one `ArgumentError` class but a code per rejection
/// site; the classifier maps each variant to that code, so the code is
/// data the site names, never recovered from the message text. The fault
/// also fixes the detail token's [`ErrorKind`] ([`Self::kind`]), so the
/// two cannot disagree, and the variant carries no second copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentFault {
    /// The srid does not match the coordinate dimension (22N20).
    InvalidDimension,
    /// An unknown srid code or crs name (22N21).
    UnknownCrs,
    /// A latitude outside `[-90, 90]` (22N23).
    InvalidLatitude,
    /// A NaN or infinite coordinate (22N24).
    NonFiniteCoordinate,
    /// A wrong-typed argument (22N27, classified under the type family's
    /// 22G03).
    WrongType,
    /// A value past a stored range: a duration whose lanes cannot be
    /// stored, or a combined or scaled lane past `long` (22N28 under the
    /// `NumberOutOfRange` token).
    Overflow,
    /// A malformed path value — e.g. `p1 || p2` whose boundary nodes do
    /// not match (22G0Z, `data exception - malformed path`).
    MalformedPath,
    /// A site with no GQLSTATUS of its own: the detail token names `kind`
    /// and the classifier keeps the general status.
    General(ErrorKind),
}

impl ArgumentFault {
    /// The detail token's kind: a value domain, or a wrong type.
    pub fn kind(self) -> ErrorKind {
        match self {
            Self::WrongType => ErrorKind::InvalidArgumentType,
            Self::InvalidDimension
            | Self::UnknownCrs
            | Self::InvalidLatitude
            | Self::NonFiniteCoordinate
            | Self::MalformedPath => ErrorKind::InvalidArgumentValue,
            Self::Overflow => ErrorKind::NumberOutOfRange,
            Self::General(kind) => kind,
        }
    }
}
