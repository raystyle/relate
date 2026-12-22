use std::sync::Arc;

use proptest::prelude::*;
use relate_core::temporal::Temporal;
use relate_core::{Value, ValueMap};
use relate_model::{VectorCoordKind, VectorCoords};

use super::view::StrRef;
use super::*;

fn encode_map(map: &[(u32, Value)]) -> Box<[u8]> {
    encode(map.iter().map(|(k, v)| (*k, v))).unwrap()
}

fn round_trip(map: &[(u32, Value)]) -> Vec<(u32, Value)> {
    let bytes = encode_map(map);
    let view = RecordView::new(&bytes);
    assert_eq!(view.len(), map.len());
    view.iter().map(|(k, v)| (k, v.to_owned())).collect()
}

/// The golden records pinned as hex literals here and in
/// `testing/relate-property-bench/src/layout/tests.rs`: `u8`, `u16` and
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
/// to the literals in `testing/relate-property-bench/src/layout/tests.rs`.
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

#[test]
fn an_empty_map_is_the_empty_record() {
    let bytes = encode_map(&[]);
    assert!(bytes.is_empty());
    let nulls = [(1, Value::Null)];
    assert!(encode_map(&nulls).is_empty());
    let view = RecordView::new(&bytes);
    assert_eq!(view.len(), 0);
    assert!(view.get(1).is_none());
}

#[test]
fn insertion_order_does_not_change_the_bytes() {
    let a = [
        (9, Value::Int(-4)),
        (2, Value::String("x".into())),
        (5, Value::Bool(true)),
    ];
    let b = [a[2].clone(), a[0].clone(), a[1].clone()];
    assert_eq!(encode_map(&a), encode_map(&b));
}

#[test]
fn a_repeated_key_id_is_an_error() {
    let v = Value::Int(1);
    assert!(encode([(3, &v), (3, &v)]).is_err());
}

#[test]
fn a_record_with_a_70_kib_string_uses_u32_offsets() {
    let big = Value::String("x".repeat(70 * 1024).into());
    let map = [(1, big), (2, Value::Int(7))];
    let bytes = encode_map(&map);
    assert_eq!(bytes[0] >> 2, 2);
    assert_eq!(round_trip(&map), map);
}

#[test]
fn key_ids_above_255_widen_the_key_array() {
    let map = [(1, Value::Int(1)), (300, Value::Int(2))];
    assert_eq!(encode_map(&map)[0] & 3, 1);
    assert_eq!(round_trip(&map), map);
    let wide = [(70_000, Value::Int(3))];
    assert_eq!(encode_map(&wide)[0] & 3, 2);
    assert_eq!(round_trip(&wide), wide);
    assert_eq!(encode_map(&[(255, Value::Int(1))])[0] & 3, 0);
}

#[test]
fn get_reads_one_value_and_misses_absent_keys() {
    let map = [
        (4, Value::String("four".into())),
        (8, Value::Float(1.5)),
        (6, Value::Bool(false)),
    ];
    let bytes = encode_map(&map);
    let view = RecordView::new(&bytes);
    assert!(matches!(view.get(4), Some(ValueRef::Str(s)) if &*s == "four"));
    assert!(matches!(view.get(8), Some(ValueRef::Float(f)) if f == 1.5));
    assert!(matches!(view.get(6), Some(ValueRef::Bool(false))));
    assert!(view.get(5).is_none());
}

/// ADR-0915: a byte array packs as its raw bytes under its own tag, the
/// empty array and every byte value included, and reads back unchanged.
#[test]
fn a_byte_array_round_trips_as_raw_bytes() {
    let map = [
        (1, Value::Bytes(Vec::<u8>::new().into())),
        (2, Value::Bytes((0..=255u8).collect::<Vec<u8>>().into())),
    ];
    assert_eq!(round_trip(&map), map);
    let bytes = encode_map(&map);
    let view = RecordView::new(&bytes);
    assert!(matches!(view.get(2), Some(ValueRef::Bytes(b)) if b.len() == 256));
}

