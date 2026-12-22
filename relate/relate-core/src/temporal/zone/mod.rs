//! Zone resolution: classifying a zone string, resolving an IANA zone to
//! its UTC offset at a wall clock or at a UTC instant, and the
//! [`ResolvedZone`] a `timezone` field names (ADR-0178; extracted from
//! `construct.rs` per ADR-0340). The offset grammar lives in
//! [`grammar`], the zone-name vocabulary in [`names`]; this module keeps
//! the classification, the resolvers and the map inheritance, and
//! re-exports the siblings' items so the consumers' one `zone::` path
//! never changed.

mod grammar;
mod names;

#[cfg(test)]
pub(in crate::temporal) use grammar::invalid_offset;
pub use grammar::MAX_OFFSET_SECONDS;
pub(in crate::temporal) use grammar::{
    format_offset, is_zone_designator, is_zone_designator_byte, is_zone_name_text, parse_offset,
    prefixed_zone_id, split_zone_prefix, strip_zone_prefix, ZONE_DESIGNATOR_SPELLINGS,
};
pub(in crate::temporal) use names::{zone_display, zone_from_short_name};

use chrono::{DateTime, NaiveDateTime, Offset, TimeZone};
use chrono_tz::Tz;

use crate::{Error, Result, Value};

use super::{map_temporal, Temporal};

/// How a zone string is spelled. Classified once so every consumer matches
/// on the kind instead of re-probing the string's shape: the formatting side
/// in `mod.rs` and the resolution side here cannot drift apart.
#[derive(Clone, Copy)]
pub(super) enum ZoneSpec<'a> {
    /// A tz-database region name — `Europe/Stockholm`, or one of the
    /// database's single-word names (`Japan`, `CET`, `Iran`): a *named*
    /// zone with a calendar, the reference engine's `ZoneId.of` set
    /// (ADR-0856). Membership is the one lookup [`tz_of`] answers.
    Iana(&'a str),
    /// `Z` / `z`: UTC.
    Utc,
    /// A numeric fixed-offset spelling (`+01:00`, `-0500`, …), carrying
    /// the spelling the one offset grammar reads.
    Fixed(&'a str),
    /// A `GMT`/`UTC` prefixed fixed-offset zone (`GMT+03:00`, `UTC`): a
    /// *named* zone with constant rules — the reference engine's
    /// `ZoneId.of("UTC")` family, a region id, not an offset — so the value
    /// keeps the spelling verbatim as its zone id, renders it in brackets
    /// and never identifies by the offset it denotes. Split from
    /// [`ZoneSpec::Fixed`] so a consumer reads the classification instead
    /// of re-probing the leading sign.
    Prefixed(&'a str),
    /// A spelling that names no zone: not in the tz database, or one of
    /// the short ids the reference engine keeps out of its region set
    /// (`EST`, `MST`, `HST`, [`NON_REGION_SHORT_IDS`]). No named-zone
    /// view answers it, and every seam that must name a zone refuses it
    /// with the typed unknown-zone error.
    Invalid(&'a str),
}

/// The short ids the tz database lists but the reference engine's
/// `ZoneId.of` refuses as regions (`cannot process EST`): never a named
/// zone, whatever the database says (ADR-0856).
const NON_REGION_SHORT_IDS: [&str; 3] = ["EST", "MST", "HST"];

/// The tz-database zone a region spelling names — the one lookup every
/// resolver reads, so the short ids the reference engine refuses
/// ([`NON_REGION_SHORT_IDS`]) are refused everywhere at once.
pub(in crate::temporal) fn tz_of(zone: &str) -> Option<Tz> {
    if NON_REGION_SHORT_IDS.contains(&zone) {
        return None;
    }
    zone.parse().ok()
}

/// The zone specs that complete through a written offset — never a zone
/// calendar: `Z`, a numeric offset, and a `GMT`/`UTC`-prefixed one. The
/// one statement of the offset-completable subset, so the two completion
/// sites and the resolver cannot drift on which spellings they take. A
/// prefixed spelling is *named* as well (it answers [`ZoneSpec::zone_id`]):
/// the written offset is how it resolves, not how it identifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WrittenZone {
    Utc,
    Fixed,
    Prefixed,
}

impl<'a> ZoneSpec<'a> {
    /// This spec's written-offset completion, or `None` for the named
    /// zones (the IANA resolver's — or the far-year path's rejection's —
    /// business).
    pub(super) fn written(self) -> Option<WrittenZone> {
        match self {
            ZoneSpec::Utc => Some(WrittenZone::Utc),
            ZoneSpec::Fixed(_) => Some(WrittenZone::Fixed),
            ZoneSpec::Prefixed(_) => Some(WrittenZone::Prefixed),
            ZoneSpec::Iana(_) | ZoneSpec::Invalid(_) => None,
        }
    }

    /// The tz-database name this spec denotes — the spelling a consumer
    /// re-resolves against a zone calendar (`Europe/Stockholm`, and the
    /// database's single-word names like `Iran`). Every
    /// offset-completable spelling and every invalid one answers `None`.
    /// The named-zone set [`Self::zone_id`] extends with the
    /// `GMT`/`UTC`-prefixed family, which has no calendar.
    pub(super) fn tz_name(self) -> Option<&'a str> {
        match self {
            ZoneSpec::Iana(name) => Some(name),
            _ => None,
        }
    }

    /// The named-zone id this spelling carries — the value's zone identity,
    /// the id the ISO rendering brackets and Bolt transports as the
    /// DateTimeZoneId `tz_id`: an IANA region, a single-word tz-database
    /// name (`Japan`, ADR-0856 — the transport set is the resolution set
    /// [`Self::tz_name`]), or a `GMT`/`UTC`-prefixed fixed-offset zone
    /// (the reference engine's `ZoneId.of("UTC")` family — a region id
    /// there, never a `ZoneOffset`), which the construction seams keep in
    /// their canonical spelling ([`prefixed_zone_id`]). The offset-only
    /// spellings — no zone, `Z`, a numeric offset — answer `None`, and so
    /// does an invalid spelling (it is no zone id at all).
    pub(super) fn zone_id(self) -> Option<&'a str> {
        match self {
            ZoneSpec::Iana(name) => Some(name),
            // The prefixed family is named when its tail parses — the
            // proof the canonical id and the wire need; a malformed tail
            // (`UTC+-01:00`, `GMT+x`) stays offset-only (inert beside the
            // offset, exactly as it was before the family became named),
            // and the constructor's own parse gives its typed rejection.
            ZoneSpec::Prefixed(name) if parse_offset(name).is_ok() => Some(name),
            _ => None,
        }
    }
}

