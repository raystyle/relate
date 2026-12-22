//! Sorted keys, one tag byte each and an offset table ahead of the
//! payload (ADR-0909 decision 1). Key and offset widths (`u8`/`u16`/`u32`)
//! are chosen per record. A point read binary-searches the keys and reads
//! one value by offset.

use relate::Value;

use super::{varint, Tag};
use crate::codec::Codec;

pub struct OffsetTable;

/// Width code (0 = 1 B, 1 = 2 B, 2 = 4 B) for the largest `max` it holds.
fn width_code(max: u64) -> u8 {
    match max {
        0..=0xff => 0,
        0x100..=0xffff => 1,
        _ => 2,
    }
}

fn width(code: u8) -> usize {
    1 << code
}

fn put_uint(out: &mut Vec<u8>, v: u64, code: u8) {
    out.extend_from_slice(&v.to_le_bytes()[..width(code)]);
}

fn get_uint(buf: &[u8], at: usize, code: u8) -> usize {
    let mut b = [0u8; 8];
    b[..width(code)].copy_from_slice(&buf[at..at + width(code)]);
    u64::from_le_bytes(b) as usize
}

/// Parsed section starts of one record.
struct View<'a> {
    rec: &'a [u8],
    n: usize,
    kw: u8,
    ow: u8,
    keys: usize,
    tags: usize,
    offsets: usize,
    payload: usize,
}

impl<'a> View<'a> {
    /// The view of `rec`; `None` for the empty record (no properties).
    fn new(rec: &'a [u8]) -> Option<Self> {
        if rec.is_empty() {
            return None;
        }
        let (kw, ow) = (rec[0] & 3, (rec[0] >> 2) & 3);
        // One count byte `0..=254`, or `0xFF` and a `u32` little-endian count.
        let (n, keys) = match rec[1] {
            0xFF => (
                u32::from_le_bytes(rec[2..6].try_into().unwrap()) as usize,
                6,
            ),
            c => (usize::from(c), 2),
        };
        let tags = keys + n * width(kw);
        let offsets = tags + n;
        let payload = offsets + n * width(ow);
        Some(View {
            rec,
            n,
            kw,
            ow,
            keys,
            tags,
            offsets,
            payload,
        })
    }

    fn key(&self, i: usize) -> u32 {
        get_uint(self.rec, self.keys + i * width(self.kw), self.kw) as u32
    }

    fn find(&self, key: u32) -> Option<usize> {
        let (mut lo, mut hi) = (0, self.n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.key(mid).cmp(&key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Equal => return Some(mid),
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    fn tag(&self, i: usize) -> Tag {
        Tag::from_byte(self.rec[self.tags + i])
    }

    fn payload(&self, i: usize) -> &'a [u8] {
        let at = |j: usize| {
            self.payload + get_uint(self.rec, self.offsets + j * width(self.ow), self.ow)
        };
        let end = if i + 1 < self.n {
            at(i + 1)
        } else {
            self.rec.len()
        };
        &self.rec[at(i)..end]
    }
}

impl Codec for OffsetTable {
    const NAME: &'static str = "sorted-keys-offset-table";
    type Rec = Box<[u8]>;

    fn encode(props: &[(u32, Value)]) -> Box<[u8]> {
        if props.is_empty() {
            return Box::default();
        }
        let mut payload = Vec::new();
        let mut offsets = Vec::with_capacity(props.len());
        for (_, v) in props {
            offsets.push(payload.len() as u64);
            match v {
                Value::Int(n) => varint::put(&mut payload, varint::zigzag(*n)),
                Value::Float(f) => payload.extend_from_slice(&f.to_le_bytes()),
                Value::String(s) => {
                    varint::put(&mut payload, s.len() as u64);
                    payload.extend_from_slice(s.as_bytes());
                }
                _ => {}
            }
        }
        let kw = width_code(props.iter().map(|(k, _)| u64::from(*k)).max().unwrap_or(0));
        let ow = width_code(payload.len() as u64);
        let mut out = vec![kw | (ow << 2)];
        match u8::try_from(props.len()) {
            Ok(c) if c < 0xFF => out.push(c),
            _ => {
                out.push(0xFF);
                out.extend_from_slice(&(props.len() as u32).to_le_bytes());
            }
        }
        props
            .iter()
            .for_each(|(k, _)| put_uint(&mut out, u64::from(*k), kw));
        out.extend(props.iter().map(|(_, v)| Tag::of(v) as u8));
        offsets.iter().for_each(|o| put_uint(&mut out, *o, ow));
        out.extend_from_slice(&payload);
        out.into_boxed_slice()
    }

    fn analytic_bytes(rec: &Box<[u8]>) -> usize {
        rec.len()
    }

    fn get(rec: &Box<[u8]>, key: u32) -> Option<Value> {
        let v = View::new(rec)?;
        let i = v.find(key)?;
        Some(Tag::value(v.tag(i), v.payload(i)))
    }

    fn get_int(rec: &Box<[u8]>, key: u32) -> Option<i64> {
        let v = View::new(rec)?;
        let i = v.find(key)?;
        (v.tag(i) == Tag::Int).then(|| varint::unzigzag(varint::get(v.payload(i), &mut 0)))
    }

    fn decode(rec: &Box<[u8]>) -> Vec<(u32, Value)> {
        let Some(v) = View::new(rec) else {
            return Vec::new();
        };
        (0..v.n)
            .map(|i| (v.key(i), Tag::value(v.tag(i), v.payload(i))))
            .collect()
    }
}
