//! The zoned-datetime literal's completion: the bracket/offset split's
//! zone spec, the shared written-zone classification, the chrono and
//! far-year civil completions, and the bracket position's region-id rule
//! (the `GMT`/`UTC`-prefixed offset-tail rejection). Extracted from
//! `parse.rs`, which keeps the literal entry surface, the body ladders
//! and the wall decodes this module completes from.

use chrono::NaiveDateTime;
use chrono_tz::Tz;

use crate::{Error, Result};

use super::parse::{chrono_year_max, chrono_year_min, ensure_zone_name_text, Seam};
use super::rejection::{invalid_timezone_value, unparseable_temporal_text};
use super::split::{split_bracket, split_date_time, split_offset};
use super::wall::{names_time_part, parse_wall, CivilWall, Wall};
use super::zone::{
    parse_offset, prefixed_zone_id, resolve_wall_forward, split_zone_prefix, sub_offset, zone_kind,
    zone_offset_mismatch, OverlapPolicy, WrittenZone,
};
use super::{CivilZonedFields, Temporal, TemporalKind};

/// The one spelling of a named zone contradicted by a supplied offset.
/// A supplied offset must name the zone's own offset at that wall clock; a
/// contradicting offset is rejected, never silently replaced by the zone's.
/// The one check every non-overlap zone arm shares.
fn check_matching_offset(zone: &str, want: Option<i32>, actual: i32) -> Result<()> {
    if want.is_some_and(|want| want != actual) {
        return Err(zone_offset_mismatch(zone));
    }
    Ok(())
}

/// The zone spec a zoned literal names — the one typed fact the
/// bracket/offset split plus the shared classification step
/// ([`written_zone`]) produce: the zone spelling (`Z`, an offset, a
/// bracketed name) beside its written-offset completion (`None` for a
/// named zone) and the offset the body supplied with it, the
/// DST-overlap disambiguator (`None` unless the split found a bracket:
/// a written spelling is its own spec, nothing to disambiguate). A
/// literal naming no zone at all carries the explicit `Z` spelling —
/// the written-`Z` completion answers the UTC reading by construction,
/// so the spec has no absent mode. Named for its fact — the literal's
/// zone spec — beside `zone.rs`'s own `ZoneSpec` spelling
/// classification, a different vocabulary.
struct LiteralZoneSpec<'a> {
    zone: &'a str,
    written: Option<WrittenZone>,
    want: Option<i32>,
}