/// A `GMT`/`UTC` prefixed fixed-offset spelling (`GMT`, `UTC`,
/// `GMT+03:00`, `UTC-05:30`).
fn is_prefixed_fixed_offset(z: &str) -> bool {
    strip_zone_prefix(z)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('+') || rest.starts_with('-'))
}

pub(super) fn zone_kind(z: &str) -> ZoneSpec<'_> {
    // A region name — slashed or single-word — is a zone only when the
    // tz database lists it ([`tz_of`]); anything else is the invalid
    // spelling, so no consumer ever sees a "named" zone it cannot resolve.
    let region = || {
        if tz_of(z).is_some() {
            ZoneSpec::Iana(z)
        } else {
            ZoneSpec::Invalid(z)
        }
    };
    if z.contains('/') {
        region()
    } else if is_zone_designator(z) {
        ZoneSpec::Utc
    } else if z.starts_with('+') || z.starts_with('-') {
        ZoneSpec::Fixed(z)
    } else if is_prefixed_fixed_offset(z) {
        ZoneSpec::Prefixed(z)
    } else {
        region()
    }
}

/// Why an IANA wall clock could not be resolved to a UTC offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneError {
    /// `zone` does not name a zone in the engine's IANA database.
    UnknownZone,
    /// `local` falls in a DST gap: the wall clock never occurs in `zone`.
    NonexistentWallTime,
}

/// The outcome of resolving a wall clock in an IANA zone — chrono's
/// `LocalResult` under a typed name so its two consumers (the resolver
/// [`zone_offset_at`] and the zoned-literal parse) match on one vocabulary
/// and cannot drift when a new outcome appears.
pub(super) enum LocalResolution {
    /// Exactly one instant maps to the wall clock.
    Unique(DateTime<Tz>),
    /// A DST fall-back overlap: the wall clock occurs twice.
    Ambiguous {
        earlier: DateTime<Tz>,
        later: DateTime<Tz>,
    },
    /// A DST gap: the wall clock never occurs in the zone.
    None,
}

impl LocalResolution {
    /// The one ADR-0178 overlap fold: a unique wall clock is itself, a DST
    /// overlap keeps its earliest (pre-transition) occurrence, a gap has
    /// none — each caller maps `None` to its own error.
    pub(super) fn earliest(self) -> Option<DateTime<Tz>> {
        match self {
            LocalResolution::Unique(dt) => Some(dt),
            LocalResolution::Ambiguous { earlier, .. } => Some(earlier),
            LocalResolution::None => None,
        }
    }
}

/// Resolve the wall clock `local` in `tz` — the one call site of chrono's
/// `from_local_datetime`. Each consumer spells its own policy on the
/// outcome: [`zone_offset_at`] keeps the earliest occurrence (ADR-0178),
/// and the zoned-literal parse adds its supplied offset's disambiguation
/// on top of that earliest rule.
pub(super) fn resolve_local(tz: Tz, local: NaiveDateTime) -> LocalResolution {
    match tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(dt) => LocalResolution::Unique(dt),
        chrono::LocalResult::Ambiguous(earlier, later) => {
            LocalResolution::Ambiguous { earlier, later }
        }
        chrono::LocalResult::None => LocalResolution::None,
    }
}

