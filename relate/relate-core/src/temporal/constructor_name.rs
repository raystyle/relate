//! The temporal constructor name vocabulary: the one classifier a
//! spelling goes through ([`Constructor::from_name`]) and the name
//! readers built on it — [`is_constructor`], [`clock_kind`],
//! [`constructor_kind`], [`accepts_pattern`], and the canonical
//! [`base_spelling`] the construction paths key on. Extracted from
//! `construct.rs` (which keeps the construction paths themselves) so
//! neither file drifts toward the 1k-line boundary as the vocabulary
//! grows.

use super::clock::ClockKind;
use super::TemporalKind;

/// The typed constructor vocabulary: a clock kind or `duration`, the one
/// non-clock constructor. Every name reader ([`is_constructor`],
/// [`clock_kind`], [`constructor_kind`], [`accepts_pattern`]) classifies
/// a spelling through [`Constructor::from_name`], so none can disagree
/// on a spelling and none allocates to compare one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Constructor {
    Clock(ClockKind),
    Duration,
}

impl Constructor {
    /// The non-clock constructor spellings and the constructor each stands
    /// for: `duration`, the one non-clock constructor, and the alias
    /// spellings. The clock constructors' base spellings are the kind
    /// table's own ([`ClockKind::from_name_ignore_case`]) and never here —
    /// `from_name` tries that table first, so the two homes cannot
    /// disagree on a spelling.
    const SPELLINGS: &'static [(&'static str, Constructor)] = &[
        ("duration", Constructor::Duration),
        ("local_time", Constructor::Clock(ClockKind::LocalTime)),
        (
            "local_datetime",
            Constructor::Clock(ClockKind::LocalDateTime),
        ),
        (
            "local_date_time",
            Constructor::Clock(ClockKind::LocalDateTime),
        ),
        ("zoned_time", Constructor::Clock(ClockKind::Time)),
        ("zoned_datetime", Constructor::Clock(ClockKind::DateTime)),
        ("zoned_date_time", Constructor::Clock(ClockKind::DateTime)),
    ];

    /// The constructor `name` spells, case-insensitively and without
    /// allocating — every table walk through the one shared
    /// case-insensitive lookup, the clock kind table first.
    fn from_name(name: &str) -> Option<Self> {
        ClockKind::from_name_ignore_case(name)
            .map(Self::Clock)
            .or_else(|| super::lookup_ignore_case(Self::SPELLINGS, name))
    }

    /// The base constructor spelling (`localdatetime`, `duration`, …).
    fn base_name(self) -> &'static str {
        match self {
            Self::Clock(kind) => kind.name(),
            Self::Duration => "duration",
        }
    }
}

/// Whether `name` is a temporal constructor spelling
/// [`super::construct::construct_named`] builds values from — a clock
/// kind or `duration`, the one non-clock
/// constructor. The one predicate the front-end's dialect gate and literal
/// folding and the executor's scan-predicate specialization consult, so
/// none can recognize a name the shared policy would not construct. The
/// alias spellings (`local_time`, …) are recognized; the clock-access
/// spellings are not constructors of arguments at all.
pub fn is_constructor(name: &str) -> bool {
    Constructor::from_name(name).is_some()
}

/// The clock kind `name` constructs, spellings canonicalized (`zoned_datetime`
/// is [`ClockKind::DateTime`]); `None` for `duration` and every non-constructor.
/// The typed form of [`is_constructor`] for a caller that decides per kind;
/// it allocates nothing, so it is safe on a per-row path.
pub fn clock_kind(name: &str) -> Option<ClockKind> {
    match Constructor::from_name(name)? {
        Constructor::Clock(kind) => Some(kind),
        Constructor::Duration => None,
    }
}

/// The temporal kind `name` constructs — a clock kind or `Duration`,
/// alias spellings canonicalized to their kind; `None` for every
/// non-constructor. The one typed form of [`is_constructor`] the static
/// validation layer reads for the family's declared result domain: one
/// temporal value or null — the type is the constructor's, not the
/// arguments', so every argument spelling qualifies. The clock-kind
/// payload renders through [`ClockKind::temporal_kind`] — the one kind
/// mapping the temporal-returning builtin classification shares — and
/// the `Duration` arm is exhaustive over the [`Constructor`] variants,
/// so the compiler forces a new variant to name its kind here, never a
/// runtime expect. The sentence vocabulary
/// ([`TemporalKind::camel_name`]) renders it, so the constructor
/// vocabulary and the sentence vocabulary cannot drift apart.
pub fn constructor_kind(name: &str) -> Option<TemporalKind> {
    Some(match Constructor::from_name(name)? {
        Constructor::Clock(kind) => kind.temporal_kind(),
        Constructor::Duration => TemporalKind::Duration,
    })
}

/// The base spelling `construct_named` and the pattern parser key on. A
/// non-constructor keeps its case-folded spelling, which both consumers
/// reject by name.
pub(super) fn base_spelling(name: &str) -> std::borrow::Cow<'static, str> {
    match Constructor::from_name(name) {
        Some(ctor) => std::borrow::Cow::Borrowed(ctor.base_name()),
        None => std::borrow::Cow::Owned(name.to_ascii_lowercase()),
    }
}

/// Whether `name` accepts the CIP-228 `(value, pattern)` form — every
/// constructor does, so this is [`is_constructor`], the one vocabulary
/// predicate.
pub fn accepts_pattern(name: &str) -> bool {
    is_constructor(name)
}
