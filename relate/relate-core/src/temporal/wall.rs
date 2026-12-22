//! The wall seam of the datetime kinds: the chrono-then-civil ladder
//! (ADR-0683) that turns a datetime body's date part and time part into
//! the one wall clock the localdatetime and zoned-literal paths share.

use chrono::{NaiveDateTime, NaiveTime};

use crate::Result;

use super::date_forms::{parse_date_flexible, DecodedDate};
use super::parse::{decode_strict_date, decode_time_of_day, YearRule};
use super::rejection::{checked_clock, unparseable_temporal_text};
use super::TemporalKind;

/// A civil wall clock — the far-year fields `civil_wall` reads and
/// `civil_zoned_dt` completes (ADR-0683): one named shape, so the wall
/// clock is decoded once at construction and never re-packed by position
/// at a use site.
pub(super) struct CivilWall {
    pub(super) year: i64,
    pub(super) month: u32,
    pub(super) day: u32,
    pub(super) time: NaiveTime,
}

/// The wall clock a datetime body names — the one chrono-then-civil
/// ladder (ADR-0683) the localdatetime and zoned-literal paths share:
/// chrono first, the civil body claiming only a year outside chrono's
/// range, both declining meaning the unparseable body, which
/// [`parse_wall`] words on the consumer's kind.
pub(super) enum Wall {
    Chrono(NaiveDateTime),
    Civil(CivilWall),
}

/// The chrono-then-civil ladder (ADR-0683) on the consumer's own kind:
/// the one clock decode first ([`wall_body_clock`] on the one split's
/// time part — empty on a date-only body or a bare trailing separator,
/// naming midnight, a declining one the kind's own unparseable-text
/// rejection), then the date representation
/// the split's date part names — the flexible date ladder
/// ([`date_forms::parse_date_flexible`], which owns the date part grammar beside
/// [`DATE_FORMS`], every year slot reading the reference engine's
/// expanded year through the one admission, its own rows answering the
/// chrono-then-civil decode) first, the civil fallback ([`civil_wall`])
/// claiming only the dashed spelling's year outside chrono's range, and
/// both declining the
/// same unparseable rejection. Only a date-time separator
/// ([`DATE_TIME_SEPARATORS`], either case — ISO 8601, as the reference
/// engine reads it) separates the date from the time: a space-separated
/// text is a rejection, never a silent rewrite, and neither part may
/// touch whitespace ([`parse_iso_typed`]'s rule). The decoded clock then
/// answers the one classify→error step both decode seams share
/// ([`checked_clock`] — the leap second first, then the
/// seconds-fraction budget), on the same kind before the wall is
/// handed on: no consumer can build the value a rejected text names,
/// the precedence between the two rejections lives in the classifier
/// alone, and every rejection — the decline and the classified alike —
/// rides the seam's one error channel.
pub(super) fn parse_wall(
    kind: TemporalKind,
    date_s: &str,
    time_s: &str,
    year_rule: YearRule,
) -> Result<Wall> {
    // The one clock decode, ahead of the ladder: the ladder below picks
    // only the date representation.
    let time = wall_body_clock(time_s).ok_or_else(|| unparseable_temporal_text(kind))?;
    let wall = match parse_date_flexible(date_s, year_rule)? {
        Some(DecodedDate::Chrono(date)) => Wall::Chrono(date.and_time(time)),
        Some(DecodedDate::Civil { year, month, day }) => Wall::Civil(CivilWall {
            year,
            month,
            day,
            time,
        }),
        // The dashed spelling's far year is the fallback's alone: the
        // ladder's dashed row reads the lenient grammar, the fallback
        // the strict one ([`decode_strict_date`]'s).
        None => Wall::Civil(
            civil_wall(date_s, time, year_rule)
                // The seam's one stated parity choice: a strict-decode
                // rejection here (an impossible calendar the lenient
                // row already declined) is the body's unparseable
                // text, not the decoder's `invalid date` — the wall
                // seam has always worded it so, and it is mapped at
                // this one site, never discarded inside the half.
                .map_err(|_| unparseable_temporal_text(kind))?
                .ok_or_else(|| unparseable_temporal_text(kind))?,
        ),
    };
    // The check only — the clock it returns is the one decoded above,
    // and the text it reads is the split's own time part, the empty
    // text of a date-only body included (its constructed midnight
    // carries no fraction to budget and no second to name).
    checked_clock(kind, time, time_s)?;
    Ok(wall)
}

/// The wall clock a datetime body's split names — the one time decode,
/// read once at the wall seam ([`parse_wall`]) ahead of the date
/// ladder, from the one split's ([`split_date_time`]) time part: an
/// empty part is midnight (a date-only body's absent part and a bare
/// trailing separator's empty part name the same wall), and any other
/// is decoded through the time-of-day ladder, its own grammar (`None`
/// is the unparseable time part, a decline never a midnight
/// substitution).
fn wall_body_clock(time: &str) -> Option<NaiveTime> {
    if !names_time_part(time) {
        return Some(NaiveTime::MIN);
    }
    decode_time_of_day(time)
}

/// Whether the split's time text names a time part — the one
/// classification [`wall_body_clock`] states: a part is named only when
/// the text is non-empty (`2024-02-29` and `2024-02-29T` both split to an
/// empty time text — the wall seam reads either as midnight). The zoned
/// literal's date-only guard (`zoned::parse_zoned_dt`) reads this same
/// fact off the one split it hands the wall seam, so the whole-literal
/// rejection and the midnight completion answer one classification — no
/// site re-derives it, and the body is split once.
pub(super) fn names_time_part(time: &str) -> bool {
    !time.is_empty()
}

/// The far-year civil half of the wall ladder (ADR-0683): the civil
/// fields a dashed date part whose year is outside chrono's range
/// names, from the clock the seam already decoded — or `None`, when
/// the date part declines and the unparseable body's rejection stands
/// at the seam. The dashed spelling alone: the flexible ladder's own
/// widened rows answer their civil fields themselves
/// ([`date_forms::parse_date_flexible`]'s), where the ladder's dashed
/// row reads the lenient grammar and this half the strict one
/// ([`decode_strict_date`]'s) — an in-range year is not the
/// fallback's to take (an in-range body reached the civil fallback
/// only because the flexible ladder declined it, and the decline
/// stands), and an impossible calendar declines the same way. The body
/// parts are the one split's ([`split_date_time`]'s); the clock
/// arrives already decoded, and the rejection classification is not
/// this half's: it happens once at the wall seam's one classify→error
/// step ([`checked_clock`]), where both halves meet.
fn civil_wall(date_s: &str, time: NaiveTime, year_rule: YearRule) -> Result<Option<CivilWall>> {
    // The date part is claimed only through the decoder's civil arm;
    // the decoder's typed rejection rides out to the seam.
    Ok(match decode_strict_date(date_s, year_rule)? {
        Some(DecodedDate::Civil { year, month, day }) => Some(CivilWall {
            year,
            month,
            day,
            time,
        }),
        Some(DecodedDate::Chrono(_)) | None => None,
    })
}