/// How a zone string resolves: through its tz-database calendar, or — the
/// `GMT`/`UTC`-prefixed family only — as the constant offset the one
/// offset grammar reads. The reference engine's `ZoneId.of("UTC")` family
/// has fixed rules, so its offset never depends on the wall clock or the
/// instant. The one classification preamble both exported resolvers
/// share, so the accepted spelling set cannot drift between the
/// wall-clock and instant readings.
enum ZoneRules {
    Calendar(Tz),
    Fixed(i32),
}

impl ZoneRules {
    /// The offset at one reading — the one spelling of the `Fixed`/`Calendar`
    /// policy, so the two exported resolvers answer through it and never
    /// re-split the pair.
    fn offset_at(self, at: IanaAt) -> std::result::Result<i32, ZoneError> {
        match self {
            // A fixed-rules zone has no gap and no overlap; its offset is
            // the wall clock's at every reading.
            ZoneRules::Fixed(offset) => Ok(offset),
            ZoneRules::Calendar(tz) => match at {
                IanaAt::Local(local) => resolve_local(tz, local)
                    .earliest()
                    .ok_or(ZoneError::NonexistentWallTime)
                    .map(|dt| dt.offset().fix().local_minus_utc()),
                IanaAt::Utc(utc) => Ok(offset_at_utc(tz, utc)),
            },
        }
    }
}

fn zone_rules(zone: &str) -> std::result::Result<ZoneRules, ZoneError> {
    match zone_kind(zone) {
        // The `GMT`/`UTC`-prefixed family — a named zone with fixed rules —
        // resolves as its constant offset through the one offset grammar,
        // exactly as [`resolved_zone`] reads it: a `tz_id` of `"UTC"` or
        // `"GMT+03:00"` (a real reference-engine value) decodes, where the
        // bare written spellings below are not zone ids. The prefix probe
        // is case-insensitive, so a mixed-case `tz_id` resolves too — the
        // lenient side of the reference decoder's case-sensitive
        // `ZoneId.of`.
        ZoneSpec::Prefixed(_) => parse_offset(zone)
            .map(ZoneRules::Fixed)
            .map_err(|_| ZoneError::UnknownZone),
        // The tz-database names — IANA regions and the single-word
        // spellings — resolve through their calendar.
        ZoneSpec::Iana(_) => tz_of(zone)
            .map(ZoneRules::Calendar)
            .ok_or(ZoneError::UnknownZone),
        // A spelling that names no zone (ADR-0856), and `Z` or a numeric
        // offset, which are not zone ids either: a wire `tz_id` names a
        // zone (ADR-0177 item 4), and the offset-only spellings travel as
        // the DateTime structure's own offset field.
        ZoneSpec::Invalid(_) | ZoneSpec::Utc | ZoneSpec::Fixed(_) => Err(ZoneError::UnknownZone),
    }
}

/// Resolve the wall clock `local` in `zone` to its UTC offset in
/// seconds (ADR-0178).
///
/// A unique wall time yields its offset; a DST overlap yields the earliest
/// (pre-transition) occurrence's offset. An unknown `zone` name and a wall
/// time inside a DST gap are the two error outcomes.
pub fn zone_offset_at(zone: &str, local: NaiveDateTime) -> std::result::Result<i32, ZoneError> {
    zone_rules(zone)?.offset_at(IanaAt::Local(local))
}

/// The zone-id decoders' one classification, wall-clock form: the offset
/// at the local wall clock and the canonical zone id from the same
/// resolution (ADR-0177, ADR-0856), so a caller stores what it resolved
/// instead of re-classifying the spelling. `zone_rules` admits only the
/// named set, so the id read cannot miss.
pub fn zone_offset_and_id_at(
    zone: &str,
    local: NaiveDateTime,
) -> std::result::Result<(i32, String), ZoneError> {
    zone_offset_and_id(zone, IanaAt::Local(local))
}

/// The UTC-instant twin of [`zone_offset_and_id_at`], as
/// [`zone_offset_at_utc`] is [`zone_offset_at`]'s.
pub fn zone_offset_and_id_utc(
    zone: &str,
    utc: NaiveDateTime,
) -> std::result::Result<(i32, String), ZoneError> {
    zone_offset_and_id(zone, IanaAt::Utc(utc))
}

/// The one classification both public forms share.
fn zone_offset_and_id(zone: &str, at: IanaAt) -> std::result::Result<(i32, String), ZoneError> {
    let rules = zone_rules(zone)?;
    let id = canonical_zone_id(zone)?.expect("zone_rules admitted a named zone");
    Ok((rules.offset_at(at)?, id))
}

/// How a wall clock stands in an IANA zone, before a caller applies its
/// policy. [`resolve_local`] folds a gap into `None`; construction needs the
/// two offsets on either side to shift the clock forward (Neo4j's
/// `ZonedDateTime` rule), so they are carried here.
enum WallClock {
    /// Exactly one offset maps to the wall clock.
    Unique { offset: i32 },
    /// A DST fall-back overlap: the wall clock occurs twice.
    Ambiguous { earlier: i32, later: i32 },
    /// A DST gap: `local` never occurs; the zone's offset steps from
    /// `before` to `after` across the transition.
    Gap { before: i32, after: i32 },
}

