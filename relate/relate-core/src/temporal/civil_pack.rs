//! The civil pack (ADR-0909 decision 2): a canonical date or datetime
//! string stored as a fixed big-endian integer, so within one tag the
//! integer order of the pack is the byte order of the string (the zoned
//! tag only at equal fraction width and offset spelling: `.5Z` sorts after
//! `.50Z` as text). Nothing evaluates on the packed order; it is a layout
//! property, and reads decode to the string. Anything outside the three
//! grammars returns `None` and stays an ordinary string.
//!
//! - `Date`: `YYYY-MM-DD`, 3 bytes (year 14 bits, month 4, day 5).
//! - `DateTime`: `YYYY-MM-DD` + `' '` or `'T'` + `HH:MM:SS` + optional `.`
//!   and 1-3 fraction digits, 8 bytes (separator 1, hour 5, minute 6,
//!   second 6, fraction value 10 + digit count 2).
//! - `DateTimeOffset`: the datetime grammar + `Z`, `+HH:MM` or `+HHMM` (or
//!   the `-` forms), 10 bytes (the 8 above, then the offset in minutes
//!   biased by 2048 in 12 bits and a 2-bit spelling). `-00:00` and `-0000`
//!   are outside the grammar: the minutes cannot carry the sign.

use super::date_forms::is_civil_date;

/// Which of the three grammars a pack holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CivilTag {
    Date,
    DateTime,
    DateTimeOffset,
}

impl CivilTag {
    /// The payload byte width of this tag's pack.
    pub const fn width(self) -> usize {
        match self {
            CivilTag::Date => 3,
            CivilTag::DateTime => 8,
            CivilTag::DateTimeOffset => 10,
        }
    }
}

/// A packed string: its tag and the payload bytes (`tag.width()` of them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packed {
    pub tag: CivilTag,
    buf: [u8; 10],
}

impl Packed {
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.tag.width()]
    }
}

const SPELLING_Z: u64 = 0;
const SPELLING_COLON: u64 = 1;
const SPELLING_COMPACT: u64 = 2;
const OFFSET_BIAS: i32 = 2048;

/// Pack `s` when it is exactly one of the three grammars.
pub fn pack(s: &str) -> Option<Packed> {
    let b = s.as_bytes();
    let date = parse_date(b)?;
    if b.len() == 10 {
        let v = date << 1;
        return Some(Packed::new(CivilTag::Date, &v.to_be_bytes()[5..]));
    }
    let sep = match b.get(10)? {
        b' ' => 0,
        b'T' => 1,
        _ => return None,
    };
    if b.get(13) != Some(&b':') || b.get(16) != Some(&b':') {
        return None;
    }
    let hour = digits(b, 11, 2)?;
    let minute = digits(b, 14, 2)?;
    let second = digits(b, 17, 2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let (frac, count, rest) = if b.get(19) == Some(&b'.') {
        let n = b[20..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=3).contains(&n) {
            return None;
        }
        let value = digits(b, 20, n)? * 10u64.pow(3 - n as u32);
        (value, n as u64, 20 + n)
    } else {
        (0, 0, 19)
    };
    let local = ((date << 1 | sep) << 5 | hour) << 6 | minute;
    let local = ((local << 6 | second) << 10 | frac) << 2 | count;
    let local = local << 11;
    if rest == b.len() {
        return Some(Packed::new(CivilTag::DateTime, &local.to_be_bytes()));
    }
    let (spelling, minutes) = parse_offset(&b[rest..])?;
    let tail = ((minutes + OFFSET_BIAS) as u64) << 2 | spelling;
    let mut out = [0u8; 10];
    out[..8].copy_from_slice(&local.to_be_bytes());
    out[8..].copy_from_slice(&((tail << 2) as u16).to_be_bytes());
    Some(Packed::new(CivilTag::DateTimeOffset, &out))
}

/// The longest spelling of any pack (`2010-03-13T07:37:21.123+05:30`).
pub const UNPACKED_MAX: usize = 32;

/// A write cursor over the caller's fixed buffer.
struct Out<'a> {
    buf: &'a mut [u8; UNPACKED_MAX],
    len: usize,
}

