//! Epoch-scoped sampled `CONTAINS` estimate memo (LABS-643), split out of
//! `graph/index.rs` to keep the index-container file well under the 1k-line
//! ceiling.

use std::collections::HashMap;

use relate_core::NodeId;
use relate_names::LabelId;
use relate_names::PropKeyId;
use relate_planner::ContainsCount;

use super::{visible_version, Graph};
use crate::store::ValueRef;

/// How many of a label's nodes a sampled `CONTAINS` estimate reads before
/// it extrapolates (LABS-643): enough that a rare needle still surfaces in
/// the sample of a million-row label, few enough that the plan-time read
/// stays a bounded microsecond cost, never a scan. `pub(crate)` for the
/// pattern-stats tests, which size labels around it.
pub(crate) const CONTAINS_SAMPLE_BOUND: usize = 1024;

/// The floor on a sampled estimate, as a divisor of the label's rows
/// (LABS-643): an unindexed `CONTAINS` filter still pays the whole-label
/// scan, so its estimate never drops below 1% of the label. Low enough
/// that the survivor count still beats a competing label scan (GBL SF0.1
/// q19: a 160-row floor on the 16k Tag label still seeds ahead of
/// Place's 1,460 whole-label rows), high enough that it never undercuts
/// an index-served seed (GBL q2/q16: the 1%-of-Post floor loses to the
/// RANGE-equality person/place seed, where anchoring on a whole-post
/// content scan is the 200 ms plan).
const CONTAINS_SAMPLE_FLOOR_DIVISOR: u64 = 100;

/// How many needle estimates one committed epoch's
/// [`ContainsMemo`](struct@ContainsMemo) keeps. The memo is keyed by a
/// query-supplied needle, so it is a query-controlled map — the memory
/// discipline the charged stats maps (`pair_counts`, `label_counts`)
/// solve with `used_bytes`, this one solves with a hard cap: past it the
/// memo clears and the next caller resamples.
const CONTAINS_MEMO_CAP: usize = 64;

/// One interned `(label, key)` pair's needle estimates: the needle texts
/// and their sampled counts, few enough per pair that a borrowed linear
/// scan beats hashing an owned triple.
#[derive(Default, Debug)]
struct NeedleEstimates(Vec<(Box<str>, ContainsCount)>);

impl NeedleEstimates {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn get(&self, needle: &str) -> Option<ContainsCount> {
        self.0
            .iter()
            .find(|(text, _)| text.as_ref() == needle)
            .map(|(_, count)| *count)
    }

    fn insert(&mut self, needle: &str, count: ContainsCount) {
        match self.0.iter_mut().find(|(text, _)| text.as_ref() == needle) {
            Some(slot) => slot.1 = count,
            None => self.0.push((Box::from(needle), count)),
        }
    }
}

/// The committed epoch's memoized sampled `CONTAINS` estimates
/// (LABS-643): the executor's per-row start-selection estimate re-asks
/// one `(label, property, needle)` question for every row of a clause,
/// and the sample scan must not ride that loop. Needles nest per interned
/// `(label, key)` pair, not one flat `(u32, u32, Box<str>)` key, so the
/// hot lookup borrows the caller's needle text without allocating an
/// owned key per row.
#[derive(Default, Debug)]
pub(super) struct ContainsMemo {
    /// The `commit_ts` the entries sampled: a commit moves the epoch and
    /// the next reader resets the map, so no entry can outlive the
    /// committed data it sampled.
    ts: u64,
    /// `(label_id, key_id)` → the epoch's needle estimates.
    entries: HashMap<(LabelId, PropKeyId), NeedleEstimates>,
}

impl Graph {
    /// `CONTAINS` candidates for the pattern-stats ladder (ADR-0218):
    /// the exact count a TEXT index on `(label, property)` answers, and —
    /// LABS-643 — without that index the bounded sampled estimate
    /// carrying its whole-label scan rows, never `None`. The planner's
    /// CONTAINS level used to be measurable only through a TEXT index, so
    /// a RANGE-only store fell back to whole-label rows (GBL SF0.1 q19:
    /// Tag priced at its 16k label rows lost the seed to Place's 1.4k,
    /// and the walk rode 342k neighbor hops for a query whose needle
    /// selects ~35 tags). The sampled form's `scan` field is the one the
    /// compound start estimate (ADR-0474) floors the seed's walk with.
    pub fn pattern_contains_rows(
        &self,
        label: &str,
        property: &str,
        needle: &str,
    ) -> ContainsCount {
        // One epoch read threaded through both provenance paths (the TEXT
        // lookup and the sample): the two could observe different commits
        // if each took its own `commit_ts`.
        let ts = self.commit_ts();
        if let Some(ids) = self.lookup_text_contains(&[label.to_string()], property, needle, ts) {
            return ContainsCount::TextIndex(ids.len() as u64);
        }
        self.sampled_contains_rows(label, property, needle, ts)
    }

