//! Equality re-check walk across an examined candidate stream (ADR-0218, ADR-0063).
//!
//! Evaluates candidate nodes against the fixed predicate (labels and properties)
//! at a given snapshot timestamp, applying the read counter and optional cap.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::ControlFlow;

use relate_core::{NodeId, Value};
use relate_names::{LabelId, PropKeyId};

use super::{visible_version, Graph};

pub(in crate::graph) type PropRecheck<'a> = (PropKeyId, &'a Value);
type ResolvedTarget<'a> = (Cow<'a, [LabelId]>, Cow<'a, [PropRecheck<'a>]>);

/// The fixed half of an equality re-check walk — what every examined
/// candidate is re-verified against, and the cap contract — bundled so
/// caller-driven re-checks read one context per candidate before resolving
/// into interned slices for [`RecheckWalk`].
pub(in crate::graph) struct RecheckSpec<'a> {
    /// Every pattern label and property, interned into slices and re-verified
    /// per candidate by [`raw_node_matches_kvs`].
    pub(in crate::graph) labels: &'a [String],
    pub(in crate::graph) props: &'a BTreeMap<String, Value>,
    /// The snapshot the re-check verifies against.
    pub(in crate::graph) ts: u64,
    /// The capped contract's stop: `Break` at the first `cap + 1`
    /// matches ([`Graph::lookup_nodes_upto_at`]); `None` never breaks.
    pub(in crate::graph) cap: Option<usize>,
}

impl<'a> RecheckSpec<'a> {
    /// Build a [`RecheckWalk`] directly from this specification, resolving
    /// the pattern's labels and property keys against `graph`.
    pub(in crate::graph) fn walk<'g>(&self, graph: &'g Graph) -> RecheckWalk<'a, 'g> {
        let target = (|| {
            let lids = graph.intern_labels(self.labels)?;
            let kvs = self
                .props
                .iter()
                .map(|(k, v)| graph.interner.key_id(k).map(|kid| (kid, v)))
                .collect::<Option<Vec<_>>>()?;
            Some((Cow::Owned(lids), Cow::Owned(kvs)))
        })();
        RecheckWalk::new(graph, target, self.ts, self.cap)
    }
}

/// One equality re-check walk over an id stream: the hits and the
/// examined count, carrying the shared per-candidate body (count the
/// read, re-verify the snapshot with the canonical node predicate,
/// record the hit, stop at the cap) and the closing count-and-sort.
/// The caller supplies only the stream — a label bucket, a declared
/// posting walk, or a lazy posting bucket — visiting each id through
/// [`Self::visit`] and taking the answer from [`Self::finish`].
pub(in crate::graph) struct RecheckWalk<'a, 'g> {
    graph: &'g Graph,
    target: Option<ResolvedTarget<'a>>,
    ts: u64,
    cap: Option<usize>,
    matched: Vec<NodeId>,
    examined: u64,
}

impl<'a, 'g> RecheckWalk<'a, 'g> {
    fn new(
        graph: &'g Graph,
        target: Option<ResolvedTarget<'a>>,
        ts: u64,
        cap: Option<usize>,
    ) -> Self {
        Self {
            graph,
            target,
            ts,
            cap,
            matched: Vec::new(),
            examined: 0,
        }
    }

    /// Construct a walk borrowing pre-interned label and property slices
    /// directly from the caller's stack without allocating target vectors.
    pub(in crate::graph) fn borrowed(
        graph: &'g Graph,
        lids: &'a [LabelId],
        kvs: &'a [PropRecheck<'a>],
        ts: u64,
        cap: Option<usize>,
    ) -> Self {
        Self::new(
            graph,
            Some((Cow::Borrowed(lids), Cow::Borrowed(kvs))),
            ts,
            cap,
        )
    }

    /// One examined candidate — the shared body; `Break` at the cap.
    pub(in crate::graph) fn visit(&mut self, id: NodeId) -> ControlFlow<()> {
        self.examined += 1;
        let hit = self
            .target
            .as_ref()
            .is_some_and(|(lids, kvs)| raw_node_matches_kvs(self.graph, id, lids, kvs, self.ts));
        if hit {
            self.matched.push(id);
        }
        if self.cap.is_some_and(|cap| self.matched.len() > cap) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    /// The closing half: count the reads, sort the hits.
    pub(in crate::graph) fn finish(self) -> Vec<NodeId> {
        crate::ctx::count_node_reads(self.examined);
        let mut matched = self.matched;
        matched.sort_unstable();
        matched.dedup();
        matched
    }
}

