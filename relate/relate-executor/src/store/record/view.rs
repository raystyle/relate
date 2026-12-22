//! Reading a packed record through borrowed views.

use std::ops::Deref;
use std::sync::Arc;

use relate_core::{Value, ValueMap};

use super::civil::{self, UNPACKED_MAX};
use super::{
    COUNT_ESCAPE, TAG_BYTES, TAG_FALSE, TAG_FLOAT, TAG_INT, TAG_JSON, TAG_LIST, TAG_MAP, TAG_NULL,
    TAG_STR, TAG_TEMPORAL, TAG_TRUE,
};
use crate::adjacency::bitpack::unzigzag;

#[inline]
fn get_varint(buf: &[u8], at: &mut usize) -> u64 {
    let mut n = 0u64;
    let mut shift = 0;
    loop {
        let b = buf[*at];
        *at += 1;
        n |= u64::from(b & 0x7f) << shift;
        if b < 0x80 {
            return n;
        }
        shift += 7;
    }
}

#[inline]
fn get_uint(buf: &[u8], at: usize, code: u8) -> usize {
    if code == 0 {
        return usize::from(buf[at]);
    }
    let mut le = [0u8; 8];
    let width = 1 << code;
    le[..width].copy_from_slice(&buf[at..at + width]);
    // Widths are at most 4 bytes, so the value fits `usize` on 32-bit targets too.
    u64::from_le_bytes(le) as usize
}

fn get_str<'a>(buf: &'a [u8], at: &mut usize) -> &'a str {
    let len = get_varint(buf, at) as usize;
    let s = &buf[*at..*at + len];
    *at += len;
    std::str::from_utf8(s).expect("record strings are UTF-8")
}

/// A string read out of a record: its bytes, or a small inline buffer (the
/// shape a decoded fixed-width pack takes). Derefs to `&str` either way.
pub(crate) enum StrRef<'a> {
    Record(&'a str),
    Inline { len: u8, buf: [u8; UNPACKED_MAX] },
}

impl Deref for StrRef<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            StrRef::Record(s) => s,
            StrRef::Inline { len, buf } => {
                std::str::from_utf8(&buf[..usize::from(*len)]).expect("inline strings are UTF-8")
            }
        }
    }
}