/// How a wall clock resolves against its zone — the one typed policy every
/// wall-clock resolver consults instead of re-spelling the earlier/later
/// match. Its main decision is which occurrence of a DST overlap (a wall
/// clock that occurs twice) is kept; [`Self::admits_unique`] and
/// [`Self::shifts_gap`] answer the two other questions a `Require`d offset
/// changes, so the resolver never re-matches variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlapPolicy {
    /// The earliest (pre-transition) occurrence (ADR-0178): the rule for a
    /// wall clock that names no offset of its own — a zoned literal
    /// without one, and a component constructor.
    Earliest,
    /// The occurrence at this offset when it is one of the two (a source
    /// `datetime`'s stored offset), else the earliest.
    Prefer(i32),
    /// Only the occurrence at this offset (an offset written beside a
    /// bracketed zone); another offset is ambiguous.
    Require(i32),
}

impl OverlapPolicy {
    /// Whether a wall clock that occurs once, at `offset`, is accepted: only
    /// a [`Self::Require`]d offset can contradict the zone's own.
    pub(super) fn admits_unique(self, offset: i32) -> bool {
        match self {
            Self::Require(want) => want == offset,
            Self::Earliest | Self::Prefer(_) => true,
        }
    }

    /// Whether a wall clock inside a DST gap (it never occurs) may shift
    /// forward: an explicit [`Self::Require`]d offset cannot name it.
    pub(super) fn shifts_gap(self) -> bool {
        !matches!(self, Self::Require(_))
    }

    /// The offset of the occurrence this policy keeps, or `None` when the
    /// overlap is ambiguous under it.
    pub(super) fn pick(self, earlier: i32, later: i32) -> Option<i32> {
        match self {
            Self::Earliest => Some(earlier),
            Self::Prefer(want) if want == later => Some(later),
            Self::Prefer(_) => Some(earlier),
            Self::Require(want) if want == earlier || want == later => Some(want),
            Self::Require(_) => None,
        }
    }

    /// The policy a zoned literal's named-zone resolution takes, from the
    /// offset the body supplied beside its bracket: a supplied one
    /// requires the zone's own occurrence of the wall clock (never
    /// silently replaced), none supplied resolves an overlap at its
    /// earliest (pre-transition) occurrence — and a gap shifts forward
    /// only when none was written ([`Self::shifts_gap`]). The selection
    /// lives beside the policy set it chooses from, not at the literal.
    pub(super) fn for_literal(supplied: Option<i32>) -> Self {
        supplied.map_or(Self::Earliest, Self::Require)
    }
}

/// The offset at a UTC instant, without the wall-clock resolution policy.
fn offset_at_utc(tz: Tz, utc: NaiveDateTime) -> i32 {
    tz.from_utc_datetime(&utc).offset().fix().local_minus_utc()
}

/// Classify `local` in `zone` (the wall-clock twin of
/// [`zone_offset_at_utc`]). An unknown zone name is the only error; a gap
/// carries the offsets on either side so a caller can shift forward.
fn wall_clock(zone: &str, local: NaiveDateTime) -> Result<WallClock> {
    let tz = tz_of(zone).ok_or_else(|| unknown_zone_err(zone))?;
    Ok(match resolve_local(tz, local) {
        LocalResolution::Unique(dt) => WallClock::Unique {
            offset: dt.offset().fix().local_minus_utc(),
        },
        LocalResolution::Ambiguous { earlier, later } => WallClock::Ambiguous {
            earlier: earlier.offset().fix().local_minus_utc(),
            later: later.offset().fix().local_minus_utc(),
        },
        LocalResolution::None => {
            // The transition is within the gap around `local`; transitions
            // are months apart, so ±15h on the UTC timeline lands on either
            // side of it.
            let before = local
                .checked_sub_signed(chrono::Duration::hours(15))
                .map(|probe| offset_at_utc(tz, probe))
                .ok_or_else(super::range_err)?;
            let after = local
                .checked_add_signed(chrono::Duration::hours(15))
                .map(|probe| offset_at_utc(tz, probe))
                .ok_or_else(super::range_err)?;
            WallClock::Gap { before, after }
        }
    })
}

/// The one spelling of a supplied offset contradicting its zone's own.
pub(super) fn zone_offset_mismatch(zone: &str) -> Error {
    Error::ty(format!("Timezone and offset do not match: {zone}"))
}

