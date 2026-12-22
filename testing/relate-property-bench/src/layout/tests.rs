//! Every layout round-trips the `Value` reference on a synthetic 10k-node
//! set, and point reads agree with the reference.

use relate::Value;

use super::{interleaved::Interleaved, offset_table::OffsetTable, today::Today};
use crate::codec::Codec;

/// Deterministic xorshift, so the set is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn value(rng: &mut Rng) -> Value {
    match rng.next() % 5 {
        0 => Value::Bool(rng.next().is_multiple_of(2)),
        1 => Value::Int(match rng.next() % 4 {
            0 => 0,
            1 => i64::MIN,
            2 => i64::MAX,
            _ => rng.next() as i64 >> (rng.next() % 64),
        }),
        2 => Value::Float(f64::from_bits(rng.next())),
        3 => Value::String("".into()),
        _ => {
            let len = (rng.next() % 40) as usize;
            let s: String = (0..len)
                .map(|_| char::from_u32(0x20 + (rng.next() % 0x600) as u32).unwrap_or('x'))
                .collect();
            Value::String(s.as_str().into())
        }
    }
}

/// Widths 0..=60 (including 0, 9 and 50+), key ids spread past `u8` and
/// `u16`, and one node whose strings push offsets past `u8`.
fn nodes() -> Vec<Vec<(u32, Value)>> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut out: Vec<Vec<(u32, Value)>> = (0..10_000)
        .map(|i| {
            let width = i % 61;
            let spread = [200u64, 70_000, 5_000_000][i % 3];
            let mut keys: Vec<u32> = (0..width).map(|_| (rng.next() % spread) as u32).collect();
            keys.sort_unstable();
            keys.dedup();
            keys.into_iter().map(|k| (k, value(&mut rng))).collect()
        })
        .collect();
    out.push(vec![
        (1, Value::String("a".repeat(70_000).as_str().into())),
        (2, Value::Int(-5)),
    ]);
    out
}

fn round_trip<C: Codec>() {
    for props in nodes() {
        let rec = C::encode(&props);
        let back = C::decode(&rec);
        assert_eq!(back.len(), props.len(), "{}", C::NAME);
        for ((k, v), (bk, bv)) in props.iter().zip(&back) {
            assert_eq!(k, bk, "{}", C::NAME);
            // Compare floats by bits so NaN payloads count.
            match (v, bv) {
                (Value::Float(a), Value::Float(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                _ => assert_eq!(v, bv, "{}", C::NAME),
            }
            match (v, C::get(&rec, *k)) {
                (Value::Float(a), Some(Value::Float(b))) => assert_eq!(a.to_bits(), b.to_bits()),
                (v, got) => assert_eq!(got.as_ref(), Some(v), "{}", C::NAME),
            }
            assert_eq!(
                C::get_int(&rec, *k),
                if let Value::Int(n) = v {
                    Some(*n)
                } else {
                    None
                }
            );
        }
        assert_eq!(C::get(&rec, u32::MAX), None, "{}", C::NAME);
        assert!(C::analytic_bytes(&rec) > 0 || props.is_empty());
    }
}

#[test]
fn today_round_trips() {
    round_trip::<Today>();
}

#[test]
fn interleaved_round_trips() {
    round_trip::<Interleaved>();
}

#[test]
fn offset_table_round_trips() {
    round_trip::<OffsetTable>();
}

/// The golden records pinned as hex literals here and in
/// `relate/relate-executor/src/store/record/tests.rs`: `u8`, `u16` and
/// `u32` key widths, `u8` and `u16` offset widths, and every scalar kind.
fn golden_records() -> Vec<Vec<(u32, Value)>> {
    vec![
        vec![
            (1, Value::Int(7)),
            (2, Value::Float(1.5)),
            (3, Value::Bool(true)),
            (4, Value::Bool(false)),
            (5, Value::String("hi".into())),
        ],
        vec![(1, Value::Int(-1)), (300, Value::String("wide".into()))],
        vec![(1, Value::Bool(true)), (70_000, Value::Int(i64::MIN))],
        vec![
            (1, Value::String("x".repeat(300).into())),
            (2, Value::Int(1)),
        ],
    ]
}

/// The hex of each golden record's bytes, in the same order, and identical
/// to the literals in `relate/relate-executor/src/store/record/tests.rs`.
/// The last record's payload is a 300-byte string, so its offsets widen
/// past a byte.
fn golden_hex() -> Vec<String> {
    vec![
        "00050102030405030402010500010909090e000000000000f83f026869".into(),
        "010201002c0103050001010477696465".into(),
        "0202010000007011010002030000ffffffffffffffffff01".into(),
        "04020102050300002e01ac0278787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787878787802".into(),
    ]
}

/// The offset-table layout encodes byte-identically to the shipped record
/// (`store::record` in relate-executor), so a drift in either crate fails
/// its own copy of these literals.
#[test]
fn the_offset_table_matches_the_shipped_record_bytes() {
    let got: Vec<String> = golden_records()
        .iter()
        .map(|r| {
            OffsetTable::encode(r)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        })
        .collect();
    assert_eq!(got, golden_hex());
}
