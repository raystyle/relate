//! The reads behind the index-backed aggregates: a range index's first or
//! last live key (min/max), and the live values an existing posting set
//! still holds (grouped counts). Postings are a superset of the truth (every
//! version of every candidate, deleted ids included), so each id is checked
//! against the statement's snapshot before it counts. Neither read builds
//! a pair; a missing or unsuitable one answers `None` and the caller scans.
//!
//! One guard and one memory policy for every read here: a pair's guard is
//! held for one bucket only, never across a node read, and what is copied
//! under it is that bucket's ids plus the key list the walk steps — so
//! transient memory is one key list (O(distinct keys)) and one bucket,
//! never the postings (ADR-0555).

use relate_core::{NodeId, Result, Value};

use super::order::{order_key, Extremum, OrderKey};
use super::ordered_walk::{OrderedWalkStart, WalkOutcome};
use crate::graph::*;

/// Result of inspecting one bucket's live ids for an extremum read.
enum BucketAnswer {
    /// First live value in the bucket matched the index's key variant.
    Value(Value),
    /// A live value under this key did not match the index's key variant
    /// (e.g. a Float under an Int key): decline to the scan.
    Disqualifies,
}

impl Graph {
    /// The smallest or largest value of `(label, key)` at `ts`, read from
    /// the range index's end keys: a key whose every posted id is dead,
    /// unlabeled or overwritten at `ts` steps to its neighbor. `Some(Null)`
    /// when no live id holds a value; `None` when the store has no such
    /// index, it cannot answer (see `RangeIndex::answers_extremum`) or the
    /// live value at the end does not match its key's variant.
    pub(crate) fn range_extremum_at(
        &self,
        label: &str,
        key: &str,
        extremum: Extremum,
        ts: u64,
    ) -> Option<Value> {
        self.range_extremum_in_window_at(
            label,
            key,
            extremum,
            &OrderedWalkStart::Open,
            &OrderedWalkStart::Open,
            ts,
        )
    }

    /// Bounded twin of [`Self::range_extremum_at`] (REL8-3766 / GitHub #2109):
    /// reads the first live key from the `lower` (`Extremum::Min`) or `upper`
    /// (`Extremum::Max`) end of `[lower, upper]` in O(log N + stale), stopping
    /// with `Some(Value::Null)` as soon as stepping crosses the opposite bound.
    /// Declines (`None`) when either bound's value family does not match the
    /// index's single-variant key family (`Int` or `String`).
    pub(crate) fn range_extremum_in_window_at(
        &self,
        label: &str,
        key: &str,
        extremum: Extremum,
        lower: &OrderedWalkStart,
        upper: &OrderedWalkStart,
        ts: u64,
    ) -> Option<Value> {
        let mut walk =
            self.ordered_posted_walk_in_window(label, key, extremum, ts, lower, upper)?;
        let pair = walk.pair();
        match self.advance_ordered_walk(&mut walk, |k, ids| {
            ids.iter().find_map(|&id| {
                let v = self.labeled_prop_at(id, pair, ts, |v| order_key(v).as_ref() == Some(k))?;
                // The index ends in one Int or one String key variant
                // (`answers_extremum`), so the key's variant decides which
                // value types answer: a Float under an Int key is the scan's
                // to give.
                Some(match (k, &v) {
                    (OrderKey::Int(_), Value::Int(_)) | (OrderKey::String(_), Value::String(_)) => {
                        BucketAnswer::Value(v)
                    }
                    _ => BucketAnswer::Disqualifies,
                })
            })
        }) {
            WalkOutcome::Found(BucketAnswer::Value(value)) => Some(value),
            WalkOutcome::Found(BucketAnswer::Disqualifies) | WalkOutcome::Gone => None,
            WalkOutcome::Exhausted => Some(Value::Null),
        }
    }