#[test]
fn an_inline_string_derefs_like_a_record_string() {
    let mut buf = [0u8; 32];
    buf[..10].copy_from_slice(b"2010-03-13");
    let inline = StrRef::Inline { len: 10, buf };
    assert_eq!(&*inline, "2010-03-13");
}

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        prop_oneof![
            any::<f64>().prop_filter("NaN is not equal to itself", |f| !f.is_nan()),
            Just(f64::INFINITY),
            Just(-0.0)
        ]
        .prop_map(Value::Float),
        ".{0,40}".prop_map(|s| Value::String(s.into())),
        any::<u128>().prop_map(Value::Uuid),
        (0i32..100_000).prop_map(|d| Value::Temporal(Box::new(Temporal::Date(
            chrono::NaiveDate::from_num_days_from_ce_opt(d).unwrap()
        )))),
        proptest::collection::vec(-1000.0f32..1000.0, 1..5)
            .prop_map(|xs| Value::vector(VectorCoordKind::Float32, VectorCoords::from_f32(xs))),
    ]
}

fn value() -> impl Strategy<Value = Value> {
    leaf().prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(|xs| Value::List(Arc::new(xs))),
            proptest::collection::vec(("[a-z]{0,5}", inner), 0..4)
                .prop_map(|kv| Value::Map(Arc::new(kv.into_iter().collect::<ValueMap>()))),
        ]
    })
}

proptest! {
    #[test]
    fn encode_view_to_owned_round_trips(
        map in proptest::collection::btree_map(0u32..100_000, value(), 0..12)
    ) {
        let want: Vec<(u32, Value)> =
            map.into_iter().filter(|(_, v)| !v.is_null()).collect();
        prop_assert_eq!(round_trip(&want), want.clone());
        let bytes = encode_map(&want);
        let view = RecordView::new(&bytes);
        for (k, v) in &want {
            prop_assert_eq!(&view.get(*k).unwrap().to_owned(), v);
        }
    }
}

#[test]
fn props_view_over_slots_yields_the_stored_values() {
    use crate::store::{CompactProps, Interner};
    let interner = Interner::default();
    let list = Value::List(Arc::new(vec![Value::Int(1)]));
    let mut props = CompactProps::default();
    props.set(interner.intern_key("a"), Value::Int(7));
    props.set(interner.intern_key("b"), Value::String(Arc::from("x")));
    props.set(interner.intern_key("c"), list.clone());
    let view = props.view();
    assert_eq!(props.len(), 3);
    assert!(matches!(
        view.get(interner.intern_key("a")),
        Some(ValueRef::Int(7))
    ));
    assert!(matches!(view.get(interner.intern_key("b")), Some(ValueRef::Str(s)) if &*s == "x"));
    assert_eq!(view.get(interner.intern_key("c")).unwrap().to_owned(), list);
    assert!(view.get(interner.intern_key("zz")).is_none());
    assert_eq!(view.iter().count(), 3);
    assert_eq!(CompactProps::default().len(), 0);
}

/// Records holding key 1 as `value` (or not at all) for the gather tests.
fn gather_rows(values: &[Option<Value>]) -> Vec<Box<[u8]>> {
    values
        .iter()
        .map(|v| match v {
            Some(v) => encode_map(&[(0, Value::Int(7)), (1, v.clone()), (2, Value::Int(9))]),
            None => encode_map(&[(0, Value::Int(7))]),
        })
        .collect()
}

fn gather_key<T: Fixed>(rows: &[Box<[u8]>]) -> Gathered<T> {
    let mut hint = 0;
    let slots: Vec<Slot<'_>> = rows
        .iter()
        .map(|r| {
            RecordView::new(r)
                .slot_hinted(1, &mut hint)
                .unwrap_or(Slot::ABSENT)
        })
        .collect();
    gather(slots.into_iter())
}