/// Resolve a wall clock the way Neo4j's constructors do: a unique time
/// stands (under [`OverlapPolicy::Require`] its offset must be the supplied
/// one, else [`zone_offset_mismatch`]); an overlap picks its occurrence by
/// `overlap` (a `Require`d offset naming neither occurrence is the
/// ambiguous-datetime error); a gap
/// shifts the wall clock forward by the gap and resolves at the
/// post-transition offset (`datetime('2020-03-29T02:30[Europe/Stockholm]')`
/// is `03:30+02:00`) — except under `Require`, where an explicit offset
/// cannot name a wall clock that never occurs (ambiguous-datetime error).
/// Returns the resolved wall clock and its offset.
pub(super) fn resolve_wall_forward(
    zone: &str,
    local: NaiveDateTime,
    overlap: OverlapPolicy,
) -> Result<(NaiveDateTime, i32)> {
    match wall_clock(zone, local)? {
        WallClock::Unique { offset } if overlap.admits_unique(offset) => Ok((local, offset)),
        WallClock::Unique { .. } => Err(zone_offset_mismatch(zone)),
        WallClock::Ambiguous { earlier, later } => {
            let offset = overlap
                .pick(earlier, later)
                .ok_or_else(ambiguous_datetime_err)?;
            Ok((local, offset))
        }
        WallClock::Gap { .. } if !overlap.shifts_gap() => Err(ambiguous_datetime_err()),
        WallClock::Gap { before, after } => {
            let shift = after - before;
            if shift <= 0 {
                return Err(ambiguous_datetime_err());
            }
            let shifted = local
                .checked_add_signed(chrono::Duration::seconds(i64::from(shift)))
                .ok_or_else(super::range_err)?;
            // The shifted clock must now be a unique post-transition time;
            // anything else means the probe did not bracket one gap.
            match wall_clock(zone, shifted)? {
                WallClock::Unique { offset } if offset == after => Ok((shifted, offset)),
                _ => Err(ambiguous_datetime_err()),
            }
        }
    }
}

/// Resolve a wall clock at a datetime pair's frame — the construction
/// rule (ADR-0178) over the frame's two shapes: a tz-database
/// `calendar` (a [`calendar_zone`] reading) resolves the wall clock the
/// way [`resolve_wall_forward`] does — a DST gap shifts the clock
/// forward by the gap, an overlap picks its occurrence by `overlap` —
/// and an offset-completable spelling (`None`) carries no calendar to
/// re-resolve against, so the wall clock and the frame's fixed `offset`
/// stand. Returns the resolved wall clock and its offset: the one
/// frame-wall policy the additive family's civil steps
/// ([`super::arith`], [`OverlapPolicy::Prefer`] the value's own offset)
/// and the difference family's naive side ([`super::between`],
/// [`OverlapPolicy::Earliest`] — a wall clock that names no offset of
/// its own, the reference engine's `ZonedDateTime.of`) both apply.
pub(super) fn resolve_frame(
    local: NaiveDateTime,
    calendar: Option<&str>,
    offset: i32,
    overlap: OverlapPolicy,
) -> Result<(NaiveDateTime, i32)> {
    match calendar {
        Some(zone) => resolve_wall_forward(zone, local, overlap),
        None => Ok((local, offset)),
    }
}

/// Resolve the named zone `zone` at the UTC instant `utc` to its UTC offset
/// in seconds (ADR-0329, ADR-0340). Unlike a wall clock
/// ([`zone_offset_at`]), an instant is never ambiguous, so an unknown zone
/// is the only failure (`ZoneError::NonexistentWallTime` is unreachable
/// here). The Bolt DateTimeZoneIdUTC decoder and UTC-instant zone
/// conversion share this rule.
pub fn zone_offset_at_utc(zone: &str, utc: NaiveDateTime) -> std::result::Result<i32, ZoneError> {
    zone_rules(zone)?.offset_at(IanaAt::Utc(utc))
}

/// The named-zone id a `Temporal::DateTime` zone carries, or `None` for an
/// offset-only zone (no zone, `Z`, a numeric offset, any other spelling).
/// The typed classification behind the Bolt DateTime vs DateTimeZoneId
/// struct choice (ADR-0325), the ISO suffix's bracket (the reference engine
/// renders a named zone id back: `…Z[UTC]`, `…+01:00[Europe/Stockholm]`)
/// and the `=` zone identity ([`ZoneId`]) — on the same [`zone_kind`] rule
/// every consumer reads — [`ZoneSpec::zone_id`]'s Option-reading, the
/// transport set, whose tz-database part is the resolution set
/// ([`ZoneSpec::tz_name`], single-word names included, ADR-0856).
pub fn zone_region(zone: Option<&str>) -> Option<&str> {
    zone.map(zone_kind).and_then(ZoneSpec::zone_id)
}

