//! Encoding a property map into a packed record.

use relate_core::{Error, Result, Value};

use super::civil;
use super::{
    width_code, COUNT_ESCAPE, TAG_BYTES, TAG_FALSE, TAG_FLOAT, TAG_INT, TAG_JSON, TAG_LIST,
    TAG_MAP, TAG_NULL, TAG_STR, TAG_TEMPORAL, TAG_TRUE,
};
use crate::adjacency::bitpack::zigzag;
use crate::props::is_stored_property;

pub(super) fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// The record's property count: one byte `0..=254` inline, or the escape
/// byte [`COUNT_ESCAPE`] and a `u32` little-endian count for a record of 255
/// or more properties. Section offsets stay a function of these bytes alone.
fn put_count(out: &mut Vec<u8>, n: usize) -> Result<()> {
    match u8::try_from(n) {
        Ok(b) if b < COUNT_ESCAPE => out.push(b),
        _ => {
            let wide = u32::try_from(n)
                .map_err(|_| Error::internal("a property record holds 2^32 or more properties"))?;
            out.push(COUNT_ESCAPE);
            out.extend_from_slice(&wide.to_le_bytes());
        }
    }
    Ok(())
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// The offset-table width code for a payload section of `len` bytes. Offsets
/// are at most four bytes wide, so a section past `u32::MAX` is refused
/// rather than truncated.
fn offset_code(len: usize) -> Result<u8> {
    if u32::try_from(len).is_err() {
        return Err(Error::internal(
            "a property record's payload is 4 GiB or more",
        ));
    }
    Ok(width_code(len))
}

fn put_uint(out: &mut Vec<u8>, n: usize, code: u8) {
    out.extend_from_slice(&n.to_le_bytes()[..1 << code]);
}

/// A nested list or map body, length-prefixed so a reader skips it whole.
fn put_body(out: &mut Vec<u8>, count: usize, body: &[u8]) {
    let mut head = Vec::with_capacity(10);
    put_varint(&mut head, count as u64);
    put_varint(out, (head.len() + body.len()) as u64);
    out.extend_from_slice(&head);
    out.extend_from_slice(body);
}

/// Append `value`'s payload and return its tag.
fn put_payload(out: &mut Vec<u8>, value: &Value) -> Result<u8> {
    Ok(match value {
        Value::Null => TAG_NULL,
        Value::Bool(false) => TAG_FALSE,
        Value::Bool(true) => TAG_TRUE,
        Value::Int(i) => {
            put_varint(out, zigzag(*i));
            TAG_INT
        }
        Value::Float(f) => {
            out.extend_from_slice(&f.to_le_bytes());
            TAG_FLOAT
        }
        Value::String(s) => match civil::pack(s) {
            Some(packed) => {
                out.extend_from_slice(packed.as_bytes());
                civil::record_tag(packed.tag)
            }
            None => {
                put_str(out, s);
                TAG_STR
            }
        },
        Value::List(xs) => {
            let mut body = Vec::new();
            for x in xs.iter() {
                put_element(&mut body, x)?;
            }
            put_body(out, xs.len(), &body);
            TAG_LIST
        }
        Value::Map(map) => {
            let mut body = Vec::new();
            for (k, v) in map.iter() {
                put_str(&mut body, k);
                put_element(&mut body, v)?;
            }
            put_body(out, map.len(), &body);
            TAG_MAP
        }
        Value::Temporal(_) | Value::Point(_) | Value::Uuid(_) | Value::Vector { .. } => {
            let json = serde_json::to_vec(value)
                .map_err(|e| Error::storage(format!("property value cannot be encoded: {e}")))?;
            // Admission refuses a value the stored form cannot carry
            // (`props::survives_stored_form`); this is the invariant's
            // backstop, a typed error rather than a later read's panic.
            if !crate::props::survives_stored_form(value) {
                return Err(Error::storage(
                    "a property value does not survive its stored form",
                ));
            }
            put_varint(out, json.len() as u64);
            out.extend_from_slice(&json);
            if matches!(value, Value::Temporal(_)) {
                TAG_TEMPORAL
            } else {
                TAG_JSON
            }
        }
        Value::Bytes(b) => {
            put_varint(out, b.len() as u64);
            out.extend_from_slice(b);
            TAG_BYTES
        }
        Value::Node(_) | Value::Relationship(_) | Value::Path(_) => {
            return Err(Error::internal(
                "a graph entity is not a storable property value",
            ));
        }
    })
}

/// A nested element: its tag byte, then its payload.
fn put_element(out: &mut Vec<u8>, value: &Value) -> Result<()> {
    let at = out.len();
    out.push(0);
    out[at] = put_payload(out, value)?;
    Ok(())
}

/// One property's slice of the scratch payload buffer, in the order the
/// entries arrived.
struct Item {
    key: u32,
    tag: u8,
    start: usize,
    end: usize,
}

/// The per-thread encode buffers. An encode's only surviving allocation is
/// its exact-size record: every intermediate lives here and is reused, so a
/// restore's tens of millions of encodes leave no freed small chunks behind
/// for the next node's label buffer to land in (a freed chunk is the next
/// same-size allocation's address, which scatters labels across the heap
/// and turns every label check of a scan into a cache miss).
#[derive(Default)]
struct Scratch {
    items: Vec<Item>,
    payload: Vec<u8>,
}

/// Above this the scratch buffers are released after an encode, so one huge
/// record does not pin its buffers for the thread's lifetime.
const SCRATCH_KEEP: usize = 64 * 1024;

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::default();
}