#[test]
fn a_position_hint_never_changes_which_slot_is_read() {
    // Key 5 sits at position 0, 1 or 2 depending on the record; the
    // hint carried from one record to the next is right, wrong or stale.
    let rows = [
        encode_map(&[(5, Value::Int(1)), (6, Value::Int(2))]),
        encode_map(&[(1, Value::Int(0)), (5, Value::Int(3)), (6, Value::Int(4))]),
        encode_map(&[(1, Value::Int(0)), (2, Value::Int(0)), (5, Value::Int(5))]),
        encode_map(&[(1, Value::Int(0))]),
        encode_map(&[(5, Value::Int(6))]),
    ];
    let mut hint = 0;
    let read: Vec<Option<i64>> = rows
        .iter()
        .map(|r| match RecordView::new(r).slot_hinted(5, &mut hint) {
            Some(slot) => match slot.value() {
                ValueRef::Int(i) => Some(i),
                _ => panic!("key 5 holds an integer"),
            },
            None => None,
        })
        .collect();
    assert_eq!(read, vec![Some(1), Some(3), Some(5), None, Some(6)]);
}

#[test]
fn one_byte_widths_read_like_the_wide_ones() {
    // A record small enough for u8 key and offset widths, and one whose
    // payload pushes the offsets past u8.
    let small = encode_map(&[(1, Value::Int(1)), (2, Value::String("ab".into()))]);
    assert_eq!(small[0], 0, "u8 key and u8 offset widths");
    let view = RecordView::new(&small);
    assert!(matches!(view.get(2), Some(ValueRef::Str(s)) if &*s == "ab"));
    let wide = encode_map(&[
        (1, Value::String("x".repeat(300).into())),
        (2, Value::String("tail".into())),
    ]);
    assert_ne!(wide[0] >> 2, 0, "offsets wider than a byte");
    assert!(matches!(RecordView::new(&wide).get(2), Some(ValueRef::Str(s)) if &*s == "tail"));
}

#[test]
fn the_gather_reports_missing_and_foreign_rows_through_validity_and_misses() {
    let rows = gather_rows(&[
        Some(Value::Int(-3)),
        None,
        Some(Value::Float(1.5)),
        Some(Value::Int(i64::MAX)),
        Some(Value::String("s".into())),
        Some(Value::Int(i64::MIN)),
        Some(Value::Int(300)),
    ]);
    let ints = gather_key::<i64>(&rows);
    assert_eq!(ints.misses, vec![1, 2, 4]);
    let valid: Vec<(usize, i64)> = (0..rows.len())
        .filter(|&i| ints.is_valid(i))
        .map(|i| (i, ints.values[i]))
        .collect();
    assert_eq!(valid, vec![(0, -3), (3, i64::MAX), (5, i64::MIN), (6, 300)]);

    let floats = gather_key::<f64>(&rows);
    assert_eq!(floats.misses, vec![0, 1, 3, 4, 5, 6]);
    assert!(floats.is_valid(2) && floats.values[2] == 1.5);
}

#[test]
fn the_gather_decodes_booleans() {
    let rows = gather_rows(&[Some(Value::Bool(true)), Some(Value::Bool(false)), None]);
    let bools = gather_key::<bool>(&rows);
    assert_eq!(bools.misses, vec![2]);
    assert!(bools.is_valid(0) && bools.values[0]);
    assert!(bools.is_valid(1) && !bools.values[1]);
}

#[test]
fn the_golden_records_encode_to_pinned_bytes() {
    let got: Vec<String> = golden_records()
        .iter()
        .map(|r| encode_map(r).iter().map(|b| format!("{b:02x}")).collect())
        .collect();
    assert_eq!(got, golden_hex());
}

/// One value of every tag the codec writes: int, float, bool, strings at
/// inline and record sizes, the three civil packs, a plain string, list,
/// map, temporal, point, uuid and vector.
fn one_of_every_tag() -> Vec<Value> {
    vec![
        Value::Int(-7),
        Value::Int(i64::MAX),
        Value::Float(2.5),
        Value::Bool(true),
        Value::Bool(false),
        Value::String("".into()),
        Value::String("inline".into()),
        Value::String("x".repeat(300).into()),
        Value::String("2010-03-13".into()),
        Value::String("2010-03-13T10:11:12.123".into()),
        Value::String("2010-03-13T10:11:12.5+05:30".into()),
        Value::List(Arc::new(vec![Value::Int(1), Value::String("a".into())])),
        Value::Map(Arc::new(
            [("k".to_string(), Value::Int(1))]
                .into_iter()
                .collect::<ValueMap>(),
        )),
        Value::Temporal(Box::new(Temporal::Date(
            chrono::NaiveDate::from_ymd_opt(2020, 1, 2).unwrap(),
        ))),
        Value::Point(Box::new(relate_core::PointValue::cartesian_2d(1.0, 2.0))),
        Value::Uuid(0x1234_5678_9abc_def0_1234_5678_9abc_def0),
        Value::vector(
            VectorCoordKind::Float32,
            VectorCoords::from_f32(vec![1.0, 2.0]),
        ),
    ]
}