pub(super) fn parse_zoned_dt(s: &str, seam: Seam) -> Result<Temporal> {
    let year_rule = seam.year_rule();
    // The bracket, when present, ends the body: the core is split once,
    // and the bracket decides what the offset that split finds is —
    // beside a bracket it disambiguates the wall clock inside a DST
    // overlap (`datetime('2020-10-25T02:30+01:00[Europe/Stockholm]')` is
    // the post-transition 02:30, not an error), without one it is itself
    // the zone spec. Neither split finding anything is the literal's
    // own `Z` — the UTC reading through the written-`Z` completion.
    let (core, bracket) = split_bracket(s, TemporalKind::DateTime)?;
    let (body, off) = split_offset(core);
    // The one date-time split of the body, made once here: the guard
    // below reads the time-part classification off it, and the wall
    // seam consumes the same split — the body is never split twice.
    let (date_s, time_s) = split_date_time(body);
    // The zone the literal names, bound once: the completion's spelling
    // and the guard's presence test read the one expression.
    let named = bracket.or(off);
    let zone = named.unwrap_or("Z");
    let supplied_offset = bracket.and(off);
    // The literal seam's date-only guard: a zoned literal that names its
    // zone — designator, offset, or bracket — names a time part too
    // (live-verified 2026.10.1: `datetime('2024-02-29Z')`, its lowercase
    // twin, `+01:00`, and a bracketed zone beside a date-only body all
    // answer the cannot-parse family in the reference engine), where this
    // engine read the date-only body as midnight and completed the zone
    // beside it. The zone-less date-only body keeps its UTC-midnight
    // reading, and a time-bearing body keeps every zone spelling. The
    // time-part fact is the body split's own classification
    // ([`names_time_part`], the one `wall_body_clock` states), read off the
    // one split the wall seam below consumes, so the guard and the midnight
    // completion answer the same fact. The guard answers ahead
    // of the wall decode and the zone classification, masking neither —
    // a body the wall decode would decline answers this same
    // unparseable text, and a tail or bracket error behind a date-only
    // body is the reference engine's whole-text rejection too. Only the
    // literal seam answers it: the stored decode ([`Seam::Stored`])
    // replays a text a write seam or an older engine already accepted.
    if seam == Seam::Literal && named.is_some() && !names_time_part(time_s) {
        return Err(unparseable_temporal_text(TemporalKind::DateTime));
    }
    // The wall-clock ladder the localdatetime path shares (ADR-0683):
    // chrono first, the civil fallback claiming only a far year — every
    // rejection worded on the datetime kind inside the seam — and the
    // civil completion runs only under an offset or `Z` zone spec. The
    // classified rejection answers before any zone completion, so no
    // resolution or offset error can mask it; each decoded
    // representation completes through its own delegation.
    let wall = parse_wall(TemporalKind::DateTime, date_s, time_s, year_rule)?;
    // The shared classification step, then the entry's zone-tail rule
    // answered at the bracket it governs: the Cypher literal's bracket
    // is a region-id position, the stored-value decode admits every id
    // a write seam accepted. Both answer after the wall decode and the
    // supplied offset's own parse, so neither masks their rejections.
    let (written, want) = written_zone(zone, supplied_offset)?;
    if let (Seam::Literal, Some(bracket)) = (seam, bracket) {
        reject_non_region_bracket(bracket)?;
    }
    let spec = LiteralZoneSpec {
        zone,
        written,
        want,
    };
    match wall {
        Wall::Chrono(dt) => chrono_zoned_dt(dt, spec),
        Wall::Civil(wall) => civil_zoned_dt(s, spec, wall),
    }
}

/// Complete a chrono-decoded zoned datetime — the chrono tail of
/// [`parse_zoned_dt`], the sibling its far-year civil decode
/// ([`civil_zoned_dt`]) mirrors: the zone spec's resolution and the
/// [`Temporal::DateTime`] build, on the wall clock the ladder decoded.
/// Every arm answers the same three facts — the (possibly gap-shifted)
/// wall clock, its offset, and the zone spelling to keep — and the
/// value is built once at the tail; the written-`Z` spec answers the
/// UTC reading through the same completion (`sub_offset(local, 0)` is
/// `local`).
fn chrono_zoned_dt(local: NaiveDateTime, spec: LiteralZoneSpec<'_>) -> Result<Temporal> {
    let LiteralZoneSpec {
        zone,
        written,
        want,
    } = spec;
    let (local, offset, zone_spelling) = match written {
        Some(written) => {
            let (offset, zone_spelling) = resolve_written_zone(written, zone, want)?;
            (local, offset, zone_spelling)
        }
        // A named zone resolves the wall clock's own occurrence, under
        // the literal's own policy.
        None => {
            let (local, offset) =
                resolve_wall_forward(zone, local, OverlapPolicy::for_literal(want))?;
            (local, offset, Some(zone.to_string()))
        }
    };
    Ok(Temporal::DateTime {
        utc: sub_offset(local, offset)?,
        offset,
        zone: zone_spelling,
    })
}

/// The shared classification step of a present zone spec, called once by
/// [`parse_zoned_dt`] after the wall decode (the decode's own rejections
/// keep their precedence): the offset the body supplied is parsed — its
/// own rejection answers before any zone classification — and the
/// spelling is classified. Both facts ride back in the spec, which keeps
/// only its own named-zone arm: a written spelling is `Some` (the
/// completion's uniform written arm completes it through
/// [`resolve_written_zone`], on the parsed supplied offset), a named
/// zone is `None` (the chrono path resolves it under
/// [`OverlapPolicy::for_literal`], the far-year civil path rejects it).
fn written_zone(
    z: &str,
    supplied_offset: Option<&str>,
) -> Result<(Option<WrittenZone>, Option<i32>)> {
    let want = supplied_offset.map(parse_offset).transpose()?;
    Ok((zone_kind(z).written(), want))
}