/// One value read from a record: scalars by value, strings as [`StrRef`],
/// nested values as sub-views. It carries no ordering or equality of its
/// own.
pub(crate) enum ValueRef<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(StrRef<'a>),
    List(ListView<'a>),
    Map(MapView<'a>),
    /// A point, uuid or vector value: its tagged-JSON bytes.
    Json(&'a [u8]),
    /// A byte array: its raw bytes (ADR-0915).
    Bytes(&'a [u8]),
    /// A temporal value: its tagged-JSON bytes, kept apart from
    /// [`ValueRef::Json`] so the byte account can tell it without parsing.
    Temporal(&'a [u8]),
    /// A value still held as an in-memory [`Value`]: the shape the slot
    /// vectors give for lists, maps and tagged scalars.
    Borrowed(&'a Value),
}

impl<'a> From<&'a Value> for ValueRef<'a> {
    fn from(value: &'a Value) -> Self {
        match value {
            Value::Null => ValueRef::Null,
            Value::Bool(b) => ValueRef::Bool(*b),
            Value::Int(i) => ValueRef::Int(*i),
            Value::Float(f) => ValueRef::Float(*f),
            Value::String(s) => ValueRef::Str(StrRef::Record(s)),
            other => ValueRef::Borrowed(other),
        }
    }
}

/// Read the value with `tag` at the start of `buf`; return it and the bytes
/// its payload took.
fn read<'a>(tag: u8, buf: &'a [u8]) -> (ValueRef<'a>, usize) {
    let mut at = 0;
    let value = match tag {
        TAG_NULL => ValueRef::Null,
        TAG_FALSE => ValueRef::Bool(false),
        TAG_TRUE => ValueRef::Bool(true),
        TAG_INT => {
            let z = get_varint(buf, &mut at);
            ValueRef::Int(unzigzag(z))
        }
        TAG_FLOAT => {
            at = 8;
            ValueRef::Float(f64::from_le_bytes(buf[..8].try_into().expect("8 bytes")))
        }
        TAG_STR => ValueRef::Str(StrRef::Record(get_str(buf, &mut at))),
        TAG_LIST | TAG_MAP => {
            let len = get_varint(buf, &mut at) as usize;
            let body = &buf[at..at + len];
            at += len;
            let mut inner = 0;
            let count = get_varint(body, &mut inner) as usize;
            let body = &body[inner..];
            if tag == TAG_LIST {
                ValueRef::List(ListView { count, body })
            } else {
                ValueRef::Map(MapView { count, body })
            }
        }
        TAG_BYTES => {
            let len = get_varint(buf, &mut at) as usize;
            at += len;
            ValueRef::Bytes(&buf[at - len..at])
        }
        TAG_JSON | TAG_TEMPORAL => {
            let len = get_varint(buf, &mut at) as usize;
            at += len;
            let json = &buf[at - len..at];
            if tag == TAG_JSON {
                ValueRef::Json(json)
            } else {
                ValueRef::Temporal(json)
            }
        }
        _ => {
            let civil = civil::civil_tag(tag).expect("a known record tag");
            let width = civil.width();
            let mut inline = [0u8; UNPACKED_MAX];
            let len = civil::unpack(civil, &buf[..width], &mut inline)
                .expect("record packs were encoded by us");
            at = width;
            ValueRef::Str(StrRef::Inline {
                len: len as u8,
                buf: inline,
            })
        }
    };
    (value, at)
}

/// A nested element: its tag byte, then its payload.
fn read_element<'a>(body: &'a [u8], at: &mut usize) -> ValueRef<'a> {
    let (value, used) = read(body[*at], &body[*at + 1..]);
    *at += 1 + used;
    value
}

impl<'a> ValueRef<'a> {
    /// Whether this is a point. A packed point is tagged JSON beside uuids
    /// and vectors, told apart by the serializer's leading `"t"` entry,
    /// without decoding the value.
    pub(crate) fn is_point(&self) -> bool {
        /// How the tagged codec opens a point (`Value`'s `Serialize`
        /// writes the `"t"` entry first).
        const POINT_PREFIX: &[u8] = br#"{"t":"point""#;
        match self {
            ValueRef::Json(json) => json.starts_with(POINT_PREFIX),
            ValueRef::Borrowed(value) => matches!(value, Value::Point(_)),
            _ => false,
        }
    }

    /// [`Value::eq_non_null`] of this value against `other`, read in place:
    /// a string, integer, boolean or float pair compares without building
    /// an owned value; any other pair decodes.
    pub(crate) fn eq_non_null(&self, other: &Value) -> bool {
        match (self, other) {
            (ValueRef::Str(a), Value::String(b)) => **a == **b,
            (ValueRef::Int(a), Value::Int(b)) => a == b,
            (ValueRef::Bool(a), Value::Bool(b)) => a == b,
            (ValueRef::Float(a), Value::Float(b)) => a == b,
            _ => self.to_owned().eq_non_null(other),
        }
    }

    pub(crate) fn to_owned(&self) -> Value {
        match self {
            ValueRef::Null => Value::Null,
            ValueRef::Bool(b) => Value::Bool(*b),
            ValueRef::Int(i) => Value::Int(*i),
            ValueRef::Float(f) => Value::Float(*f),
            ValueRef::Str(s) => Value::String(Arc::from(&**s)),
            ValueRef::List(list) => {
                Value::List(Arc::new(list.iter().map(|v| v.to_owned()).collect()))
            }
            ValueRef::Map(map) => Value::Map(Arc::new(
                map.iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect::<ValueMap>(),
            )),
            ValueRef::Bytes(b) => Value::Bytes((*b).into()),
            ValueRef::Json(json) | ValueRef::Temporal(json) => {
                serde_json::from_slice(json).expect("record JSON values were encoded by us")
            }
            ValueRef::Borrowed(value) => (*value).clone(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ListView<'a> {
    count: usize,
    body: &'a [u8],
}

impl<'a> ListView<'a> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = ValueRef<'a>> {
        let (body, mut at) = (self.body, 0);
        (0..self.count).map(move |_| read_element(body, &mut at))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MapView<'a> {
    count: usize,
    body: &'a [u8],
}

impl<'a> MapView<'a> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&'a str, ValueRef<'a>)> {
        let (body, mut at) = (self.body, 0);
        (0..self.count).map(move |_| {
            let key = get_str(body, &mut at);
            (key, read_element(body, &mut at))
        })
    }
}

/// One value of a packed record, undecoded: its tag byte and the record
/// bytes from its payload on.
#[derive(Clone, Copy)]
pub(crate) struct Slot<'a> {
    pub(super) tag: u8,
    pub(super) payload: &'a [u8],
}

/// The body of a plain string's payload (a varint length, then the bytes),
/// read without validating UTF-8.
#[inline]
pub(super) fn str_body(payload: &[u8]) -> &[u8] {
    let mut at = 0;
    let len = get_varint(payload, &mut at) as usize;
    &payload[at..at + len]
}

impl<'a> Slot<'a> {
    /// Whether this slot reads as null (an absent key). A record never
    /// stores a null (ADR-0909), so a present slot is never null; the tag
    /// answers without decoding the payload.
    #[inline]
    pub(crate) fn is_null(&self) -> bool {
        self.tag == TAG_NULL
    }

    /// The bytes of a plain string slot (`TAG_STR`): its length-prefixed
    /// body, read without validating UTF-8. The caller has checked the tag.
    #[inline]
    pub(crate) fn str_body(&self) -> &'a [u8] {
        str_body(self.payload)
    }

    /// The value this slot holds, decoded in place (no allocation).
    pub(crate) fn value(&self) -> ValueRef<'a> {
        read(self.tag, self.payload).0
    }

    /// The value this slot holds as an owned [`Value`]. An integer or a
    /// boolean (the common scalars) decodes straight to its variant, never
    /// building the intermediate [`ValueRef`]; the rest go through
    /// [`Self::value`].
    #[inline]
    pub(crate) fn owned(&self) -> Value {
        match self.tag {
            TAG_INT => Value::Int(unzigzag(get_varint(self.payload, &mut 0))),
            TAG_TRUE => Value::Bool(true),
            TAG_FALSE => Value::Bool(false),
            _ => self.value().to_owned(),
        }
    }
}

