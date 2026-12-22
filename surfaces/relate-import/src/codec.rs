//! The spilled property-value codec: how a [`Value`] is laid out in the
//! append-only property spill and read back (ADR-0724). Tags 0-4 are the
//! scalars and lists; the temporal, vector and point tags follow. Decoding is total:
//! a truncated or unknown record is `None`, never a panic.

use std::sync::Arc;

use relate_core::temporal::{datetime_from_epoch, Temporal};
use relate_core::{Value, VectorCoordKind};
use relate_model::decode_durable_bytes;

/// An id, count or record length that the spill format stores in 32 bits.
/// Exceeding it means a single value or table past 4 GiB entries: refuse
/// loudly instead of wrapping.
pub(crate) fn to_u32(n: impl TryInto<u32>) -> u32 {
    n.try_into()
        .ok()
        .expect("spill format stores ids and lengths in 32 bits")
}

/// Spilled temporal tags (after the five scalar tags 0-4).
const TAG_DATE: u8 = 5;
const TAG_LOCAL_DATETIME: u8 = 6;
const TAG_DATETIME: u8 = 7;
/// A vector: kind index, dimension, the coordinate byte count, the packed
/// coordinate bytes (the model's durable byte layer), then the family tag
/// (length-prefixed).
const TAG_VECTOR: u8 = 8;
/// A point: srid (i32), x and y (f64 bits), a height flag byte, and the
/// height (f64 bits) when the flag is set. Decoding re-runs the model's
/// stored-domain rule, so a corrupt record is `None`.
const TAG_POINT: u8 = 9;

/// The kind byte of a spilled vector: one exhaustive match each way, so a
/// new coordinate kind fails to compile here instead of at a spill.
fn vector_kind_code(kind: VectorCoordKind) -> u8 {
    match kind {
        VectorCoordKind::Int8 => 0,
        VectorCoordKind::Int16 => 1,
        VectorCoordKind::Int32 => 2,
        VectorCoordKind::Int64 => 3,
        VectorCoordKind::Float16 => 4,
        VectorCoordKind::BFloat16 => 5,
        VectorCoordKind::Float32 => 6,
        VectorCoordKind::Float64 => 7,
    }
}

fn vector_kind_from_code(code: u8) -> Option<VectorCoordKind> {
    Some(match code {
        0 => VectorCoordKind::Int8,
        1 => VectorCoordKind::Int16,
        2 => VectorCoordKind::Int32,
        3 => VectorCoordKind::Int64,
        4 => VectorCoordKind::Float16,
        5 => VectorCoordKind::BFloat16,
        6 => VectorCoordKind::Float32,
        7 => VectorCoordKind::Float64,
        _ => return None,
    })
}