/// The canonical named-zone id a zone spelling names — the
/// `GMT`/`UTC`-prefixed family in its canonical spelling
/// ([`prefixed_zone_id`]), a tz-database name verbatim — `Ok(None)` for an
/// offset-only spelling, and the typed unknown-zone error for a spelling
/// that names no zone (ADR-0856: never `Some`, never a silent `None`);
/// it agrees with [`zone_region`] on every spelling a value can carry.
/// The decode-side seams — Bolt's DateTimeZoneId
/// `tz_id`, the FFI zone argument — store this id, so one zone keeps one
/// identity whatever casing the wire carried: a value built from a
/// mixed-case spelling renders, compares and re-encodes as the canonical
/// id, the form the reference engine's `ZoneId.of` decodes.
pub fn canonical_zone_id(zone: &str) -> std::result::Result<Option<String>, ZoneError> {
    let spec = zone_kind(zone);
    if let ZoneSpec::Invalid(_) = spec {
        return Err(ZoneError::UnknownZone);
    }
    // The named-zone set is [`ZoneSpec::zone_id`]'s alone — a malformed
    // `GMT`/`UTC`-prefixed tail is offset-only here exactly as it is for
    // [`zone_region`] and the `.timezone` accessor.
    Ok(spec.zone_id().map(|id| match spec {
        ZoneSpec::Prefixed(_) => prefixed_zone_id(id),
        _ => id.to_string(),
    }))
}

/// The canonical spelling of a **stored** zone id — the prefixed family
/// through [`prefixed_zone_id`], every other spelling verbatim (an IANA
/// region, a numeric offset the pattern formatter's zone-id fields read,
/// `Z`): the one canonicalization the value-entry seams
/// (`convert::cypher_to_value`, the Arrow named-zone arm) apply, so a
/// zone string reaching the engine's values from a model, a wire or a
/// reader renders, compares and re-encodes as the id the engine's own
/// constructors would have kept.
pub fn canonical_stored_zone(zone: &str) -> String {
    match zone_kind(zone) {
        ZoneSpec::Prefixed(spelling) => prefixed_zone_id(spelling),
        _ => zone.to_string(),
    }
}

/// The tz-database region a zone spelling names — the spellings that
/// resolve through [`iana_offset_at`] and so carry a zone calendar a
/// consumer re-resolves against (`Europe/Stockholm`, and the database's
/// single-word names like `Iran`). Every offset-only spelling — no zone,
/// `Z`, a numeric offset — and every `GMT`/`UTC`-prefixed one answers
/// `None`: it has a constant offset and no calendar.
/// [`ZoneSpec::tz_name`]'s Option-reading, for the values that carry their
/// zone as a string.
pub(super) fn calendar_zone(zone: Option<&str>) -> Option<&str> {
    zone.map(zone_kind).and_then(ZoneSpec::tz_name)
}

/// The reading an IANA zone offset is resolved at: a local wall-clock time
/// (constructing a zoned value from local fields) or a UTC instant
/// (converting an already-UTC value into the zone). The one discriminator
/// [`offset_from_map`] takes, so the map probe exists once.
pub(super) enum IanaAt {
    Local(NaiveDateTime),
    Utc(NaiveDateTime),
}

/// The one spelling of the "ambiguous datetime" failure: a wall clock a DST
/// overlap leaves ambiguous, or one a DST gap never produces. The resolver's
/// [`ZoneError::NonexistentWallTime`] outcome and the zoned-literal parse
/// arms all consult it, so the text cannot drift (ADR-0178, ADR-0340).
pub(super) fn ambiguous_datetime_err() -> Error {
    Error::ty("ambiguous datetime")
}

/// The one spelling of the "unknown timezone" failure: a zone name the tz
/// database does not carry. Both readings of the name — the resolver's
/// [`ZoneError::UnknownZone`] outcome and the zoned-literal parse — consult
/// it, so the text cannot drift (ADR-0178, ADR-0340).
pub(super) fn unknown_zone_err(zone: &str) -> Error {
    Error::ty(format!("unknown timezone '{zone}'"))
}

/// One failure vocabulary for both readings: the resolver's typed outcome
/// mapped back to this path's message (ADR-0178, ADR-0340). The engine's
/// zoned-datetime arithmetic reads the UTC arm after its sub-day step.
pub(super) fn iana_offset_at(zone: &str, at: IanaAt) -> Result<i32> {
    let resolved = match at {
        IanaAt::Local(local) => zone_offset_at(zone, local),
        IanaAt::Utc(utc) => zone_offset_at_utc(zone, utc),
    };
    resolved.map_err(|e| match e {
        ZoneError::UnknownZone => unknown_zone_err(zone),
        ZoneError::NonexistentWallTime => ambiguous_datetime_err(),
    })
}

/// The zone a pair with a `datetime` side is read in — the zoned
/// operand's own zone-ness, the start's when both are zoned: the
/// tz-database `calendar` its zone spelling resolves through (the
/// resolution set: an IANA region or one of the database's single-word
/// names), or — `None`, an offset-completable spelling — its own fixed
/// `offset`.
#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub(super) calendar: Option<&'a str>,
    pub(super) offset: i32,
}

impl Frame<'_> {
    /// The wall clock the UTC instant `utc` reads at this frame. The
    /// offset is the one [`frame_offset_at_utc`] policy the additive
    /// family's sub-day tail shares — an instant names exactly one offset
    /// in a calendar zone, so no gap or overlap policy applies — and the
    /// end operand's instant reaches the calendar pair through here.
    pub(super) fn wall_at(self, utc: NaiveDateTime) -> Option<NaiveDateTime> {
        let offset = frame_offset_at_utc(self.calendar, self.offset, utc).ok()?;
        add_offset(utc, offset).ok()
    }
}

