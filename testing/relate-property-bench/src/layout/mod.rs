//! The candidate property-record layouts (ADR-0909). Each is a [`Codec`]
//! over one node's properties, `(key id, value)` pairs sorted by key id;
//! [`LAYOUTS`] lists them as object-safe [`Layout`]s so the benchmark
//! drives them without naming the record types.

use relate::Value;

mod interleaved;
mod offset_table;
mod today;
mod varint;

use crate::bench::{self, Measured};
use crate::codec::Codec;

/// The value kinds a record stores. Other kinds are coerced to strings by
/// the loader before any layout sees them. The discriminants are the tag
/// bytes of the shipped record (`store::record` in relate-executor), so the
/// offset-table layout encodes byte-identically to it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Tag {
    False = 1,
    True = 2,
    Int = 3,
    Float = 4,
    Str = 5,
}

impl Tag {
    fn of(v: &Value) -> Tag {
        match v {
            Value::Bool(false) => Tag::False,
            Value::Bool(true) => Tag::True,
            Value::Int(_) => Tag::Int,
            Value::Float(_) => Tag::Float,
            Value::String(_) => Tag::Str,
            other => panic!("the loader hands layouts scalar values only, got {other:?}"),
        }
    }

    fn from_byte(b: u8) -> Tag {
        match b {
            1 => Tag::False,
            2 => Tag::True,
            3 => Tag::Int,
            4 => Tag::Float,
            5 => Tag::Str,
            _ => panic!("corrupt record: tag byte {b}"),
        }
    }

    /// The owned value whose payload bytes are exactly `bytes` (a string's
    /// payload is its varint length prefix followed by its UTF-8 bytes).
    fn value(self, bytes: &[u8]) -> Value {
        match self {
            Tag::False => Value::Bool(false),
            Tag::True => Value::Bool(true),
            Tag::Int => Value::Int(varint::unzigzag(varint::get(bytes, &mut 0))),
            Tag::Float => {
                Value::Float(f64::from_le_bytes(bytes.try_into().expect("8 float bytes")))
            }
            Tag::Str => {
                let mut at = 0;
                let len = varint::get(bytes, &mut at) as usize;
                Value::String(
                    std::str::from_utf8(&bytes[at..at + len])
                        .expect("utf-8 string payload")
                        .into(),
                )
            }
        }
    }
}

/// A [`Codec`] with its record type erased.
pub trait Layout: Sync {
    fn name(&self) -> &'static str;
    fn analytic_bytes(&self, props: &[(u32, Value)]) -> usize;
    fn measure(&self, sample: &[Vec<(u32, Value)>]) -> Measured;
}

impl<C: Codec + Sync> Layout for C {
    fn name(&self) -> &'static str {
        C::NAME
    }

    fn analytic_bytes(&self, props: &[(u32, Value)]) -> usize {
        C::analytic_bytes(&C::encode(props))
    }

    fn measure(&self, sample: &[Vec<(u32, Value)>]) -> Measured {
        bench::measure::<C>(sample)
    }
}

pub static LAYOUTS: [&dyn Layout; 3] = [
    &today::Today,
    &interleaved::Interleaved,
    &offset_table::OffsetTable,
];

#[cfg(test)]
mod tests;