pub(crate) fn encode(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Int(i) => {
            out.push(0);
            out.extend_from_slice(&i.to_le_bytes());
        }
        Value::Float(f) => {
            out.push(1);
            out.extend_from_slice(&f.to_le_bytes());
        }
        Value::Bool(b) => {
            out.push(2);
            out.push(u8::from(*b));
        }
        Value::String(s) => {
            out.push(3);
            out.extend_from_slice(&(to_u32(s.len())).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        Value::List(items) => {
            out.push(4);
            out.extend_from_slice(&(to_u32(items.len())).to_le_bytes());
            for item in items.iter() {
                encode(item, out);
            }
        }
        Value::Temporal(t) => {
            // tag, epoch seconds, nanos, and for an instant its offset
            // (header `storable` admits only these three forms)
            let (tag, at, offset) = match &**t {
                Temporal::Date(d) => (
                    TAG_DATE,
                    d.and_hms_opt(0, 0, 0).expect("midnight exists"),
                    0,
                ),
                Temporal::LocalDateTime(n) => (TAG_LOCAL_DATETIME, *n, 0),
                Temporal::DateTime { utc, offset, .. } => (TAG_DATETIME, *utc, *offset),
                other => unreachable!("header.rs storable refuses {other:?}"),
            };
            let at = at.and_utc();
            out.push(tag);
            out.extend_from_slice(&at.timestamp().to_le_bytes());
            out.extend_from_slice(&at.timestamp_subsec_nanos().to_le_bytes());
            if tag == TAG_DATETIME {
                out.extend_from_slice(&offset.to_le_bytes());
            }
        }
        Value::Vector { coord, coords } => {
            out.push(TAG_VECTOR);
            out.push(vector_kind_code(*coord));
            out.extend_from_slice(&(to_u32(coords.len())).to_le_bytes());
            // The spill is the model's durable byte layer (ADR-0735,
            // ADR-0736) without its base64: the little-endian bytes (counted
            // first, written straight into the scratch buffer) then the
            // family's tag, so the importer holds no family or width table
            // of its own.
            out.extend_from_slice(&to_u32(coords.byte_len()).to_le_bytes());
            let family = coords.write_durable_bytes(out);
            out.push(u8::try_from(family.len()).expect("a family tag is a few bytes"));
            out.extend_from_slice(family.as_bytes());
        }
        Value::Point(p) => {
            out.push(TAG_POINT);
            out.extend_from_slice(&p.srid.to_le_bytes());
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.push(u8::from(p.z.is_some()));
            if let Some(z) = p.z {
                out.extend_from_slice(&z.to_le_bytes());
            }
        }
        // The importer produces only the kinds above (header.rs).
        other => unreachable!("the importer never builds {other:?}"),
    }
}

/// A bounds-checked reader over one spilled property record: a truncated
/// record is `None` in every arm, never a panic.
pub(crate) struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Self { b, at: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.b.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

pub(crate) fn decode(c: &mut Cursor<'_>) -> Option<Value> {
    Some(match c.u8()? {
        0 => Value::Int(c.i64()?),
        1 => Value::Float(f64::from_bits(c.i64()? as u64)),
        2 => Value::Bool(c.u8()? != 0),
        3 => {
            let n = c.u32()? as usize;
            Value::String(Arc::from(std::str::from_utf8(c.take(n)?).ok()?))
        }
        4 => {
            let n = c.u32()? as usize;
            let mut items = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                items.push(decode(c)?);
            }
            Value::List(Arc::new(items))
        }
        TAG_VECTOR => {
            let kind = vector_kind_from_code(c.u8()?)?;
            let n = c.u32()? as usize;
            // The byte count and the family tag are checked against the bytes
            // present before any allocation, and the model's durable decoder
            // owns the width, the family/kind pairing and every coordinate
            // check, so a corrupt record is `None`, never a panic.
            let byte_len = c.u32()? as usize;
            let body = c.take(byte_len)?;
            let family_len = c.u8()? as usize;
            let family = std::str::from_utf8(c.take(family_len)?).ok()?;
            Value::vector(kind, decode_durable_bytes(kind, family, n, body).ok()?)
        }
        TAG_POINT => {
            let srid = i32::from_le_bytes(c.take(4)?.try_into().ok()?);
            let x = f64::from_bits(c.i64()? as u64);
            let y = f64::from_bits(c.i64()? as u64);
            let z = match c.u8()? {
                0 => None,
                1 => Some(f64::from_bits(c.i64()? as u64)),
                _ => return None,
            };
            Value::point(relate_model::point::stored_point(srid, x, y, z).ok()?)
        }
        tag @ (TAG_DATE | TAG_LOCAL_DATETIME | TAG_DATETIME) => {
            let (secs, nanos) = (c.i64()?, c.u32()?);
            let Ok(Temporal::DateTime { utc, .. }) = datetime_from_epoch(secs, nanos.into()) else {
                return None;
            };
            Value::temporal(match tag {
                TAG_DATE => Temporal::Date(utc.date()),
                TAG_LOCAL_DATETIME => Temporal::LocalDateTime(utc),
                _ => Temporal::DateTime {
                    utc,
                    offset: i32::from_le_bytes(c.take(4)?.try_into().ok()?),
                    zone: None,
                },
            })
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_model::VectorCoords;

    #[test]
    fn a_corrupt_vector_record_decodes_to_none_not_a_panic() {
        let v = Value::vector(
            VectorCoordKind::Float32,
            VectorCoords::F32(Arc::from(vec![0.5f32, 0.25])),
        );
        let mut bytes = Vec::new();
        encode(&v, &mut bytes);
        assert_eq!(decode(&mut Cursor::new(&bytes)), Some(v));
        // a count larger than the bytes present, an unknown kind, a truncation
        let mut huge = bytes.clone();
        huge[2..6].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&mut Cursor::new(&huge)).is_none());
        let mut kind = bytes.clone();
        kind[1] = 200;
        assert!(decode(&mut Cursor::new(&kind)).is_none());
        assert!(decode(&mut Cursor::new(&bytes[..bytes.len() - 1])).is_none());
    }

    #[test]
    fn a_half_width_vector_spills_two_bytes_per_coordinate_and_reads_back() {
        // (kind, coordinates, a 16-bit pattern that spells infinity)
        for (kind, coords, infinity) in [
            (
                VectorCoordKind::Float16,
                VectorCoords::from_f16_bits(vec![0x3c00u16, 0xc000]),
                0x7c00u16,
            ),
            (
                VectorCoordKind::BFloat16,
                VectorCoords::from_bf16_bits(vec![0x3f80u16, 0xc000]),
                0x7f80u16,
            ),
        ] {
            let (family, _) = coords.to_durable_bytes();
            let v = Value::vector(kind, coords);
            let mut bytes = Vec::new();
            encode(&v, &mut bytes);
            // tag, kind, u32 count, u32 byte count, 2 coordinates x 2 bytes,
            // then the family tag (length-prefixed).
            let body = 1 + 1 + 4 + 4;
            assert_eq!(bytes.len(), body + 4 + 1 + family.len());
            assert_eq!(decode(&mut Cursor::new(&bytes)), Some(v));
            // A 16-bit pattern can spell infinity: the record is refused as
            // `None`, never a panic.
            let mut corrupt = bytes.clone();
            corrupt[body + 2..body + 4].copy_from_slice(&infinity.to_le_bytes());
            assert!(decode(&mut Cursor::new(&corrupt)).is_none());
        }
    }

    #[test]
    fn a_point_spills_and_reads_back_and_a_corrupt_record_is_none() {
        for p in [
            relate_core::PointValue::cartesian_2d(1.5, -2.0),
            relate_model::point::stored_point(4979, 12.5, 55.5, Some(3.0)).unwrap(),
        ] {
            let v = Value::point(p);
            let mut bytes = Vec::new();
            encode(&v, &mut bytes);
            assert_eq!(decode(&mut Cursor::new(&bytes)), Some(v));
            assert!(decode(&mut Cursor::new(&bytes[..bytes.len() - 1])).is_none());
        }
        // A 3D srid with no height is refused by the stored-domain rule.
        let mut flat = Vec::new();
        encode(
            &Value::point(relate_core::PointValue::cartesian_2d(1.0, 2.0)),
            &mut flat,
        );
        flat[1..5].copy_from_slice(&9157i32.to_le_bytes());
        assert!(decode(&mut Cursor::new(&flat)).is_none());
    }
}