/// The offset a datetime pair's frame names at the UTC instant `utc`:
/// the tz-database `calendar`'s own reading — an instant names exactly
/// one offset in a calendar zone, never a gap or overlap — or, for an
/// offset-completable spelling (`None`), the `fallback` offset, the
/// value's own. The one frame-offset policy the additive family's
/// sub-day tail ([`super::arith`]) and the difference family's
/// end-instant re-expression ([`super::between`]) both read, so the
/// frame cannot select two different offsets in the two directions.
pub(super) fn frame_offset_at_utc(
    calendar: Option<&str>,
    fallback: i32,
    utc: NaiveDateTime,
) -> Result<i32> {
    match calendar {
        Some(zone) => iana_offset_at(zone, IanaAt::Utc(utc)),
        None => Ok(fallback),
    }
}

/// The offset and zone a `timezone` field (or an inherited source) names:
/// the domain concept the constructors carry between signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedZone {
    /// UTC offset in seconds.
    pub(super) offset: i32,
    /// The zone spelling to keep, or `None` for an offset-only source.
    pub(super) zone: Option<String>,
}

impl ResolvedZone {
    /// UTC with zone `Z`: the documented default when no zone is named.
    pub(super) fn utc() -> Self {
        Self {
            offset: 0,
            zone: Some("Z".into()),
        }
    }
}

/// The [`ResolvedZone`] a classified zone spelling names at `at` — the one
/// zone-resolution seam: the tz-database specs ([`ZoneSpec::tz_name`]'s
/// set) resolve through the tz database, and every written spelling
/// ([`ZoneSpec::written`]'s set, the exact complement) is a constant
/// offset — `Z` keeps the canonical UTC spelling, a numeric one is
/// offset-only, and a `GMT`/`UTC`-prefixed one keeps its canonical
/// id, each read by the one offset grammar. A
/// consumer with a wall clock reads [`offset_from_map_local`]; this seam
/// itself never shifts one.
fn resolved_zone(spec: ZoneSpec<'_>, at: IanaAt) -> Result<ResolvedZone> {
    Ok(match spec {
        ZoneSpec::Iana(name) => ResolvedZone {
            offset: iana_offset_at(name, at)?,
            zone: Some(String::from(name)),
        },
        ZoneSpec::Invalid(name) => return Err(unknown_zone_err(name)),
        ZoneSpec::Utc => ResolvedZone::utc(),
        // A numeric spelling keeps its text as the stored zone: the
        // identity, the ISO suffix and the wire classify it offset-only
        // (`zone_id` answers `None`), while the pattern formatter's
        // zone-id fields read the spelling it wrote.
        ZoneSpec::Fixed(spelling) => ResolvedZone {
            offset: parse_offset(spelling)?,
            zone: Some(String::from(spelling)),
        },
        ZoneSpec::Prefixed(spelling) => ResolvedZone {
            offset: parse_offset(spelling)?,
            zone: Some(prefixed_zone_id(spelling)),
        },
    })
}

/// The [`ResolvedZone`] a `timezone` string names, resolved at `at`: the
/// single `zone_kind` match behind [`offset_from_map`].
pub(super) fn offset_for_zone(z: &str, at: IanaAt) -> Result<ResolvedZone> {
    resolved_zone(zone_kind(z), at)
}

/// The [`ResolvedZone`] a map's `timezone` field names, resolved at `at`
/// (ADR-0340): the one map entry point, for both the local wall-clock and
/// the UTC-instant readings ([`IanaAt`]). A caller with no instant of its
/// own states the `now()` it resolves the zone at. A missing field is the
/// documented UTC default; a present but non-string value is a typed error,
/// never a silent default.
pub(super) fn offset_from_map(m: &crate::value::ValueMap, at: IanaAt) -> Result<ResolvedZone> {
    match m.get("timezone") {
        None => Ok(ResolvedZone::utc()),
        Some(Value::String(z)) => offset_for_zone(z, at),
        Some(_) => Err(Error::argument_error("timezone must be STRING")),
    }
}

/// A map's inherited zone source: the [`ResolvedZone`] plus
/// the overlap policy its construction fact fixes. Only a `datetime` field's
/// stored offset is authoritative for a DST overlap (Neo4j's
/// `datetime({datetime: x})` keeps `x`'s offset, while
/// `datetime({date: x, time: x})` resolves the new wall clock at the zone's
/// earliest occurrence).
struct SourceZone {
    zone: ResolvedZone,
    overlap: OverlapPolicy,
}

