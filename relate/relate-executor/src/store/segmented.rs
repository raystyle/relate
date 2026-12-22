//! The segmented id→entry geometry the store's two append-only tables share
//! ([`super::token_dict`]'s string dictionaries and [`super::label_sets`]'s
//! label-set table, ADR-0900): segments are allocated once and never move,
//! so a published entry is a plain index with no `Arc` clone.
//!
//! The geometry lives here, owned by neither table, so both place ids
//! through [`locate`] and size their slots through [`segment_len`] without
//! one table reaching into the other's module.

/// First segment holds `1 << FIRST_BITS` ids; segment `k` holds twice
/// segment `k - 1`.
const FIRST_BITS: u32 = 6;
/// Segments needed to cover the whole `u32` id space.
pub(crate) const SEGMENTS: usize = 27;

/// Slots segment `seg` holds (segment `0` holds `1 << FIRST_BITS`; each
/// later segment doubles), the one spelling both segmented tables allocate
/// their slots on.
#[inline]
pub(crate) fn segment_len(seg: usize) -> usize {
    1usize << (FIRST_BITS as usize + seg)
}

/// `(segment, offset)` of `id`: segment `k` starts at `(1 << (FIRST_BITS +
/// k)) - (1 << FIRST_BITS)`. The one placement both segmented tables (the
/// token dictionaries and the label-set table) index by.
#[inline]
pub(crate) fn locate(id: u32) -> (usize, usize) {
    let shifted = u64::from(id) + (1 << FIRST_BITS);
    let top = 63 - shifted.leading_zeros();
    let seg = (top - FIRST_BITS) as usize;
    (seg, (shifted - (1u64 << top)) as usize)
}