#[test]
fn only_a_point_reads_as_a_point_in_both_forms() {
    for value in one_of_every_tag() {
        let want = matches!(value, Value::Point(_));
        assert_eq!(ValueRef::from(&value).is_point(), want, "{value:?}");
        let bytes = encode_map(&[(1, value.clone())]);
        let view = RecordView::new(&bytes);
        assert_eq!(view.get(1).expect("present").is_point(), want, "{value:?}");
    }
}

#[test]
fn get_owned_equals_get_then_to_owned_for_every_tag() {
    let values = one_of_every_tag();
    let map: Vec<(u32, Value)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i as u32 * 2 + 1, v.clone()))
        .collect();
    let bytes = encode_map(&map);
    let view = RecordView::new(&bytes);
    for (k, v) in &map {
        assert_eq!(
            view.get_owned(*k),
            view.get(*k).map(|r| r.to_owned()),
            "key {k}"
        );
        assert_eq!(view.get_owned(*k).as_ref(), Some(v));
    }
    // Absent keys: even ids between, below the first and above the last.
    for k in [0, 2, 4, 1000, u32::MAX] {
        assert!(view.get_owned(k).is_none());
        assert!(view.get(k).is_none());
    }
}

/// A record of `n` int properties at key ids `base, base + step, ...`.
fn int_map(n: usize, base: u32, step: u32) -> Vec<(u32, Value)> {
    (0..n as u32)
        .map(|i| (base + i * step, Value::Int(i64::from(i) - 3)))
        .collect()
}

#[test]
fn the_property_count_round_trips_across_the_escape() {
    for n in [0usize, 1, 127, 128, 254, 255, 256, 1000] {
        let map = int_map(n, 1, 1);
        let bytes = encode_map(&map);
        assert_eq!(round_trip(&map), map, "count {n}");
        let view = RecordView::new(&bytes);
        assert_eq!(view.len(), n);
        for (k, v) in &map {
            assert_eq!(view.get_owned(*k).as_ref(), Some(v));
            assert_eq!(view.get(*k).map(|r| r.to_owned()).as_ref(), Some(v));
        }
        if n > 0 {
            // The count byte is inline below the escape; the escape holds a
            // little-endian u32 count.
            if n < 255 {
                assert_eq!(usize::from(bytes[1]), n);
            } else {
                assert_eq!(bytes[1], COUNT_ESCAPE);
                assert_eq!(
                    u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize,
                    n
                );
            }
        }
    }
}

#[test]
fn record_size_follows_the_one_byte_count_and_the_escape() {
    // Ids 1..=n at one byte each (n <= 255): header + count bytes + per
    // entry key, tag, offset and one payload byte for a small int.
    for (n, count_bytes) in [(1usize, 1usize), (127, 1), (128, 1), (254, 1), (255, 5)] {
        let map: Vec<(u32, Value)> = (0..n as u32).map(|i| (i + 1, Value::Int(0))).collect();
        assert_eq!(encode_map(&map).len(), 1 + count_bytes + n * 4, "count {n}");
    }
}

#[test]
fn find_hits_misses_and_edges_at_every_width() {
    for n in [1usize, 2, 7, 8, 9, 16, 31, 32, 33, 64, 128, 200] {
        let map = int_map(n, 10, 2); // even ids 10, 12, ...
        let bytes = encode_map(&map);
        let last = map[n - 1].0;
        assert_eq!(bytes[0] & 3, u8::from(last > 255), "count {n}");
        let view = RecordView::new(&bytes);
        for (k, v) in &map {
            assert_eq!(view.get_owned(*k).as_ref(), Some(v));
        }
        for miss in [0, 9, 11, last + 1, last + 2, 255, 256, 70_000, u32::MAX] {
            if !map.iter().any(|(k, _)| *k == miss) {
                assert!(view.get(miss).is_none(), "count {n} miss {miss}");
                assert!(view.get_owned(miss).is_none());
            }
        }
    }
}

