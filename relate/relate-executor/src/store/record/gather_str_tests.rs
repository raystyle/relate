//! The string block: plain strings are borrowed slices of the record, every
//! other row is a miss with its slot, and the packed year and the character
//! range agree with the general reads.

use proptest::prelude::*;
use relate_core::Value;

use super::*;

fn record_of(value: Option<&Value>) -> Box<[u8]> {
    encode(value.map(|v| (1u32, v))).unwrap()
}

#[test]
fn a_block_separates_plain_strings_from_every_other_row() {
    let values = [
        Some(Value::String("plain".into())),
        Some(Value::String("2010-03-13 07:37:21".into())),
        Some(Value::String("ñandú".into())),
        Some(Value::Int(7)),
        None,
        Some(Value::String("".into())),
    ];
    let records: Vec<Box<[u8]>> = values.iter().map(|v| record_of(v.as_ref())).collect();
    let views: Vec<RecordView<'_>> = records.iter().map(|r| RecordView::new(r)).collect();
    let mut block = StrBlock::new();
    block.fill(
        views
            .iter()
            .map(|v| v.slot_hinted(1, &mut 0).unwrap_or(Slot::ABSENT)),
    );
    assert_eq!(block.len(), 6);
    let valid: Vec<bool> = (0..6).map(|i| block.is_valid(i)).collect();
    assert_eq!(valid, [true, false, true, false, false, true]);
    assert_eq!(block.value(0), b"plain");
    assert_eq!(block.value(2), "ñandú".as_bytes());
    assert_eq!(block.value(5), b"");
    let missed: Vec<u16> = block.misses().iter().map(|(row, _)| *row).collect();
    assert_eq!(missed, [1, 3, 4]);
    // A refill replaces the earlier contents.
    block.fill(std::iter::once(Slot::ABSENT));
    assert_eq!(
        (block.len(), block.is_valid(0), block.misses().len()),
        (1, false, 1)
    );
}

proptest! {
    #[test]
    fn the_character_range_is_the_evaluators(
        s in ".{0,12}", start in 0usize..8, len in 0usize..8
    ) {
        let got = utf8_char_range(s.as_bytes(), start, len);
        let want: String = s.chars().skip(start).take(len).collect();
        prop_assert_eq!(std::str::from_utf8(got).unwrap(), want);
    }

    #[test]
    fn the_packed_year_is_the_first_four_characters(
        s in prop_oneof![
            "[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|1[0-9]|2[0-8])",
            "[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|1[0-9]|2[0-8])[ T][01][0-9]:[0-5][0-9]:[0-5][0-9](\\.[0-9]{1,3})?",
            "[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|1[0-9]|2[0-8])T[01][0-9]:[0-5][0-9]:[0-5][0-9](Z|\\+0[0-9]:[0-5][0-9]|-0[1-9]:[0-5][0-9])",
        ]
    ) {
        let bytes = record_of(Some(&Value::String(s.as_str().into())));
        let slot = RecordView::new(&bytes).slot_hinted(1, &mut 0).unwrap();
        prop_assert_eq!(slot.civil_year().map(|y| y.to_vec()), Some(s.as_bytes()[..4].to_vec()));
    }
}

#[test]
#[should_panic(expected = "a block holds 256 rows")]
fn filling_a_block_past_its_capacity_panics() {
    let mut block = StrBlock::new();
    block.fill(
        std::iter::repeat_n(Slot::ABSENT, STR_BLOCK + 1)
            .collect::<Vec<_>>()
            .into_iter(),
    );
}