impl Slot<'static> {
    /// What a node without the key reads as: no value (the null tag, no
    /// payload).
    pub(crate) const ABSENT: Slot<'static> = Slot {
        tag: TAG_NULL,
        payload: &[],
    };
}

/// Position of `k` in the sorted byte slice `keys`. A branchless binary
/// search over the contiguous bytes: ADR-0909's microbench measured
/// it ahead of a `u64` SWAR equality (at 4 and 8 keys) and of a straight scan
/// (4 to 128 keys), so no equality tier is kept.
#[inline]
pub(super) fn find_byte(keys: &[u8], k: u8) -> Option<usize> {
    keys.binary_search(&k).ok()
}

/// A packed record read in place: one value at a time, by offset.
#[derive(Clone, Copy)]
pub(crate) struct RecordView<'a> {
    bytes: &'a [u8],
    count: usize,
    key_code: u8,
    off_code: u8,
    tags_at: usize,
    offsets_at: usize,
    payload_at: usize,
}

impl<'a> RecordView<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        let Some(&header) = bytes.first() else {
            return Self {
                bytes,
                count: 0,
                key_code: 0,
                off_code: 0,
                tags_at: 0,
                offsets_at: 0,
                payload_at: 0,
            };
        };
        let (key_code, off_code) = (header & 3, header >> 2);
        let (count, keys_at) = match bytes[1] {
            COUNT_ESCAPE => {
                let wide: [u8; 4] = bytes[2..6].try_into().expect("a wide count has four bytes");
                (u32::from_le_bytes(wide) as usize, 6)
            }
            n => (usize::from(n), 2),
        };
        let tags_at = keys_at + count * (1 << key_code);
        let offsets_at = tags_at + count;
        Self {
            bytes,
            count,
            key_code,
            off_code,
            tags_at,
            offsets_at,
            payload_at: offsets_at + count * (1 << off_code),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.count
    }

    #[inline]
    fn key(&self, i: usize) -> u32 {
        let width = 1usize << self.key_code;
        let keys_at = self.tags_at - self.count * width;
        get_uint(self.bytes, keys_at + i * width, self.key_code) as u32
    }

    fn value(&self, i: usize) -> ValueRef<'a> {
        self.slot_at(i).value()
    }

    /// The position of key id `key`.
    #[inline]
    fn find(&self, key: u32) -> Option<usize> {
        if self.key_code == 0 {
            // One-byte key ids (the common record): the sorted keys are a
            // contiguous byte slice searched in place.
            let k = u8::try_from(key).ok()?;
            let keys_at = self.tags_at - self.count;
            return find_byte(&self.bytes[keys_at..self.tags_at], k);
        }
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.key(mid).cmp(&key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// [`Self::get`] decoded straight to an owned [`Value`].
    #[inline]
    pub(crate) fn get_owned(&self, key: u32) -> Option<Value> {
        Some(self.slot_at(self.find(key)?).owned())
    }

    /// [`Self::get_owned`] trying position `*hint` first and leaving the
    /// position it found there (see [`Self::slot_hinted`]).
    #[inline]
    pub(crate) fn get_owned_hinted(&self, key: u32, hint: &mut usize) -> Option<Value> {
        self.slot_hinted(key, hint).map(|slot| slot.owned())
    }

    /// The value of key id `key`, decoding no other.
    pub(crate) fn get(&self, key: u32) -> Option<ValueRef<'a>> {
        self.find(key).map(|i| self.value(i))
    }

    /// The undecoded value of key id `key`: its tag and the record bytes
    /// from its payload on (the offset-level read the column gather
    /// decodes from). Tries position `*hint` before searching and leaves
    /// the position it found in `*hint`: records of one label mostly lay
    /// their keys out alike, so a batch resolves the key's position once
    /// and then confirms it per record.
    pub(crate) fn slot_hinted(&self, key: u32, hint: &mut usize) -> Option<Slot<'a>> {
        let i = if *hint < self.count && self.key(*hint) == key {
            *hint
        } else {
            self.find(key)?
        };
        *hint = i;
        Some(self.slot_at(i))
    }

    #[inline]
    fn slot_at(&self, i: usize) -> Slot<'a> {
        let start = self.payload_at
            + get_uint(
                self.bytes,
                self.offsets_at + i * (1 << self.off_code),
                self.off_code,
            );
        Slot {
            tag: self.bytes[self.tags_at + i],
            payload: &self.bytes[start..],
        }
    }

    /// Every `(key id, value)`, in ascending key-id order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, ValueRef<'a>)> {
        let view = *self;
        (0..self.count).map(move |i| (view.key(i), view.value(i)))
    }
}