impl Out<'_> {
    fn byte(&mut self, b: u8) {
        self.buf[self.len] = b;
        self.len += 1;
    }

    /// `n` as exactly `width` zero-padded decimal digits.
    fn digits(&mut self, mut n: u64, width: usize) {
        for i in (0..width).rev() {
            self.buf[self.len + i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        self.len += width;
    }

    fn date(&mut self, y: u64, m: u64, d: u64) {
        self.digits(y, 4);
        self.byte(b'-');
        self.digits(m, 2);
        self.byte(b'-');
        self.digits(d, 2);
    }
}

/// Write the exact original string of a pack into `out` and return its
/// length, or `None` when `bytes` is not a canonical pack of `tag` (wrong
/// width, invalid field, spare bits set). Allocates nothing.
pub fn unpack(tag: CivilTag, bytes: &[u8], out: &mut [u8; UNPACKED_MAX]) -> Option<usize> {
    if bytes.len() != tag.width() {
        return None;
    }
    let mut out = Out { buf: out, len: 0 };
    if tag == CivilTag::Date {
        let v = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]) as u64;
        if v & 1 != 0 {
            return None;
        }
        let (y, m, d) = civil_fields(v >> 1)?;
        out.date(y, m, d);
        return Some(out.len);
    }
    let local = u64::from_be_bytes(bytes[..8].try_into().ok()?);
    if local & 0x7ff != 0 {
        return None;
    }
    unpack_datetime(local >> 11, &bytes[8..], &mut out)?;
    Some(out.len)
}

/// `(year, month, day)` of a 23-bit date field when it is a civil date.
fn civil_fields(date: u64) -> Option<(u64, u64, u64)> {
    let (y, m, d) = (date >> 9, (date >> 5) & 0xf, date & 0x1f);
    (y <= 9999 && is_civil_date(y as i64, m as u32, d as u32)).then_some((y, m, d))
}

fn unpack_datetime(v: u64, tail: &[u8], out: &mut Out<'_>) -> Option<()> {
    let count = v & 0x3;
    let frac = (v >> 2) & 0x3ff;
    let second = (v >> 12) & 0x3f;
    let minute = (v >> 18) & 0x3f;
    let hour = (v >> 24) & 0x1f;
    let sep = (v >> 29) & 1;
    let (y, m, d) = civil_fields(v >> 30)?;
    if hour > 23
        || minute > 59
        || second > 59
        || count > 3
        || frac > 999
        || (count == 0 && frac != 0)
        || (count > 0 && !frac.is_multiple_of(10u64.pow(3 - count as u32)))
    {
        return None;
    }
    out.date(y, m, d);
    out.byte(if sep == 0 { b' ' } else { b'T' });
    out.digits(hour, 2);
    out.byte(b':');
    out.digits(minute, 2);
    out.byte(b':');
    out.digits(second, 2);
    if count > 0 {
        out.byte(b'.');
        out.digits(frac / 10u64.pow(3 - count as u32), count as usize);
    }
    if tail.is_empty() {
        return Some(());
    }
    let tail = u16::from_be_bytes([tail[0], tail[1]]);
    if tail & 0x3 != 0 {
        return None;
    }
    let spelling = ((tail >> 2) & 0x3) as u64;
    let minutes = (tail >> 4) as i32 - OFFSET_BIAS;
    let abs = minutes.unsigned_abs() as u64;
    let (h, mm) = (abs / 60, abs % 60);
    match spelling {
        SPELLING_Z if minutes == 0 => out.byte(b'Z'),
        SPELLING_COLON | SPELLING_COMPACT if h < 24 => {
            out.byte(if minutes < 0 { b'-' } else { b'+' });
            out.digits(h, 2);
            if spelling == SPELLING_COLON {
                out.byte(b':');
            }
            out.digits(mm, 2);
        }
        _ => return None,
    }
    Some(())
}

impl Packed {
    fn new(tag: CivilTag, payload: &[u8]) -> Self {
        let mut buf = [0u8; 10];
        buf[..payload.len()].copy_from_slice(payload);
        Packed { tag, buf }
    }
}

