//! The packed per-node property record (ADR-0909): one exact-size byte
//! record per node version, read through a borrowed [`ValueRef`] view.
//!
//! Layout, in order: a header byte (key-id width in bits 0-1, offset width
//! in bits 2-3, each `u8`/`u16`/`u32` chosen per record), the property count
//! (one byte `0..=254`, or [`COUNT_ESCAPE`] and a `u32` little-endian count
//! for 255 or more properties, so every section offset is a function of two
//! header bytes), the key ids sorted ascending, one type tag per property, an
//! offset table (each entry the start of that value inside the payload; a
//! value ends where the next begins), then the payload. An empty property
//! map is the empty record.
//!
//! Payloads by tag: zigzag-varint integers, 8-byte little-endian floats,
//! tag-only booleans, varint-length-prefixed UTF-8 strings, and
//! length-prefixed nested list and map bodies whose elements carry their
//! own tag. Temporal, point, uuid and vector values (a small share of
//! stored properties) keep the tagged-JSON spelling the WAL and checkpoints
//! already carry, as a length-prefixed blob. A string in the civil date or
//! datetime grammar is stored as its fixed-width pack under its own tag and
//! reads back as the identical string.

mod civil;
mod encode;
mod gather;
mod slot_const;
mod view;

#[cfg(test)]
mod civil_tests;
#[cfg(test)]
mod gather_str_tests;
#[cfg(test)]
mod tests;

pub(crate) use encode::encode;
pub(crate) use gather::{gather, utf8_char_range, Fixed, Gathered, StrBlock, STR_BLOCK};
pub(crate) use slot_const::StrConst;
pub(crate) use view::{RecordView, Slot, StrRef, ValueRef};

/// The count byte that announces a `u32` little-endian count (a record of
/// 255 or more properties).
const COUNT_ESCAPE: u8 = 0xFF;

const TAG_NULL: u8 = 0;
const TAG_FALSE: u8 = 1;
const TAG_TRUE: u8 = 2;
const TAG_INT: u8 = 3;
const TAG_FLOAT: u8 = 4;
const TAG_STR: u8 = 5;
const TAG_LIST: u8 = 6;
const TAG_MAP: u8 = 7;
const TAG_JSON: u8 = 8;
/// The civil packs (ADR-0909 decision 2): a date, datetime or offset
/// datetime string held as its fixed 3, 8 or 10 byte pack, no length prefix.
const TAG_DATE: u8 = 9;
const TAG_DATETIME: u8 = 10;
const TAG_DATETIME_OFFSET: u8 = 11;
/// A temporal value's tagged-JSON blob, under its own tag so a reader that
/// needs only "this is a temporal" (the byte account) never parses it.
const TAG_TEMPORAL: u8 = 12;
/// A byte array (ADR-0915): a varint length, then the raw bytes.
const TAG_BYTES: u8 = 13;

/// Width code (0, 1, 2 for `u8`, `u16`, `u32`) of the narrowest unsigned
/// integer holding `max`.
fn width_code(max: usize) -> u8 {
    if max <= usize::from(u8::MAX) {
        0
    } else if max <= usize::from(u16::MAX) {
        1
    } else {
        2
    }
}
