//! Single-property point seek at the executor's graph read boundary (REL8-3697).
//! Allocation-free indexed serve for 1-label 1-property equality probes.

use relate_core::{NodeId, Value};
use relate_names::{LabelId, PropKeyId};

use crate::group_key::GroupKey;

use super::index_postings::EqualityRoute;
use super::prop_store::StoreConsult;
use super::recheck::RecheckWalk;
use super::Graph;

impl Graph {
    /// Single-property index lookup at `ts`, ascending and deduplicated: fast
    /// path for a 1-label 1-property point seek that interns `(label, key)`
    /// once and avoids `BTreeMap`, `HashSet`, and `String` allocations when an
    /// index or property store covers the pair.
    pub(in crate::graph) fn lookup_single_prop_indexed_at(
        &self,
        label: &str,
        key: &str,
        value: &Value,
        ts: u64,
        cap: Option<usize>,
        consult: StoreConsult,
    ) -> Option<Vec<NodeId>> {
        let Some(gk) = GroupKey::for_equality_probe(value) else {
            return Some(Vec::new());
        };

        let (Some(lid), Some(kid)) = (self.interner.label_id(label), self.interner.key_id(key))
        else {
            return Some(Vec::new());
        };

        match EqualityRoute::choose(
            self.range_serves_pair(lid, kid),
            Self::values_postings_serve(std::slice::from_ref(value)),
        ) {
            EqualityRoute::Declared => self.recheck_pair(lid, kid, value, ts, cap, |walk| {
                self.range_equality_each(lid, kid, value, |id| walk.visit(id))
            }),
            EqualityRoute::Postings => self
                .consult_single_prop_store(
                    self.store_preempts_cold_pair(consult, (lid, kid), ts),
                    label,
                    key,
                    value,
                    ts,
                    cap,
                )
                .or_else(|| {
                    self.recheck_pair(lid, kid, value, ts, cap, |walk| {
                        self.postings_equality_each(lid, kid, &gk, |id| walk.visit(id));
                        Some(())
                    })
                }),
            EqualityRoute::Scan => self.consult_single_prop_store(
                consult == StoreConsult::Consult,
                label,
                key,
                value,
                ts,
                cap,
            ),
        }
    }

    fn consult_single_prop_store(
        &self,
        allow: bool,
        label: &str,
        key: &str,
        value: &Value,
        ts: u64,
        cap: Option<usize>,
    ) -> Option<Vec<NodeId>> {
        if allow {
            self.prop_store_equality(&[label], key, std::slice::from_ref(value), ts, cap)
        } else {
            None
        }
    }

    /// Drive a stack-borrowed [`RecheckWalk`] over a single `(lid, kid) = value`
    /// candidate stream, returning `None` if the stream declines to serve.
    fn recheck_pair(
        &self,
        lid: LabelId,
        kid: PropKeyId,
        value: &Value,
        ts: u64,
        cap: Option<usize>,
        drive: impl FnOnce(&mut RecheckWalk<'_, '_>) -> Option<()>,
    ) -> Option<Vec<NodeId>> {
        let lids = [lid];
        let kvs = [(kid, value)];
        let mut walk = RecheckWalk::borrowed(self, &lids, &kvs, ts, cap);
        drive(&mut walk)?;
        Some(walk.finish())
    }

    /// The single-property equality serve shared by capped and uncapped seeks
    /// ([`Self::lookup_equality_seek`], [`Self::lookup_equality_upto`],
    /// [`Self::lookup_single_prop_upto_at`]).
    pub(in crate::graph) fn serve_single_prop_equality(
        &self,
        label: &str,
        key: &str,
        value: &Value,
        ts: u64,
        cap: Option<usize>,
    ) -> Option<Vec<NodeId>> {
        self.lookup_single_prop_indexed_at(label, key, value, ts, cap, StoreConsult::Consult)
    }
}
