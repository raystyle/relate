//! Interleaved varint record: `count`, then per property `key varint, tag,
//! payload`, keys ascending. Smallest layout; a point read scans forward.

use std::ops::Range;

use relate::Value;

use super::{varint, Tag};
use crate::codec::Codec;

pub struct Interleaved;

impl Codec for Interleaved {
    const NAME: &'static str = "interleaved-varint";
    type Rec = Box<[u8]>;

    fn encode(props: &[(u32, Value)]) -> Box<[u8]> {
        if props.is_empty() {
            return Box::default();
        }
        let mut out = Vec::new();
        varint::put(&mut out, props.len() as u64);
        for (k, v) in props {
            varint::put(&mut out, u64::from(*k));
            out.push(Tag::of(v) as u8);
            match v {
                Value::Int(n) => varint::put(&mut out, varint::zigzag(*n)),
                Value::Float(f) => out.extend_from_slice(&f.to_le_bytes()),
                Value::String(s) => {
                    varint::put(&mut out, s.len() as u64);
                    out.extend_from_slice(s.as_bytes());
                }
                _ => {}
            }
        }
        out.into_boxed_slice()
    }

    fn analytic_bytes(rec: &Box<[u8]>) -> usize {
        rec.len()
    }

    fn get(rec: &Box<[u8]>, key: u32) -> Option<Value> {
        let (tag, payload) = find(rec, key)?;
        Some(Tag::value(tag, &rec[payload]))
    }

    fn get_int(rec: &Box<[u8]>, key: u32) -> Option<i64> {
        let (tag, payload) = find(rec, key)?;
        (tag == Tag::Int).then(|| varint::unzigzag(varint::get(rec, &mut { payload.start })))
    }

    fn decode(rec: &Box<[u8]>) -> Vec<(u32, Value)> {
        entries(rec)
            .map(|(k, tag, payload)| (k, Tag::value(tag, &rec[payload])))
            .collect()
    }
}

/// Every `(key, tag, payload range)` in record order.
fn entries(rec: &[u8]) -> impl Iterator<Item = (u32, Tag, Range<usize>)> + '_ {
    let mut pos = 0;
    let n = if rec.is_empty() {
        0
    } else {
        varint::get(rec, &mut pos)
    };
    (0..n).map(move |_| {
        let key = varint::get(rec, &mut pos) as u32;
        let tag = Tag::from_byte(rec[pos]);
        pos += 1;
        let start = pos;
        let payload = match tag {
            Tag::False | Tag::True => start..start,
            Tag::Int => {
                varint::get(rec, &mut pos);
                start..pos
            }
            Tag::Float => {
                pos += 8;
                start..pos
            }
            Tag::Str => {
                let s = pos;
                let len = varint::get(rec, &mut pos) as usize;
                pos += len;
                s..pos
            }
        };
        (key, tag, payload)
    })
}

/// The tag and payload of `key`, scanning forward (keys ascend).
fn find(rec: &[u8], key: u32) -> Option<(Tag, Range<usize>)> {
    for (k, tag, payload) in entries(rec) {
        if k == key {
            return Some((tag, payload));
        }
        if k > key {
            return None;
        }
    }
    None
}