/// The [`SourceZone`] a map's inherited source contributes, probing the
/// `time` and `datetime` fields in that order: `Time` contributes its
/// offset only, `DateTime` contributes its offset plus zone, and any other
/// value yields `None` (no inheritable source). [`apply_timezone`] resolves
/// the zone at the local wall clock when the map names its own timezone.
fn source_offset_zone(m: &crate::value::ValueMap) -> Option<SourceZone> {
    for k in ["time", "datetime"] {
        if let Some(t) = map_temporal(m, k) {
            // Only a `datetime` field's stored offset is authoritative for a
            // DST overlap; every other source resolves at the earliest.
            let (offset, zone, overlap) = match (k, t) {
                (_, Temporal::Time { offset, .. }) => (*offset, None, OverlapPolicy::Earliest),
                ("datetime", Temporal::DateTime { offset, zone, .. }) => {
                    (*offset, zone.clone(), OverlapPolicy::Prefer(*offset))
                }
                (_, Temporal::DateTime { offset, zone, .. }) => {
                    (*offset, zone.clone(), OverlapPolicy::Earliest)
                }
                _ => continue,
            };
            return Some(SourceZone {
                zone: ResolvedZone { offset, zone },
                overlap,
            });
        }
    }
    None
}

/// `utc + offset seconds` is the zone's wall clock at the UTC instant `utc`,
/// erroring instead of panicking when the result would fall outside chrono's
/// range. The additive twin of [`sub_offset`].
pub(super) fn add_offset(utc: NaiveDateTime, offset: i32) -> Result<NaiveDateTime> {
    utc.checked_add_signed(chrono::Duration::seconds(i64::from(offset)))
        .ok_or_else(super::range_err)
}

/// `local - offset seconds`, erroring instead of panicking when the result
/// would fall outside chrono's range.
pub(super) fn sub_offset(local: NaiveDateTime, offset: i32) -> Result<NaiveDateTime> {
    local
        .checked_sub_signed(chrono::Duration::seconds(i64::from(offset)))
        .ok_or_else(super::range_err)
}

/// `(utc, zone)` after inheriting or converting a map timezone. The
/// inherited source is derived from the same map ([`source_offset_zone`]),
/// so callers never thread it.
pub(super) fn apply_timezone(
    local: NaiveDateTime,
    m: &crate::value::ValueMap,
) -> Result<(NaiveDateTime, ResolvedZone)> {
    match source_offset_zone(m) {
        Some(src) => {
            // Resolve the source zone at the local wall clock; an explicitly
            // named zone then reads that instant, else the source keeps its
            // own offset and zone.
            let (local, offset) = source_wall(&src, local)?;
            let utc = sub_offset(local, offset)?;
            if m.contains_key("timezone") {
                return Ok((utc, offset_from_map(m, IanaAt::Utc(utc))?));
            }
            Ok((
                utc,
                ResolvedZone {
                    offset,
                    zone: src.zone.zone,
                },
            ))
        }
        // No inherited source: the map's own `timezone` (or UTC when it
        // names none) resolves the wall clock.
        None => {
            let (local, resolved) = offset_from_map_local(m, local)?;
            Ok((sub_offset(local, resolved.offset)?, resolved))
        }
    }
}

/// Resolve an inherited [`SourceZone`] at the local wall clock: a
/// tz-database zone ([`ZoneSpec::tz_name`]'s set, the single-word names
/// included, ADR-0856) resolves with [`resolve_wall_forward`] (a gap
/// shifts the clock, and a `datetime` source's offset disambiguates an
/// overlap); anything else keeps the stored offset. Returns the possibly
/// shifted wall clock and its offset.
fn source_wall(source: &SourceZone, local: NaiveDateTime) -> Result<(NaiveDateTime, i32)> {
    match source.zone.zone.as_deref().map(zone_kind) {
        Some(ZoneSpec::Iana(name)) => resolve_wall_forward(name, local, source.overlap),
        _ => Ok((local, source.zone.offset)),
    }
}

/// [`offset_from_map`]'s local-wall-clock reading for the constructors: the
/// wall clock (shifted forward when it falls in a DST gap) and the zone it
/// resolves in; an overlap resolves at its earliest occurrence.
///
/// Only an IANA region has a wall clock to shift or an overlap to
/// disambiguate; every other spelling answers through the one
/// [`resolved_zone`] seam, so `ZoneSpec::Iana` means the same thing here as
/// it does in [`offset_for_zone`] (a tz-database name, not a numeric
/// offset).
pub(super) fn offset_from_map_local(
    m: &crate::value::ValueMap,
    local: NaiveDateTime,
) -> Result<(NaiveDateTime, ResolvedZone)> {
    match m.get("timezone") {
        None => Ok((local, ResolvedZone::utc())),
        Some(Value::String(z)) => {
            let spec = zone_kind(z);
            Ok(match spec {
                ZoneSpec::Iana(name) => {
                    let (local, offset) =
                        resolve_wall_forward(name, local, OverlapPolicy::Earliest)?;
                    (
                        local,
                        ResolvedZone {
                            offset,
                            zone: Some(z.to_string()),
                        },
                    )
                }
                _ => (local, resolved_zone(spec, IanaAt::Local(local))?),
            })
        }
        Some(_) => Err(Error::argument_error("timezone must be STRING")),
    }
}
