//! avg()'s duration construction — the one module owning the four
//! component running averages the aggregate keeps and the fold that
//! answers from them. The reference engine's `AvgFunction` maintains
//! running averages of a duration's months, days, seconds and
//! sub-second nanoseconds separately (`avg += (value - avg) / count`
//! per component) and answers through
//! `DurationValue.approximate(...).normalize()` — the approximate
//! chain every tier of which truncates toward zero with its fraction
//! carried down one tier, plus an avg-only whole-days normalize that
//! keeps the days/seconds split a duration was spelled with (the
//! `mul`/`div` chain in [`super::arith::scale_duration`] does not
//! normalize, and neither does the reference engine's `*`/`/`).
//!
//! The lane recurrence itself — how the means advance per offer and
//! merge per morsel — is the avg aggregate's own policy and lives in
//! the executor's sum/avg accumulator; this module owns the accumulator's
//! lane type ([`DurationAverages`]) and the avg-specific fold steps. The
//! lane image itself — the read off the stored triple and the
//! approximate fold back — is the shared lower layer's
//! ([`super::exact::DurationFields::lanes`],
//! [`super::exact::DurationLanes::approximate`]).

use super::arith::duration_fields;
use super::exact::DurationFields;
use super::{range_err, split_seconds, Temporal, NANOS_PER_DAY, SECONDS_PER_DAY};
use crate::Result;

/// avg()'s duration lanes: the months, days, seconds and sub-second
/// nanoseconds of a duration as the four `f64` images the reference
/// engine's `AvgFunction` keeps running averages of (its own
/// `duration.get(ChronoUnit.MONTHS/DAYS/SECONDS/NANOS)` casts to
/// double). A newtype over the shared lane image
/// ([`super::exact::DurationLanes`]) — the lane set, its read off the
/// stored triple, its lane-wise seams and the approximate fold all live
/// there; this type is the executor-facing accumulator name over them:
/// [`DurationAverages::of`] fills it from one offered duration (the
/// `n == 1` form of its own average), the accumulator's field-wise
/// running means live in it, and [`average_duration`] folds it into
/// the stored triple.
#[derive(Clone, Copy, Default)]
pub struct DurationAverages(super::exact::DurationLanes);

impl DurationAverages {
    /// The tests' one lane fixture: the four running averages by named
    /// field, in the module's own vocabulary, and it lives inside the
    /// module.
    #[cfg(test)]
    pub(crate) fn lanes(months: f64, days: f64, seconds: f64, nanos: f64) -> Self {
        Self(super::exact::DurationLanes {
            months,
            days,
            seconds,
            nanos,
        })
    }

    /// The tests' one lane read: the four averages as a tuple — the read
    /// twin of [`Self::lanes`].
    #[cfg(test)]
    pub(crate) fn lane_values(self) -> (f64, f64, f64, f64) {
        (self.0.months, self.0.days, self.0.seconds, self.0.nanos)
    }

    /// One duration's components as its four lane images, through the one
    /// lane read ([`super::exact::DurationFields::lanes`]): the stored
    /// months and days, and the total nanoseconds through the floored
    /// seconds split — Neo4j's `get(SECONDS)` and `get(NANOS)` pair.
    pub fn of(t: &Temporal) -> Result<Self> {
        let f = duration_fields(t)?;
        Ok(Self::from_fields(f.months, f.days, f.nanos))
    }

    /// [`Self::of`] over a duration's already-extracted fields — the
    /// total lane read, with no variant check: a caller that has matched
    /// the `Duration` variant reads the lanes without re-proving it.
    /// Public because the lane image is private — this, [`Self::of`] and
    /// [`Self::zip`] are the whole surface.
    pub fn from_fields(months: i64, days: i64, nanos: i128) -> Self {
        Self(
            super::exact::DurationFields {
                months,
                days,
                nanos,
            }
            .lanes(),
        )
    }

    /// The two-sided lane-wise seam, delegated to the shared lane image's
    /// [`super::exact::DurationLanes::zip`]: the accumulator's offer and
    /// merge recurrences (and any later lane-wise policy) cannot drift
    /// apart or re-spell the lane set field by field.
    pub fn zip(self, other: Self, f: impl Fn(f64, f64) -> f64) -> Self {
        Self(self.0.zip(other.0, f))
    }
}

/// avg()'s answer over durations: the four component running averages
/// ([`DurationAverages`]) folded into the stored triple through the
/// reference engine's own two steps — `DurationValue.approximate` (the
/// one canonical chain, [`super::exact::DurationLanes::approximate`]) and
/// the avg-only `normalize()` that folds whole days out of the seconds
/// lane,
/// so the answer keeps the days/seconds split the inputs were spelled
/// with: averaging `[P1D, PT36H]` answers `P1DT6H`, where scaling the
/// accumulated sum by `1/n` ([`super::arith::scale_duration`], the
/// `mul`/`div` chain, which does **not** normalize) collapses the same
/// total to `PT30H`. `duration * n` and `duration / n` are unchanged —
/// the normalize step is avg's alone.
///
/// The parsers' [`super::exact::DurationTiers::finish`] is a different
/// fold on purpose: the tiers fold exact integer lanes (keeping
/// parse/construct counts above `2^53` exact), while avg and scaling
/// fold four `f64` lanes whose reference chain truncates each double on
/// its own — an exact lane would re-round the seconds average through a
/// seconds×10⁹ product the reference never takes.
pub fn average_duration(a: DurationAverages) -> Result<Temporal> {
    // approximate: the one canonical chain; its nanosecond sign fixup
    // only re-splits the total, so one checked i128 total-nanoseconds is
    // the same stored value.
    let f = a.0.approximate()?.fields();
    let total_nanos = f.nanos;
    // normalize: whole days out of the seconds lane, avg's own step. The
    // seam leaves the sub-second lane inside [0, NANOS_PER_SECOND), so
    // only the seconds fold can fire — and it folds positive spillover
    // only, as the reference does (the clamp): a negative average keeps
    // its seconds lane (`avg` of `[-P1D, -PT36H]` is `PT-30H`, not
    // `-P1DT6H`). A zero quotient's checked add/sub are the no-op.
    let (seconds, _) = split_seconds(total_nanos);
    let extra_days = i64::try_from((seconds / SECONDS_PER_DAY).max(0)).map_err(|_| range_err())?;
    // The folded total is the assembled one minus the whole days just
    // taken out of the seconds lane — one checked step, no re-join.
    DurationFields {
        days: f.days.checked_add(extra_days).ok_or_else(range_err)?,
        nanos: total_nanos
            .checked_sub(i128::from(extra_days) * NANOS_PER_DAY)
            .ok_or_else(range_err)?,
        ..f
    }
    .to_temporal()
}