#[test]
fn a_key_id_wider_than_the_record_key_width_is_a_miss() {
    let narrow = encode_map(&[(1, Value::Int(1)), (200, Value::Int(2))]);
    assert_eq!(narrow[0] & 3, 0);
    let view = RecordView::new(&narrow);
    for k in [256, 257, 65_536, u32::MAX] {
        assert!(view.get_owned(k).is_none());
    }
    // A key that wraps to a present byte (256 + 1) must not hit.
    assert!(view.get(257).is_none());
    let wide = encode_map(&[
        (1, Value::Int(1)),
        (300, Value::Int(2)),
        (70_000, Value::Int(3)),
    ]);
    assert_eq!(wide[0] & 3, 2);
    let view = RecordView::new(&wide);
    assert_eq!(view.get_owned(300), Some(Value::Int(2)));
    assert_eq!(view.get_owned(70_000), Some(Value::Int(3)));
    assert!(view.get_owned(301).is_none());
    assert!(view.get_owned(u32::MAX).is_none());
    let mid = encode_map(&[(1, Value::Int(1)), (300, Value::Int(2))]);
    let view = RecordView::new(&mid);
    assert!(view.get_owned(65_536 + 300).is_none());
}

#[test]
fn the_byte_search_agrees_with_a_reference() {
    use super::view::find_byte;
    // Every sorted key set of up to 12 keys drawn from a small alphabet that
    // includes 0x00, 0x01, 0x80, 0xFE and 0xFF, against every probe.
    let alphabet = [0u8, 1, 2, 3, 0x7F, 0x80, 0x81, 0xFE, 0xFF];
    for mask in 0u32..(1 << alphabet.len()) {
        let keys: Vec<u8> = (0..alphabet.len())
            .filter(|i| mask >> i & 1 == 1)
            .map(|i| alphabet[i])
            .collect();
        for probe in alphabet.iter().copied().chain([4, 100, 0xFD]) {
            let want = keys.iter().position(|&b| b == probe);
            assert_eq!(find_byte(&keys, probe), want);
        }
    }
}

/// A record of 300 integer properties: its count takes the escape header
/// and its key ids widen past a byte.
fn wide_record() -> Vec<(u32, Value)> {
    (0..300u32)
        .map(|k| (k * 3, Value::Int(i64::from(k) - 7)))
        .collect()
}

#[test]
fn a_hinted_read_equals_get_owned_for_any_hint() {
    let mut records = golden_records();
    records.push(wide_record());
    records.push(Vec::new());
    for record in &records {
        let bytes = encode_map(record);
        let view = RecordView::new(&bytes);
        for start in [0usize, 1, 4, 299, 10_000] {
            // One hint carried across every probe, hits and misses alike,
            // as a batch carries it from row to row.
            let mut hint = start;
            for key in (0..1000u32).chain([70_000]) {
                assert_eq!(
                    view.get_owned_hinted(key, &mut hint),
                    view.get_owned(key),
                    "key {key}, hint start {start}"
                );
            }
        }
    }
}

/// A temporal or point the stored JSON form cannot carry (a duration below
/// the checked bound, a point with a non-finite coordinate) is refused at
/// encode with a typed error, never stored to panic a later read; one the
/// form carries still round-trips, the bound's own edge included.
#[test]
fn a_value_the_stored_form_cannot_carry_is_refused_at_encode() {
    let below = Value::temporal(Temporal::Duration {
        months: 0,
        days: 0,
        nanos: i64::MIN as i128 * 1_000_000_000 - 42,
    });
    let nan_point = Value::Point(Box::new(relate_core::PointValue::cartesian_2d(
        f64::NAN,
        2.0,
    )));
    for bad in [&below, &nan_point] {
        assert!(encode([(1u32, bad)]).is_err(), "{bad:?}");
    }
    let edge = Value::temporal(Temporal::Duration {
        months: 0,
        days: 0,
        nanos: (i64::MIN as i128 + 1) * 1_000_000_000 - 42,
    });
    assert_eq!(round_trip(&[(1, edge.clone())]), vec![(1, edge)]);
}
