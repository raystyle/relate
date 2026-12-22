//! The joint serve of a complete composite key over declared pairs
//! (ADR-0942): the smallest sought key's posting streamed under its own
//! guard, every other key's posting a membership test, the survivors fed
//! straight to the re-check walk. A second family beside the single-key
//! seeks in [`super::seek`], sharing none of their drain-scan-intersect
//! driver.

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use dashmap::try_result::TryResult;

use relate_core::{NodeId, Value};
use relate_names::{LabelId, PropKeyId};

use super::order;
use crate::graph::index_reads::CountedIndex;
use crate::graph::recheck::RecheckSpec;
use crate::graph::*;

/// One sought key's smallest declared bucket: its posting length and the
/// `(label, key)` pair that holds it.
struct Bucket<'v> {
    count: usize,
    lid: LabelId,
    kid: PropKeyId,
    value: &'v Value,
}

impl Graph {
    /// The declared equality seek over every sought key: the matches of
    /// `labels` and `props` among the postings of the shortest-posting
    /// `(label, property)` pair, the other keys' postings a membership
    /// test each, stopping at `cap + 1` matches when `cap` is given
    /// (`None`: the full answer). No id set is built — the smallest
    /// posting is streamed straight into the re-check walk, so peak
    /// memory follows the answer, never a bucket — and no posting is read
    /// past the stop; each posting read is one node read, counted as
    /// examined. Every candidate is checked against the snapshot at `ts`
    /// with [`Graph::node_matches`], the predicate the unbounded seek's
    /// re-check applies. `None` when a pair vanished (a concurrent
    /// `DROP INDEX`): the caller scans instead.
    pub(in crate::graph) fn range_equality_upto(
        &self,
        labels: &[String],
        props: &BTreeMap<String, Value>,
        ts: u64,
        cap: Option<usize>,
    ) -> Option<Vec<NodeId>> {
        let mut buckets: Vec<Bucket<'_>> = Vec::with_capacity(props.len());
        for (key, value) in props {
            if GroupKey::for_property_index(value).is_none() {
                return Some(Vec::new());
            }
            let Some(kid) = self.interner.key_id(key) else {
                return Some(Vec::new());
            };
            // The `Declared` route guarantees a declared pair per sought
            // key; none left means the pair vanished: the caller scans.
            buckets.push(self.least_declared_bucket(labels, kid, value)?);
        }
        let lead_at = buckets
            .iter()
            .enumerate()
            .min_by_key(|(_, bucket)| bucket.count)
            .map(|(at, _)| at)?;
        let lead = buckets.swap_remove(lead_at);
        let mut walk = RecheckSpec {
            labels,
            props,
            ts,
            cap,
        }
        .walk(self);
        self.stream_joint_matches(&lead, &buckets, |id| walk.visit(id))?;
        Some(walk.finish())
    }

    /// Key `kid`'s smallest declared bucket for `value` across the pattern
    /// labels, its pair drained current. `None` when no label declares the
    /// pair (or it vanished under a concurrent `DROP INDEX`).
    fn least_declared_bucket<'v>(
        &self,
        labels: &[String],
        kid: PropKeyId,
        value: &'v Value,
    ) -> Option<Bucket<'v>> {
        let mut least: Option<Bucket<'v>> = None;
        for label in labels {
            let Some(lid) = self.interner.label_id(label) else {
                continue;
            };
            if !self.drain_pair(&self.indexes.range_pairs, lid, kid) {
                continue;
            }
            let st = self.indexes.range_pairs.get(&(lid, kid))?;
            let count = order::equality_count(&st, value);
            if least.as_ref().is_none_or(|l| count < l.count) {
                least = Some(Bucket {
                    count,
                    lid,
                    kid,
                    value,
                });
            }
        }
        least
    }

    /// Stream `lead`'s posting and hand `visit` each id every sibling
    /// bucket also posts, until `visit` breaks — the lead pair under its
    /// own guard (the lock order the capped serve has always used), taken
    /// first and blocking; each sibling's guard afterwards without
    /// blocking (`try_get`), so no guard is ever waited on while another
    /// is held. A sibling a writer holds is left out of the intersection
    /// (the answer widens to a superset the re-check narrows); a sibling
    /// bucket that posts nothing answers empty. `None` when a pair
    /// vanished: the caller scans.
    fn stream_joint_matches(
        &self,
        lead: &Bucket<'_>,
        siblings: &[Bucket<'_>],
        mut visit: impl FnMut(NodeId) -> ControlFlow<()>,
    ) -> Option<()> {
        let lead_guard = self.indexes.range_pairs.get(&(lead.lid, lead.kid))?;
        let mut guards = Vec::with_capacity(siblings.len());
        for sibling in siblings {
            match self
                .indexes
                .range_pairs
                .try_get(&(sibling.lid, sibling.kid))
            {
                TryResult::Present(guard) => guards.push((guard, sibling.value)),
                TryResult::Locked => {}
                TryResult::Absent => return None,
            }
        }
        // One joint seek reads every index it intersected (ADR-0957), counted
        // once the guards resolved and not when a pair vanished.
        lead_guard.record_read();
        for (guard, _) in &guards {
            guard.record_read();
        }
        let mut members = Vec::with_capacity(guards.len());
        for (guard, value) in &guards {
            match order::equality_postings(guard, value) {
                Some(postings) => members.push(postings),
                None => return Some(()),
            }
        }
        order::equality_each(&lead_guard, lead.value, |id| {
            if members.iter().all(|postings| postings.contains(id)) {
                visit(id)
            } else {
                ControlFlow::Continue(())
            }
        });
        Some(())
    }
}