/// Raw-version per-candidate re-check against multiple properties: true when
/// `id` has a visible version at `ts` carrying every label in `lids` and every
/// property in `kvs` passing `have.eq_non_null(v)`.
fn raw_node_matches_kvs(
    graph: &Graph,
    id: NodeId,
    lids: &[LabelId],
    kvs: &[(PropKeyId, &Value)],
    ts: u64,
) -> bool {
    graph.nodes.get(&id).is_some_and(|vers| {
        visible_version(&vers, ts).is_some_and(|ver| {
            ver.live.has_labels(&graph.interner, lids)
                && kvs.iter().all(|(kid, v)| {
                    ver.live
                        .props
                        .view()
                        .get(*kid)
                        .is_some_and(|have| have.eq_non_null(v))
                })
        })
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn recheck_walk_matches_node_matches_identically() {
        let g = Graph::default();
        g.begin_write().unwrap();
        // Matching node
        let n_match = g
            .create_node(
                vec!["A".into(), "B".into()],
                BTreeMap::from([
                    ("num".into(), Value::Int(1)),
                    ("name".into(), Value::String("alice".into())),
                    ("extra".into(), Value::Int(99)),
                ]),
            )
            .unwrap();
        // Matching node with float 1.0 (numeric equivalence: 1 == 1.0)
        let n_float = g
            .create_node(
                vec!["A".into(), "B".into()],
                BTreeMap::from([
                    ("num".into(), Value::Float(1.0)),
                    ("name".into(), Value::String("alice".into())),
                ]),
            )
            .unwrap();
        // Missing label ("B")
        let n_miss_label = g
            .create_node(
                vec!["A".into()],
                BTreeMap::from([
                    ("num".into(), Value::Int(1)),
                    ("name".into(), Value::String("alice".into())),
                ]),
            )
            .unwrap();
        // Missing property ("name")
        let n_miss_prop = g
            .create_node(
                vec!["A".into(), "B".into()],
                BTreeMap::from([("num".into(), Value::Int(1))]),
            )
            .unwrap();
        // Non-matching property value
        let n_wrong_val = g
            .create_node(
                vec!["A".into(), "B".into()],
                BTreeMap::from([
                    ("num".into(), Value::Int(2)),
                    ("name".into(), Value::String("alice".into())),
                ]),
            )
            .unwrap();
        // Deleted node
        let n_deleted = g
            .create_node(
                vec!["A".into(), "B".into()],
                BTreeMap::from([
                    ("num".into(), Value::Int(1)),
                    ("name".into(), Value::String("alice".into())),
                ]),
            )
            .unwrap();
        g.commit_write();

        g.begin_write().unwrap();
        g.delete_node(n_deleted, true).unwrap();
        g.commit_write();

        let ts = g.commit_ts();
        let all_candidates = vec![
            n_match,
            n_float,
            n_miss_label,
            n_miss_prop,
            n_wrong_val,
            n_deleted,
        ];

        let test_cases: Vec<(Vec<String>, BTreeMap<String, Value>)> = vec![
            (
                vec!["A".into(), "B".into()],
                BTreeMap::from([
                    ("num".into(), Value::Int(1)),
                    ("name".into(), Value::String("alice".into())),
                ]),
            ),
            // Pattern has label never interned in graph
            (
                vec!["UnknownLabel".into()],
                BTreeMap::from([("num".into(), Value::Int(1))]),
            ),
            // Pattern has property key never interned in graph
            (
                vec!["A".into()],
                BTreeMap::from([("unknown_key".into(), Value::Int(1))]),
            ),
            // Empty labels and empty properties (matches all live nodes)
            (vec![], BTreeMap::new()),
            // Only labels
            (vec!["A".into()], BTreeMap::new()),
            // Only properties
            (
                vec![],
                BTreeMap::from([("name".into(), Value::String("alice".into()))]),
            ),
            // Property with Null sought (should match nothing since null is never eq_non_null)
            (
                vec!["A".into()],
                BTreeMap::from([("num".into(), Value::Null)]),
            ),
        ];

        for (labels, props) in test_cases {
            let spec = RecheckSpec {
                labels: &labels,
                props: &props,
                ts,
                cap: None,
            };
            let mut walk = spec.walk(&g);
            for &id in &all_candidates {
                let _ = walk.visit(id);
            }
            let walk_hits = walk.finish();

            let mut eager_hits = Vec::new();
            for &id in &all_candidates {
                if let Some(n) = g.node_at(id, ts) {
                    if Graph::node_matches(&n, &labels, &props) {
                        eager_hits.push(id);
                    }
                }
            }
            eager_hits.sort_unstable();

            assert_eq!(
                walk_hits, eager_hits,
                "recheck_walk mismatch for labels={labels:?}, props={props:?}"
            );
        }
    }
}