/// Encode `(key id, value)` pairs into one exact-size record. Entries sort
/// by key id, so the same map in any order encodes to the same bytes; a null
/// value is absent ([`is_stored_property`]); a repeated key id is an error.
/// An empty map is the empty record, which holds no allocation.
pub(crate) fn encode<'a>(entries: impl IntoIterator<Item = (u32, &'a Value)>) -> Result<Box<[u8]>> {
    SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let record = encode_with(&mut scratch, entries);
        if scratch.payload.capacity() > SCRATCH_KEEP {
            scratch.payload = Vec::new();
        }
        if scratch.items.capacity() * std::mem::size_of::<Item>() > SCRATCH_KEEP {
            scratch.items = Vec::new();
        }
        record
    })
}

fn encode_with<'a>(
    scratch: &mut Scratch,
    entries: impl IntoIterator<Item = (u32, &'a Value)>,
) -> Result<Box<[u8]>> {
    let Scratch { items, payload } = scratch;
    items.clear();
    payload.clear();
    for (key, value) in entries {
        if !is_stored_property(value) {
            continue;
        }
        let start = payload.len();
        let tag = put_payload(payload, value)?;
        items.push(Item {
            key,
            tag,
            start,
            end: payload.len(),
        });
    }
    if items.is_empty() {
        return Ok(Box::default());
    }
    items.sort_unstable_by_key(|item| item.key);
    if items.windows(2).any(|w| w[0].key == w[1].key) {
        return Err(Error::internal("a property record repeats a key id"));
    }
    let n = items.len();
    let key_code = width_code(items[n - 1].key as usize);
    let off_code = offset_code(payload.len())?;
    let count_len = if n < usize::from(COUNT_ESCAPE) { 1 } else { 5 };
    let size = 1 + count_len + n * ((1 << key_code) + 1 + (1 << off_code)) + payload.len();
    let mut out = Vec::with_capacity(size);
    out.push(key_code | (off_code << 2));
    put_count(&mut out, n)?;
    for item in items.iter() {
        put_uint(&mut out, item.key as usize, key_code);
    }
    out.extend(items.iter().map(|item| item.tag));
    let mut at = 0;
    for item in items.iter() {
        put_uint(&mut out, at, off_code);
        at += item.end - item.start;
    }
    for item in items.iter() {
        out.extend_from_slice(&payload[item.start..item.end]);
    }
    debug_assert_eq!(out.len(), size);
    Ok(out.into_boxed_slice())
}

#[cfg(test)]
mod offset_tests {
    use super::offset_code;

    #[test]
    fn an_offset_section_past_four_gib_is_refused() {
        assert_eq!(offset_code(0).unwrap(), 0);
        assert_eq!(offset_code(65_536).unwrap(), 2);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(offset_code(u32::MAX as usize).unwrap(), 2);
            assert!(offset_code(u32::MAX as usize + 1).is_err());
        }
    }
}

#[cfg(test)]
mod scratch_tests {
    use super::encode;
    use relate_core::Value;

    #[test]
    fn a_reused_scratch_encodes_the_same_bytes_after_a_larger_record() {
        let small = [Value::Int(7), Value::String("x".into())];
        let fresh = encode(small.iter().enumerate().map(|(i, v)| (i as u32, v))).unwrap();
        let big: Vec<Value> = (0..300)
            .map(|i| Value::String(format!("{i:0>400}").into()))
            .collect();
        encode(big.iter().enumerate().map(|(i, v)| (i as u32, v))).unwrap();
        let again = encode(small.iter().enumerate().map(|(i, v)| (i as u32, v))).unwrap();
        assert_eq!(fresh, again);
    }
}
