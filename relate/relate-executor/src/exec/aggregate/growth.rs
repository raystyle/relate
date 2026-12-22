//! Sub-linear growth primitives for large aggregation group tables (REL8-3358).
//!
//! Power-of-two doubling (`next_power_of_two`) wastes up to 100% slack past
//! `2^20` groups (reserving `2^21` slots for 1.05M groups). This module
//! supplies:
//!
//! 1. [`PagedVec<T>`] — append-only, `O(1)`-indexed chunked storage with
//!    4,096-element pages (`PAGE_SHIFT = 12`). Page 0 grows normally so small
//!    aggregations (`<= 4,096` groups) pay zero extra overhead; beyond 4,096
//!    elements, each new page reserves exactly 4,096 slots with zero copy
//!    stalls and `< 4,096` elements of tail slack regardless of total size.
//! 2. [`stepped_cap`] / [`stepped_buffer_growth`] — sub-linearly shrinking
//!    growth steps for `GroupTable::index`'s `IndexMap` entry buffer above
//!    65,536 groups (`32K` / `64K` / `128K` increments instead of doubling
//!    `1M -> 2M`).

use std::ops::{Index, IndexMut};

use crate::memory::{reserved_len, VEC_HEADER};

/// `2^12 = 4,096` elements per page.
const PAGE_SHIFT: usize = 12;
const PAGE_LEN: usize = 1 << PAGE_SHIFT;
const PAGE_MASK: usize = PAGE_LEN - 1;

/// Threshold above which `IndexMap` entry growth switches from power-of-two
/// doubling to stepped sub-linear increments.
pub(super) const STEPPED_INDEX_THRESHOLD: usize = 65_536;

/// Append-only chunked vector with `O(1)` shift/mask indexing and bounded tail
/// slack (`< 4,096` elements above page 0).
pub(super) struct PagedVec<T> {
    pages: Vec<Vec<T>>,
    len: usize,
}

impl<T> Default for PagedVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PagedVec<T> {
    pub(super) fn new() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }

    pub(super) fn push(&mut self, value: T) {
        let page_idx = self.len >> PAGE_SHIFT;
        if page_idx == self.pages.len() {
            let page = if page_idx == 0 {
                Vec::new()
            } else {
                Vec::with_capacity(PAGE_LEN)
            };
            self.pages.push(page);
        }
        self.pages[page_idx].push(value);
        self.len += 1;
    }

    pub(super) fn extend(&mut self, iter: impl IntoIterator<Item = T>) {
        for item in iter {
            self.push(item);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.len
    }
}

impl<T> Index<usize> for PagedVec<T> {
    type Output = T;

    #[inline]
    fn index(&self, idx: usize) -> &Self::Output {
        &self.pages[idx >> PAGE_SHIFT][idx & PAGE_MASK]
    }
}

impl<T> IndexMut<usize> for PagedVec<T> {
    #[inline]
    fn index_mut(&mut self, idx: usize) -> &mut Self::Output {
        &mut self.pages[idx >> PAGE_SHIFT][idx & PAGE_MASK]
    }
}

/// Reserved slot count of a [`PagedVec`] of length `len`: power-of-two up to
/// `PAGE_LEN` (4,096), then exact `PAGE_LEN`-element pages.
pub(super) fn paged_reserved_slots(len: usize) -> usize {
    if len == 0 {
        0
    } else if len <= PAGE_LEN {
        reserved_len(len)
    } else {
        len.div_ceil(PAGE_LEN) * PAGE_LEN
    }
}

/// Reserved byte count of a [`PagedVec`] of length `len` and element stride.
pub(super) fn paged_buffer_bytes(len: usize, stride: u64) -> u64 {
    if len == 0 {
        0
    } else {
        let pages = len.div_ceil(PAGE_LEN);
        let outer =
            VEC_HEADER.saturating_add((reserved_len(pages) as u64).saturating_mul(VEC_HEADER));
        outer.saturating_add((paged_reserved_slots(len) as u64).saturating_mul(stride))
    }
}

/// Byte delta of a [`PagedVec`] when its length grows from `old_len` to `new_len`.
pub(super) fn paged_buffer_growth(old_len: usize, new_len: usize, stride: u64) -> u64 {
    paged_buffer_bytes(new_len, stride).saturating_sub(paged_buffer_bytes(old_len, stride))
}

/// Stepped capacity target for large `IndexMap` entry arrays: doubles up to
/// 65,536, then grows in shrinking relative increments (`32K` up to 256K,
/// `64K` up to 1M, `128K` above 1M).
pub(super) fn stepped_cap(len: usize) -> usize {
    if len == 0 {
        0
    } else if len <= STEPPED_INDEX_THRESHOLD {
        reserved_len(len)
    } else {
        let step = if len <= 262_144 {
            32_768
        } else if len <= 1_048_576 {
            65_536
        } else {
            131_072
        };
        len.div_ceil(step) * step
    }
}

/// Reserved byte count of a stepped-growth buffer of length `len` and `stride`.
pub(super) fn stepped_buffer_bytes(len: usize, stride: u64) -> u64 {
    if len == 0 {
        0
    } else {
        VEC_HEADER.saturating_add((stepped_cap(len) as u64).saturating_mul(stride))
    }
}

/// Byte delta of a stepped-growth buffer when its length grows from `old_len` to `new_len`.
pub(super) fn stepped_buffer_growth(old_len: usize, new_len: usize, stride: u64) -> u64 {
    stepped_buffer_bytes(new_len, stride).saturating_sub(stepped_buffer_bytes(old_len, stride))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paged_vec_indexes_across_page_boundaries_with_bounded_slack() {
        let mut v = PagedVec::new();
        for i in 0..10_000usize {
            v.push(i * 3);
        }
        assert_eq!(v.len(), 10_000);
        for i in 0..10_000usize {
            assert_eq!(v[i], i * 3);
        }
        // At 1,050,000 groups, paged slack is < 4,096 slots instead of 1M doubling slack.
        let n = 1_050_000usize;
        let slack = paged_reserved_slots(n) - n;
        assert!(slack < PAGE_LEN, "slack={slack}");
    }

    #[test]
    fn stepped_cap_avoids_doubling_cliff_past_one_million() {
        assert_eq!(stepped_cap(0), 0);
        assert_eq!(stepped_cap(1024), 1024);
        assert_eq!(stepped_cap(65_536), 65_536);
        assert_eq!(stepped_cap(65_537), 98_304);
        assert_eq!(stepped_cap(1_048_577), 1_179_648);
        assert!(
            stepped_cap(1_632_803) < 1_750_000,
            "1.63M groups must stay well below 2^21 (2,097,152): {}",
            stepped_cap(1_632_803)
        );
    }
}
