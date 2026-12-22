//! A string constant encoded once into a record's tag and payload form, so
//! an equality test against a stored slot compares bytes and decodes
//! nothing (ADR-0909): a plain string is `TAG_STR` and its length-prefixed
//! bytes, a string in a civil grammar is its fixed-width pack under the
//! pack's own tag. The encoder is deterministic (a string packs exactly
//! when it is in a grammar), so equal strings have equal encodings and the
//! byte compare is the string compare.

use super::civil;
use super::encode::put_varint;

use super::view::Slot;
use super::TAG_STR;

/// A string constant in record form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StrConst {
    tag: u8,
    payload: Box<[u8]>,
}

impl StrConst {
    pub(crate) fn new(s: &str) -> Self {
        if let Some(packed) = civil::pack(s) {
            return Self {
                tag: civil::record_tag(packed.tag),
                payload: packed.as_bytes().into(),
            };
        }
        let mut payload = Vec::with_capacity(s.len() + 2);
        put_varint(&mut payload, s.len() as u64);
        payload.extend_from_slice(s.as_bytes());
        Self {
            tag: TAG_STR,
            payload: payload.into(),
        }
    }
}

impl StrConst {
    /// The string's bytes when it is a plain string, the form a gathered
    /// string column holds; `None` for a civil-packed constant, which no
    /// plain string equals (the encoding is deterministic).
    pub(crate) fn plain_body(&self) -> Option<&[u8]> {
        if self.tag != TAG_STR {
            return None;
        }
        Some(super::view::str_body(&self.payload))
    }
}

impl Slot<'_> {
    /// The four year digits of a civil-packed slot, read from the pack's
    /// integer: the year is the top field of every civil tag, so the first
    /// four characters of the string need no formatting of the rest.
    #[inline]
    pub(crate) fn civil_year(&self) -> Option<[u8; 4]> {
        let year = match civil::civil_tag(self.tag)? {
            civil::CivilTag::Date => {
                u32::from_be_bytes([0, self.payload[0], self.payload[1], self.payload[2]]) >> 10
            }
            civil::CivilTag::DateTime | civil::CivilTag::DateTimeOffset => {
                (u64::from_be_bytes(self.payload[..8].try_into().expect("8 bytes")) >> 50) as u32
            }
        };
        Some([
            b'0' + (year / 1000 % 10) as u8,
            b'0' + (year / 100 % 10) as u8,
            b'0' + (year / 10 % 10) as u8,
            b'0' + (year % 10) as u8,
        ])
    }

    /// Whether this slot holds a string (plain or civil-packed), read off
    /// the tag.
    #[inline]
    pub(crate) fn is_string(&self) -> bool {
        self.tag == TAG_STR || civil::civil_tag(self.tag).is_some()
    }

    /// Whether this slot holds exactly the string `c` encodes. Compares the
    /// tag and the payload bytes; nothing is decoded or allocated.
    #[inline]
    pub(crate) fn eq_str_const(&self, c: &StrConst) -> bool {
        self.tag == c.tag && self.payload.get(..c.payload.len()) == Some(&*c.payload)
    }
}