/// `YYYY-MM-DD` at the start of `b`, field-validated, as the 23-bit
/// `year << 9 | month << 5 | day`.
fn parse_date(b: &[u8]) -> Option<u64> {
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, m, d) = (digits(b, 0, 4)?, digits(b, 5, 2)?, digits(b, 8, 2)?);
    is_civil_date(y as i64, m as u32, d as u32).then_some(y << 9 | m << 5 | d)
}

/// `n` ASCII digits at `b[at..]` as a number (no sign, no padding slack).
fn digits(b: &[u8], at: usize, n: usize) -> Option<u64> {
    let part = b.get(at..at + n)?;
    part.iter()
        .all(u8::is_ascii_digit)
        .then(|| part.iter().fold(0, |acc, c| acc * 10 + u64::from(c - b'0')))
}

/// `Z`, `+HH:MM`, `+HHMM` (or `-`) as `(spelling, signed minutes)`.
fn parse_offset(t: &[u8]) -> Option<(u64, i32)> {
    if t == b"Z" {
        return Some((SPELLING_Z, 0));
    }
    let sign = match t.first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (spelling, hour, minute) = match t.len() {
        6 if t[3] == b':' => (SPELLING_COLON, digits(t, 1, 2)?, digits(t, 4, 2)?),
        5 => (SPELLING_COMPACT, digits(t, 1, 2)?, digits(t, 3, 2)?),
        _ => return None,
    };
    let minutes = (hour * 60 + minute) as i32;
    if hour > 23 || minute > 59 || (sign < 0 && minutes == 0) {
        return None;
    }
    Some((spelling, sign * minutes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The spelling of a pack, through the allocation-free `unpack`.
    fn unpacked(tag: CivilTag, bytes: &[u8]) -> Option<String> {
        let mut buf = [0u8; UNPACKED_MAX];
        let len = unpack(tag, bytes, &mut buf)?;
        Some(std::str::from_utf8(&buf[..len]).unwrap().to_owned())
    }

    fn roundtrips(s: &str, tag: CivilTag) {
        let p = pack(s).unwrap_or_else(|| panic!("{s} should pack"));
        assert_eq!(p.tag, tag);
        assert_eq!(p.as_bytes().len(), tag.width());
        assert_eq!(unpacked(p.tag, p.as_bytes()).as_deref(), Some(s));
    }

    #[test]
    fn the_three_tags_round_trip_their_spellings() {
        roundtrips("2010-03-13", CivilTag::Date);
        roundtrips("2010-03-13 07:37:21", CivilTag::DateTime);
        roundtrips("2010-03-13T07:37:21.5", CivilTag::DateTime);
        roundtrips("2010-03-13T07:37:21.500", CivilTag::DateTime);
        roundtrips("2010-03-13T07:37:21.718+0000", CivilTag::DateTimeOffset);
        roundtrips("2010-03-13T07:37:21Z", CivilTag::DateTimeOffset);
        roundtrips("2010-03-13T07:37:21+00:00", CivilTag::DateTimeOffset);
        roundtrips("2010-03-13 07:37:21-05:30", CivilTag::DateTimeOffset);
    }

    #[test]
    fn strings_outside_the_grammar_are_rejected() {
        for s in [
            "2010-3-13",
            "2010-03-1",
            "2010-03-13T7:37:21",
            "2010-03-13T07:37:60",
            "2010-03-13T24:00:00",
            "2023-02-29",
            "2010-03-13T07:37:21.1234",
            "2010-03-13T07:37:21.",
            "2010-03-13T07:37:21[Europe/Paris]",
            "2010-03-13T07:37:21+01",
            "2010-03-13T07:37:21-00:00",
            "2010-03-13T07:37:21 Z",
            "2010-03-13t07:37:21",
            "+010-03-13",
            "",
        ] {
            assert!(pack(s).is_none(), "{s} must not pack");
        }
        assert!(pack("2024-02-29").is_some());
    }

    #[test]
    fn fraction_and_separator_order_as_bytes() {
        let key = |s: &str| pack(s).unwrap().as_bytes().to_vec();
        let base = "2010-03-13T07:37:21";
        let order = [
            base.to_string(),
            format!("{base}.0"),
            format!("{base}.5"),
            format!("{base}.50"),
            format!("{base}.500"),
        ];
        assert!(order.windows(2).all(|w| key(&w[0]) < key(&w[1])));
        assert!(key("2010-03-13 07:37:21") < key("2010-03-13T07:37:21"));
    }

    fn date_s() -> impl Strategy<Value = String> {
        (0u32..=9999, 1u32..=12, 1u32..=31).prop_filter_map("calendar", |(y, m, d)| {
            let s = format!("{y:04}-{m:02}-{d:02}");
            pack(&s).map(|_| s)
        })
    }

    fn datetime_s(zone: bool) -> impl Strategy<Value = String> {
        let frac = prop_oneof![
            Just(String::new()),
            (1usize..=3, 0u32..1000).prop_map(|(n, v)| format!(".{}", &format!("{v:03}")[..n])),
        ];
        let suffix = if zone {
            prop_oneof![
                Just("Z".to_string()),
                (any::<bool>(), 0u32..24, 0u32..60, any::<bool>()).prop_map(
                    |(neg, h, m, colon)| {
                        let sign = if neg { '-' } else { '+' };
                        let sep = if colon { ":" } else { "" };
                        format!("{sign}{h:02}{sep}{m:02}")
                    }
                )
            ]
            .boxed()
        } else {
            Just(String::new()).boxed()
        };
        (
            date_s(),
            prop_oneof![Just(' '), Just('T')],
            0u32..24,
            0u32..60,
            0u32..60,
            frac,
            suffix,
        )
            .prop_filter_map("negative zero", move |(d, sep, h, mi, s, f, z)| {
                let out = format!("{d}{sep}{h:02}:{mi:02}:{s:02}{f}{z}");
                (!zone || pack(&out).is_some()).then_some(out)
            })
    }

    fn any_accepted() -> impl Strategy<Value = String> {
        prop_oneof![date_s(), datetime_s(false), datetime_s(true)]
    }

    proptest! {
        #[test]
        fn unpack_of_pack_is_the_original(s in any_accepted()) {
            let p = pack(&s).expect("accepted by construction");
            prop_assert_eq!(unpacked(p.tag, p.as_bytes()), Some(s));
        }

        #[test]
        fn malformed_strings_are_rejected(
            s in any_accepted(),
            case in 0usize..4,
        ) {
            let bad = match case {
                // drop a zero pad of the month
                0 => format!("{}-{}{}", &s[..4], s[5..7].trim_start_matches('0'), &s[7..]),
                // second 60
                1 if s.len() >= 19 => format!("{}60{}", &s[..17], &s[19..]),
                // 4-digit fraction
                2 if s.len() >= 19 => format!("{}.1234{}", &s[..19], s[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit())),
                // named zone
                3 if s.len() >= 19 => format!("{}[Europe/Paris]", &s[..19]),
                _ => return Ok(()),
            };
            if case == 0 && bad.len() == s.len() { return Ok(()); }
            prop_assert!(pack(&bad).is_none(), "{bad}");
        }

        #[test]
        fn a_non_leap_feb_29_is_rejected(y in 0u32..=9999) {
            let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
            prop_assert_eq!(pack(&format!("{y:04}-02-29")).is_some(), leap);
        }

        // Within one tag; the zoned tag is compared at equal fraction
        // width and offset spelling, the only shape where the string's
        // suffix bytes cannot reorder it (`.5Z` > `.50Z` as text).
        #[test]
        fn integer_order_is_string_byte_order(a in any_accepted(), b in any_accepted()) {
            let (pa, pb) = (pack(&a).unwrap(), pack(&b).unwrap());
            prop_assume!(pa.tag == pb.tag);
            if pa.tag == CivilTag::DateTimeOffset {
                let shape = |s: &str| {
                    let f = s[19..].chars().take_while(|c| *c == '.' || c.is_ascii_digit()).count();
                    (f, s.len() - 19 - f, s.as_bytes()[19 + f])
                };
                prop_assume!(shape(&a) == shape(&b));

                let off = |s: &str| s[19 + shape(s).0..].to_string();
                prop_assume!(off(&a) == off(&b));
            }
            prop_assert_eq!(pa.as_bytes().cmp(pb.as_bytes()), a.as_bytes().cmp(b.as_bytes()));
        }
    }
}