    /// The one per-id step [`for_each_posted_value_at`]'s two arms share:
    /// the ids of one bucket, each handed `f` when it is live at `ts`,
    /// carries the label and still posts under the bucket's key. `Err(e)`
    /// is the walk's only stop — `f` stopping the walk is an error.
    fn step_posted_ids(
        &self,
        ids: &[NodeId],
        pair: (relate_names::LabelId, relate_names::PropKeyId),
        ts: u64,
        still_keyed: impl Fn(&Value) -> bool,
        f: &mut impl FnMut(&Value) -> Result<()>,
    ) -> Result<()> {
        for id in ids {
            if let Some(v) = self.labeled_prop_at(*id, pair, ts, &still_keyed) {
                f(&v)?;
            }
        }
        Ok(())
    }

    /// Calls `f` once per node that is live at `ts`, carries `label` and
    /// holds a posted value of `key` — its current value, from the
    /// declared range index's postings or, failing that, an equality pair
    /// an earlier seek already built. The visit order is a contract, not
    /// an artifact: buckets in ascending key order, ids within a bucket in
    /// ascending id order — the scan's grouping order, which the grouped
    /// answer's first-seen rows keep. One bucket is held under the pair's
    /// guard at a time and its ids copied out; the node reads run outside
    /// the guard, and transient memory is one bucket, never the index.
    /// `f` short-circuits: an `Err(e)` stops the walk and comes back as
    /// `Err(e)`. `Ok(None)` when neither pair exists (or the range index
    /// also posts values off its order, or the equality pair holds values
    /// it cannot post, so it undercounts): the caller scans. Never builds
    /// a pair.
    pub(crate) fn for_each_posted_value_at(
        &self,
        label: &str,
        key: &str,
        ts: u64,
        mut f: impl FnMut(&Value) -> Result<()>,
    ) -> Result<Option<()>> {
        let Some(pair) = self.string_pair_id(label, key) else {
            return Ok(None);
        };
        if self.drain_range_pair(pair.0, pair.1) {
            let pairs = &self.indexes.range_pairs;
            let keys: Vec<OrderKey> = {
                let Some(st) = pairs.get(&pair) else {
                    return Ok(None);
                };
                if !st.order_is_complete() {
                    return Ok(None);
                }
                st.order.keys().cloned().collect()
            };
            for k in keys {
                // One bucket per guard acquisition (the extremum step's
                // own shape): the copy under the guard is this bucket's
                // ids, never the index.
                let ids: Vec<NodeId> = {
                    let Some(st) = pairs.get(&pair) else {
                        return Ok(None);
                    };
                    let Some(postings) = st.order.get(&k) else {
                        return Ok(None);
                    };
                    postings.copy_ids()
                };
                self.step_posted_ids(
                    &ids,
                    pair,
                    ts,
                    |v| order_key(v).as_ref() == Some(&k),
                    &mut f,
                )?;
            }
            // Counted once the fold was served, never when it declined.
            self.record_range_read(pair.0, pair.1);
        } else {
            if !self.prop_pair_built(pair) {
                return Ok(None);
            }
            // The keys alone are snapshotted (O(distinct values), sorted by
            // the typed key order); each bucket's ids are then copied one
            // guard acquisition at a time, so transient memory is a bucket.
            let Some(keys): Option<Vec<crate::group_key::GroupKey>> =
                self.with_prop_pair(pair.0, pair.1, |st| {
                    if !st.unposted.is_empty() {
                        return None;
                    }
                    Some(st.postings.keys_sorted())
                })
            else {
                return Ok(None);
            };
            for gk in keys {
                // The bucket was snapshotted under the same guard, so a
                // missing key is a torn window — decline to the scan, the
                // range arm's own policy, never a fabricated empty bucket.
                let ids: Option<Vec<NodeId>> = self.with_prop_pair(pair.0, pair.1, |st| {
                    st.postings.bucket(&gk).map(<[NodeId]>::to_vec)
                });
                let Some(ids) = ids else {
                    return Ok(None);
                };
                self.step_posted_ids(
                    &ids,
                    pair,
                    ts,
                    |v| crate::group_key::GroupKey::for_property_index(v).as_ref() == Some(&gk),
                    &mut f,
                )?;
            }
        }
        Ok(Some(()))
    }
}