    /// The LABS-643 sampled estimate, memoized per committed epoch: the
    /// first caller of an epoch scans, every later one reads the memo —
    /// the executor's per-row start-selection estimate re-asks one
    /// `(label, property, needle)` question per row and must not rescan
    /// per row. `ts` is the epoch the caller's provenance paths already
    /// read ([`Self::pattern_contains_rows`]).
    fn sampled_contains_rows(
        &self,
        label: &str,
        property: &str,
        needle: &str,
        ts: u64,
    ) -> ContainsCount {
        let pair = match (
            self.interner.label_id(label),
            self.interner.key_id(property),
        ) {
            (Some(lid), Some(kid)) => (lid, kid),
            // A key the store never interned can match nothing, but the
            // label's bucket is still the scan a seed there would pay; a
            // label never interned has no bucket at all. Both stay
            // measurable zeros.
            (Some(lid), None) => {
                let scan = self
                    .indexes
                    .label_index
                    .get(&lid)
                    .map_or(0, |bucket| bucket.len() as u64);
                return ContainsCount::SampleScan { rows: 0, scan };
            }
            _ => return ContainsCount::SampleScan { rows: 0, scan: 0 },
        };
        if let Some(count) = self.contains_memo_hit(ts, pair, needle) {
            return count;
        }
        let count = self.scan_contains_sample(pair, needle, ts);
        self.contains_memo_store(ts, pair, needle, count);
        count
    }

    /// One bounded sample scan: the first `CONTAINS_SAMPLE_BOUND` ids of
    /// the label's index bucket, each probed for its live string at `ts`.
    /// The bucket's ids are copied under one short `label_index` guard
    /// that is dropped before the first `nodes` guard — the lock order of
    /// [`label_probe`](super::label_probe)'s copies, never reversing
    /// [`Graph::index_add`]'s `nodes` -> `label_index` order. A stale id
    /// (deleted since, bucketed until GC) counts as a scanned non-match,
    /// the same upper-bound stance [`Graph::label_count`] takes, so the
    /// extrapolation stays consistent with the label-row level above it.
    /// The bucket's whole row count rides along as the count's `scan`:
    /// the unseekable filter pays that scan before any match, the cost
    /// the compound start estimate (ADR-0474) floors the seed's walk
    /// with.
    fn scan_contains_sample(
        &self,
        pair: (LabelId, PropKeyId),
        needle: &str,
        ts: u64,
    ) -> ContainsCount {
        let (lid, kid) = pair;
        // (sample, bucket rows): the copy takes at most the bound, and the
        // bucket's whole size is the extrapolation's denominator base.
        let (sample, total): (Vec<NodeId>, u64) = match self.indexes.label_index.get(&lid) {
            Some(bucket) => (
                bucket.copy_capped(CONTAINS_SAMPLE_BOUND).0,
                bucket.len() as u64,
            ),
            None => return ContainsCount::SampleScan { rows: 0, scan: 0 },
        };
        let scanned = sample.len() as u64;
        if scanned == 0 {
            return ContainsCount::SampleScan {
                rows: 0,
                scan: total,
            };
        }
        let matches = sample
            .iter()
            .filter(|id| {
                // The raw version's one-slot `PropsView::get`, not
                // `node_at`: the sample must not materialize a property
                // map per node (the profile-hot `to_map` path, ADR-0033),
                // and the visible version's probe stays inside the one
                // `nodes` guard it borrows.
                self.nodes.get(id).is_some_and(|vers| {
                    visible_version(&vers, ts).is_some_and(|ver| {
                        ver.live.props.view().get(kid).is_some_and(
                            |value| matches!(value, ValueRef::Str(s) if s.contains(needle)),
                        )
                    })
                })
            })
            .count() as u64;
        // The count: exact when the whole bucket was scanned (`scanned ==
        // total` collapses the formula to `matches`), extrapolated beyond
        // it. The u128 product keeps a full-bucket match count from
        // overflowing before the divide. The floor keeps the unseekable
        // filter from pricing itself below an index-served seed
        // (`CONTAINS_SAMPLE_FLOOR_DIVISOR` owns the one rationale).
        let counted = ((u128::from(matches) * u128::from(total)) / u128::from(scanned))
            .min(u64::MAX as u128) as u64;
        ContainsCount::SampleScan {
            rows: counted.max(total / CONTAINS_SAMPLE_FLOOR_DIVISOR),
            scan: total,
        }
    }

    /// The memo read of the current epoch: `None` on a miss or when the
    /// epoch moved (the caller rescans and stores under the new epoch).
    fn contains_memo_hit(
        &self,
        ts: u64,
        pair: (LabelId, PropKeyId),
        needle: &str,
    ) -> Option<ContainsCount> {
        let memo = self
            .contains_memo
            .lock()
            .expect("contains memo lock poisoned");
        if memo.ts != ts {
            return None;
        }
        memo.entries.get(&pair)?.get(needle)
    }

    /// The memo write: a moved epoch resets first, and a map at the cap
    /// clears instead of growing (the query-controlled-map bound, see
    /// [`ContainsMemo`](struct@ContainsMemo)). Concurrent samplers of one
    /// needle update the slot in place rather than stacking duplicates.
    fn contains_memo_store(
        &self,
        ts: u64,
        pair: (LabelId, PropKeyId),
        needle: &str,
        count: ContainsCount,
    ) {
        let mut memo = self
            .contains_memo
            .lock()
            .expect("contains memo lock poisoned");
        if memo.ts != ts
            || memo
                .entries
                .values()
                .map(NeedleEstimates::len)
                .sum::<usize>()
                >= CONTAINS_MEMO_CAP
        {
            memo.ts = ts;
            memo.entries.clear();
        }
        memo.entries.entry(pair).or_default().insert(needle, count);
    }
}