/// The bracketed zone-name position of a zoned literal names a zone
/// *region*: the reference engine parses the bracket as a region id, so a
/// spelling that names no region is rejected — a `GMT`/`UTC` prefix
/// carrying an offset tail (`GMT+2`, `UTC+02:00`) and a bare numeric
/// offset (`+02:00`, `-05`, `+0200`, `02:00`) alike — while the bare
/// prefix (`UTC`, `GMT`), the `Z` designator and every tz-database name
/// — its prefixed links (`GMT0`) included — stand. No tz-database id
/// starts with a sign or a digit, so that lead is the numeric-offset
/// spelling's whole test, and its region parse stops at index 0. A tail
/// carrying a character the zone-name grammar never admits (a colon, as
/// in `UTC+02:00` or `+02:00`) fails the literal's whole-text match — the
/// kind's unparseable-text rejection, for every bracket spelling; any
/// other tail leaves the region parse's remainder unparsed — the
/// `Invalid value for TimeZone` spelling. Runs only under [`ZoneTailRule::Reject`] (the Cypher string
/// constructor's entry): such a spelling reaches a literal's zone spec
/// only through the bracket (a written offset beside it is the body's own
/// split), so the check is the bracket position's alone — the map, wire
/// and stored-value seams that carry a prefixed zone id never answer it.
fn reject_non_region_bracket(zone: &str) -> Result<()> {
    ensure_zone_name_text(zone, TemporalKind::DateTime)?;
    let unparsed_at = match split_zone_prefix(zone) {
        Some((_, tail)) if tail.is_empty() || zone.parse::<Tz>().is_ok() => return Ok(()),
        Some((prefix, _)) => prefix.len(),
        None if zone.starts_with(|c: char| c == '+' || c == '-' || c.is_ascii_digit()) => 0,
        None => return Ok(()),
    };
    Err(invalid_timezone_value(zone, unparsed_at))
}

/// Complete a far-year zoned datetime (ADR-0683): the civil wall clock
/// plus an offset or `Z` zone spec — the two spellings whose completion
/// never runs a zone-calendar resolution. A named zone at a far year keeps
/// the rejection; the resolver is chrono-bound there.
fn civil_zoned_dt(s: &str, spec: LiteralZoneSpec<'_>, wall: CivilWall) -> Result<Temporal> {
    let CivilWall {
        year,
        month,
        day,
        time,
    } = wall;
    let LiteralZoneSpec {
        zone,
        written,
        want,
    } = spec;
    let (offset, zone_spelling) = match written {
        Some(written) => resolve_written_zone(written, zone, want)?,
        // A named zone at a far year keeps the rejection — the
        // resolver is chrono-bound there, and the civil wall
        // clock never reaches it.
        None => {
            return Err(Error::ty(format!(
                "cannot parse datetime '{s}': a named time zone needs a year within \
                 {}..={}",
                chrono_year_min(),
                chrono_year_max()
            )))
        }
    };
    Ok(Temporal::CivilZoned(Box::new(CivilZonedFields {
        year,
        month,
        day,
        time,
        offset,
        zone: zone_spelling,
    })))
}

/// The `(offset, zone spelling)` a written-offset zone spec completes to
/// — the one policy the chrono path and the far-year civil fallback
/// share: every written spelling resolves through the one offset grammar
/// with the supplied-offset check, and each variant keeps its own zone —
/// `Z` the canonical UTC spelling, a numeric offset nothing, a
/// `GMT`/`UTC`-prefixed one its canonical id.
fn resolve_written_zone(
    written: WrittenZone,
    z: &str,
    want: Option<i32>,
) -> Result<(i32, Option<String>)> {
    let offset = parse_offset(z)?;
    check_matching_offset(z, want, offset)?;
    Ok((
        offset,
        match written {
            WrittenZone::Utc => Some("Z".to_string()),
            WrittenZone::Fixed => None,
            WrittenZone::Prefixed => Some(prefixed_zone_id(z)),
        },
    ))
}
