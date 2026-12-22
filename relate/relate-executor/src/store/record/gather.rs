//! The column gather: one property key from a slice of records into a
//! typed fixed-width column, a validity bitmap and a side list of the
//! rows that are not valid.
//!
//! The decode loop has no data-dependent branch: every slot is decoded as
//! if it held the column's type, the result is masked by a validity bit
//! computed from the tag with arithmetic, and the row's index is appended
//! to the side list by advancing a length, not by an `if`. A row without
//! the key, or holding another type, is thereby reported (bit clear, index
//! in the side list) and its value is zero; the caller answers it from
//! the general evaluator.

use super::view::Slot;
use super::{TAG_FALSE, TAG_FLOAT, TAG_INT, TAG_STR, TAG_TRUE};
use crate::adjacency::bitpack::unzigzag;

/// A column element type decoded straight from a [`Slot`].
pub(crate) trait Fixed: Copy + Default {
    /// The decoded value (zero when the slot is not this type) and its
    /// validity, as `1` or `0`.
    fn decode(slot: &Slot<'_>) -> (Self, u64);
}

/// The longest varint of a `u64`.
const VARINT_MAX: usize = 10;

impl Fixed for i64 {
    fn decode(slot: &Slot<'_>) -> (Self, u64) {
        let mut buf = [0u8; VARINT_MAX];
        let n = slot.payload.len().min(VARINT_MAX);
        buf[..n].copy_from_slice(&slot.payload[..n]);
        // Fold the continuation bytes without exiting early: `live` stays
        // all ones up to and including the terminating byte, then zero.
        let (mut z, mut live) = (0u64, u64::MAX);
        for (i, &b) in buf.iter().enumerate() {
            z |= (u64::from(b & 0x7f) << (7 * i)) & live;
            live &= 0u64.wrapping_sub(u64::from(b >> 7));
        }
        let ok = u64::from(slot.tag == TAG_INT);
        let value = unzigzag(z);
        (value & 0i64.wrapping_sub(ok as i64), ok)
    }
}

impl Fixed for f64 {
    fn decode(slot: &Slot<'_>) -> (Self, u64) {
        let mut buf = [0u8; 8];
        let n = slot.payload.len().min(8);
        buf[..n].copy_from_slice(&slot.payload[..n]);
        let ok = u64::from(slot.tag == TAG_FLOAT);
        let bits = u64::from_le_bytes(buf) & 0u64.wrapping_sub(ok);
        (f64::from_bits(bits), ok)
    }
}

impl Fixed for bool {
    fn decode(slot: &Slot<'_>) -> (Self, u64) {
        let is_true = slot.tag == TAG_TRUE;
        (is_true, u64::from(is_true | (slot.tag == TAG_FALSE)))
    }
}

/// A gathered column: `values[i]` is meaningful only where bit `i` of the
/// validity bitmap is set; every other row's index is in `misses`, in
/// ascending order.
pub(crate) struct Gathered<T> {
    pub(crate) values: Vec<T>,
    valid: Vec<u64>,
    pub(crate) misses: Vec<usize>,
}

impl<T> Gathered<T> {
    pub(crate) fn is_valid(&self, i: usize) -> bool {
        self.valid[i / 64] >> (i % 64) & 1 == 1
    }
}

/// Decode `slots` (one per row; [`Slot::ABSENT`] for a row without the
/// key) into a column of `T`.
pub(crate) fn gather<'a, T: Fixed>(slots: impl ExactSizeIterator<Item = Slot<'a>>) -> Gathered<T> {
    let mut values = vec![T::default(); slots.len()];
    let mut valid = vec![0u64; slots.len().div_ceil(64)];
    let mut misses = vec![0usize; slots.len()];
    let mut missed = 0;
    for (i, ref slot) in slots.enumerate() {
        let (value, ok) = T::decode(slot);
        values[i] = value;
        valid[i / 64] |= ok << (i % 64);
        misses[missed] = i;
        missed += (ok ^ 1) as usize;
    }
    misses.truncate(missed);
    Gathered {
        values,
        valid,
        misses,
    }
}

/// Rows one [`StrBlock`] holds. A block lives on the stack, so a string
/// gather allocates nothing, per row or per batch.
pub(crate) const STR_BLOCK: usize = 256;

/// One gathered block of a string column: for a row holding a plain
/// string (`TAG_STR`), `values[i]` is that string's bytes, borrowed from the
/// record (a pointer and a length, nothing copied) and bit `i` of the
/// validity bitmap is set. Every other row (a civil-packed timestamp,
/// another type, a missing key) is in the miss list, in ascending order,
/// with its undecoded slot, and its value is the empty slice. The caller
/// answers a miss from the slot: a packed timestamp from its integer
/// fields, anything else through the general evaluator.
pub(crate) struct StrBlock<'a> {
    values: [&'a [u8]; STR_BLOCK],
    valid: [u64; STR_BLOCK / 64],
    misses: [(u16, Slot<'a>); STR_BLOCK],
    missed: usize,
    len: usize,
}

impl<'a> StrBlock<'a> {
    pub(crate) fn new() -> Self {
        Self {
            values: [&[]; STR_BLOCK],
            valid: [0; STR_BLOCK / 64],
            misses: [(0, Slot::ABSENT); STR_BLOCK],
            missed: 0,
            len: 0,
        }
    }

    /// Decode `slots` (at most [`STR_BLOCK`], one per row; [`Slot::ABSENT`]
    /// for a row without the key) into the block, replacing its contents.
    /// The validity bit comes from the tag, and a row that is not a plain
    /// string is appended to the miss list by advancing its length.
    pub(crate) fn fill(&mut self, slots: impl ExactSizeIterator<Item = Slot<'a>>) {
        relate_core::invariant!(slots.len() <= STR_BLOCK, "a block holds {STR_BLOCK} rows");
        self.len = slots.len();
        self.valid = [0; STR_BLOCK / 64];
        self.missed = 0;
        for (i, slot) in slots.enumerate() {
            let ok = u64::from(slot.tag == TAG_STR);
            self.valid[i / 64] |= ok << (i % 64);
            self.values[i] = if ok == 1 { slot.str_body() } else { &[] };
            self.misses[self.missed] = (i as u16, slot);
            self.missed += (ok ^ 1) as usize;
        }
    }

    /// The rows of the block.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn is_valid(&self, i: usize) -> bool {
        self.valid[i / 64] >> (i % 64) & 1 == 1
    }

    /// Row `i`'s string bytes; meaningful where [`Self::is_valid`].
    pub(crate) fn value(&self, i: usize) -> &'a [u8] {
        self.values[i]
    }

    /// The rows that are not plain strings, in ascending order, with their
    /// slots.
    pub(crate) fn misses(&self) -> &[(u16, Slot<'a>)] {
        &self.misses[..self.missed]
    }
}

/// The byte range of the characters `start..start + len` of `bytes`, a
/// UTF-8 string, found by counting lead bytes: no validation of the whole
/// string, the characters past the range are never visited.
pub(crate) fn utf8_char_range(bytes: &[u8], start: usize, len: usize) -> &[u8] {
    let boundary = |from: usize, chars: usize| {
        let mut seen = 0;
        for (i, &b) in bytes.iter().enumerate().skip(from) {
            if b & 0xc0 != 0x80 {
                if seen == chars {
                    return i;
                }
                seen += 1;
            }
        }
        bytes.len()
    };
    let begin = boundary(0, start);
    let end = if len == usize::MAX {
        bytes.len()
    } else {
        boundary(begin, len)
    };
    &bytes[begin..end]
}
