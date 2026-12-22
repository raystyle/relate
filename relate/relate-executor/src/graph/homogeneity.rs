//! Endpoint-label homogeneity and clean-adjacency proof helpers over
//! `Graph::count_stats` (ADR-0739).

use std::collections::HashMap;

use relate_ir::{Direction, LabelScanShape, NodePattern};

use super::count_state::{CountDelta, RelCounts};
use super::Graph;

/// Proof from a consistency-windowed `CountStats` read that `O(1)` typed
/// adjacency lengths are exact and endpoint-label homogeneous for a directed
/// hop (ADR-0739).
#[derive(Clone, Copy, Debug)]
pub(crate) struct HomogeneityProof {
    /// Whether any type in the hop has at least one live self-loop.
    pub(crate) has_self_loops: bool,
    /// Monotonic `Graph::write_epoch` captured inside the consistency window;
    /// callers re-verify this after the `O(V)` degree loop so any concurrent
    /// write, commit, or abort causes a clean decline to the MVCC-versioned
    /// pipeline without ABA races.
    pub(crate) write_epoch: u64,
}

/// Resolved static label filter for a pattern node endpoint, used to prove
/// pairwise endpoint-label disjointness against `CountStats::label_set_counts`.
#[derive(Clone, Debug)]
pub(crate) enum EndpointLabelFilter {
    /// Unsatisfiable on the committed graph (e.g. requires an uninterned label
    /// or a disjunction with zero interned arms). Matches `∅`.
    Empty,
    /// Requires every label in `req` and, when `any_of` is `Some(disjuncts)`,
    /// at least one label in `disjuncts`. Empty `req` + `None` matches every
    /// live node.
    Match {
        req: Vec<relate_names::LabelId>,
        any_of: Option<Vec<relate_names::LabelId>>,
    },
}

impl EndpointLabelFilter {
    /// Unconstrained filter matching every live node (sound over-approximation
    /// for complex `LabelScanShape::All` expressions).
    #[inline]
    pub(crate) fn unconstrained() -> Self {
        Self::Match {
            req: Vec::new(),
            any_of: None,
        }
    }

    /// Every `Some(id)` sorted and deduplicated, `None` when any entry
    /// is uninterned — and an uninterned required label means the
    /// committed graph answers no node: the proven-empty set the
    /// caller returns as `Self::Empty`, never a decline.
    fn sorted_ids(
        ids: impl IntoIterator<Item = Option<relate_names::LabelId>>,
    ) -> Option<Vec<relate_names::LabelId>> {
        Some(Self::sorted(ids.into_iter().collect::<Option<_>>()?))
    }

    /// The `Some(id)` entries sorted and deduplicated, the uninterned ones
    /// dropped — the disjunct list's policy. An empty answer is the
    /// proven-empty set: the caller returns it as `Self::Empty`, never a
    /// decline (no interned disjunct, no node matches).
    fn sorted_filtered(
        ids: impl IntoIterator<Item = Option<relate_names::LabelId>>,
    ) -> Vec<relate_names::LabelId> {
        Self::sorted(ids.into_iter().flatten().collect())
    }

    /// The one "sorted, deduplicated label ids" spelling both collect
    /// policies above funnel through.
    fn sorted(mut ids: Vec<relate_names::LabelId>) -> Vec<relate_names::LabelId> {
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Resolve a pattern node's static label requirement against `graph`'s
    /// committed interner.
    ///
    /// Returns:
    /// - `None` when `pattern.label_scan()` is `LabelScanShape::All`, or a
    ///   mixed base's `Superset` (the retained list is a base the exact
    ///   requirement's residual narrows — a requirement this filter cannot
    ///   express without over-matching),
    /// - `Some(Self::Empty)` when a required label is uninterned or every
    ///   disjunction arm is uninterned (matches `∅` on the committed graph),
    /// - `Some(Self::Match { req, any_of })` with sorted, deduplicated label ids.
    pub(crate) fn resolve(graph: &Graph, pattern: &NodePattern) -> Option<Self> {
        let intern =
            |label: &relate_names::SmallName| label.with_str(|text| graph.interned_label_id(text));
        match pattern.label_scan() {
            LabelScanShape::Exact => {
                // `LabelScanShape::Exact` guarantees `labels_serve_by_name()`:
                // `pattern.labels` already holds the complete static conjunction.
                debug_assert!(pattern.labels_serve_by_name());
                // An uninterned required label is the proven-empty set,
                // not a decline — the committed graph matches nothing
                // (the documented `Self::Empty` contract).
                let Some(req) = Self::sorted_ids(
                    pattern
                        .labels
                        .iter()
                        .map(|(label, token)| token.id_or_else(|| intern(label))),
                ) else {
                    return Some(Self::Empty);
                };
                Some(Self::Match { req, any_of: None })
            }
            // A mixed base's retained list keys a superset the exact
            // requirement narrows per candidate — expressing it here would
            // over-match, so the filter declines and the caller falls back
            // to its unproven path.
            LabelScanShape::Superset => None,
            LabelScanShape::Disjunction(arms) => {
                // An uninterned base label is the proven-empty set,
                // exactly the required-set arm's contract.
                let Some(req) = Self::sorted_ids(arms.base().iter().map(|label| intern(label)))
                else {
                    return Some(Self::Empty);
                };
                let any_of =
                    Self::sorted_filtered(arms.disjuncts().iter().map(|label| intern(label)));
                if any_of.is_empty() {
                    return Some(Self::Empty);
                }
                Some(Self::Match {
                    req,
                    any_of: Some(any_of),
                })
            }
            LabelScanShape::All => None,
        }
    }

    #[inline]
    fn matches(&self, live_labels: &[relate_names::LabelId]) -> bool {
        match self {
            Self::Empty => false,
            Self::Match { req, any_of } => {
                req.iter().all(|id| live_labels.contains(id))
                    && any_of
                        .as_ref()
                        .is_none_or(|disjuncts| disjuncts.iter().any(|id| live_labels.contains(id)))
            }
        }
    }
}

impl Graph {
    /// Record that `type_id`'s adjacency chunks may contain uncompacted
    /// tombstones or repositioned/reused hops until the next wholesale rebuild
    /// (ADR-0739).
    pub(super) fn mark_adj_type_dirty(&self, type_id: relate_names::RelTypeId) {
        self.count_stats
            .lock()
            .unwrap()
            .rel
            .dirty_adj_types
            .insert(type_id);
    }

    /// Update one endpoint-side label count map for an incident relationship
    /// during a node label mutation (ADR-0739).
    pub(super) fn bump_side_label_counts(
        counts: &mut RelCounts,
        type_id: relate_names::RelTypeId,
        is_out: bool,
        labels: &[relate_names::LabelId],
        delta: CountDelta,
    ) {
        let side = if is_out {
            &mut counts.start_label_counts
        } else {
            &mut counts.end_label_counts
        };
        for &label in labels {
            let _ = Self::count_entry(side, &(type_id, label), delta, 0);
        }
    }

    /// Consistency-windowed check proving that `typed_adj_len` is exact and
    /// every reached endpoint of `type_ids` in `dir` carries all `req_labels`
    /// and (when `any_of_labels` is `Some`) at least one label in
    /// `any_of_labels` (ADR-0739). Returns `None` if `exact()` fails, any type
    /// has dirty adjacency, `dir` is `Both` with any live self-loop, or any
    /// type is non-homogeneous for the endpoint label requirement.
    pub(crate) fn windowed_homogeneity_proof(
        &self,
        exact: impl FnOnce() -> bool,
        dir: Direction,
        type_ids: &[relate_names::RelTypeId],
        req_labels: &[relate_names::LabelId],
        any_of_labels: Option<&[relate_names::LabelId]>,
    ) -> Option<HomogeneityProof> {
        self.windowed_read(exact, |stats| {
            let mut has_self_loops = false;
            for &tid in type_ids {
                if stats.rel.dirty_adj_types.contains(&tid) {
                    return None;
                }
                if stats.rel.self_loop_counts.get(&tid).copied().unwrap_or(0) > 0 {
                    if matches!(dir, Direction::Both) {
                        // `typed_adj_len_ids(..., Both, ...)` sums `out + in`,
                        // double-counting self-loops compared to openCypher's
                        // single undirected traversal of a self-loop.
                        return None;
                    }
                    has_self_loops = true;
                }
                let total = stats.rel.rel_type_counts.get(&tid).copied().unwrap_or(0);
                if total > 0 && (!req_labels.is_empty() || any_of_labels.is_some()) {
                    let side_ok = |counts: &HashMap<
                        (relate_names::RelTypeId, relate_names::LabelId),
                        u64,
                    >,
                                   lid: relate_names::LabelId| {
                        counts.get(&(tid, lid)).copied().unwrap_or(0) == total
                    };
                    let side_satisfies = |counts: &HashMap<
                        (relate_names::RelTypeId, relate_names::LabelId),
                        u64,
                    >| {
                        req_labels.iter().all(|&lid| side_ok(counts, lid))
                            && any_of_labels.is_none_or(|disjuncts| {
                                disjuncts.iter().any(|&lid| side_ok(counts, lid))
                            })
                    };
                    let ok = match dir {
                        Direction::Outgoing => side_satisfies(&stats.rel.end_label_counts),
                        Direction::Incoming => side_satisfies(&stats.rel.start_label_counts),
                        Direction::Both => {
                            side_satisfies(&stats.rel.end_label_counts)
                                && side_satisfies(&stats.rel.start_label_counts)
                        }
                    };
                    if !ok {
                        return None;
                    }
                }
            }
            Some(HomogeneityProof {
                has_self_loops,
                write_epoch: self.write_epoch_snapshot(),
            })
        })
    }

    /// Maximum distinct label sets scanned under the `count_stats` lock when
    /// proving endpoint-label disjointness, matching `CountStats`'s
    /// `LABEL_SET_FLOOR` so high-cardinality label combinations decline cleanly
    /// in `O(1)`.
    const ENDPOINT_DISJOINT_MAX_SETS: usize = 4096;

    /// Consistency-windowed proof that every `(src_i, dst_i, src_j, dst_j)`
    /// orientation pair in `required_disjoint_pairs` (indexing into `filters`)
    /// has disjoint source or disjoint target node populations on the live
    /// committed graph.
    ///
    /// Inspects every live distinct label set in `stats.label_set_counts`
    /// (including multi-label sets), so even a single live node carrying both
    /// endpoint label requirements causes the intersection check to fail
    /// soundly. Returns `None` if `exact()` fails (e.g. uncommitted scratch
    /// overlay, in-flight base write window, or older pinned snapshot) or if
    /// the distinct label-set count exceeds [`Self::ENDPOINT_DISJOINT_MAX_SETS`].
    pub(crate) fn windowed_endpoint_pairs_disjoint(
        &self,
        exact: impl FnOnce() -> bool,
        filters: &[EndpointLabelFilter],
        required_disjoint_pairs: &[(usize, usize, usize, usize)],
    ) -> Option<bool> {
        self.windowed_read(exact, |stats| {
            if stats.label_set_counts.len() > Self::ENDPOINT_DISJOINT_MAX_SETS {
                return None;
            }
            let disjoint = |a: &EndpointLabelFilter, b: &EndpointLabelFilter| -> bool {
                if matches!(a, EndpointLabelFilter::Empty)
                    || matches!(b, EndpointLabelFilter::Empty)
                {
                    return true;
                }
                !stats
                    .label_set_counts
                    .iter()
                    .any(|(set, &count)| count > 0 && a.matches(set) && b.matches(set))
            };
            let all_disjoint = required_disjoint_pairs.iter().all(|&(si, di, sj, dj)| {
                disjoint(&filters[si], &filters[sj]) || disjoint(&filters[di], &filters[dj])
            });
            Some(all_disjoint)
        })
    }
}

#[cfg(test)]
mod tests {
    use relate_ir::{LabelExpr, NodePattern};
    use relate_names::SmallName;
    use relate_test_support::fold_shapes::{and_beside, or_expr};

    use super::EndpointLabelFilter;
    use crate::graph::test_support::labelled_node;
    use crate::graph::Graph;

    /// A store that interns `Person` and `Post` (and nothing else).
    fn store() -> Graph {
        let g = Graph::default();
        g.begin_write().unwrap();
        labelled_node(&g, &["Person"]);
        labelled_node(&g, &["Post"]);
        g.commit_write();
        g
    }

    /// A node whose retained list is `base` and whose expression is `expr`.
    fn node(base: &[&str], expr: Option<LabelExpr>) -> NodePattern {
        NodePattern {
            variable: Some(SmallName::from_name("n")),
            labels: base
                .iter()
                .map(|l| relate_names::unresolved(SmallName::from_name(l)))
                .collect(),
            label_expr: expr,
            ..NodePattern::anonymous()
        }
    }

    fn id(g: &Graph, label: &str) -> relate_names::LabelId {
        g.interned_label_id(label)
            .expect("the store interns the label")
    }

    /// The documented contract: an uninterned *required* label proves the
    /// endpoint empty on the committed graph (`Some(Empty)`), never the
    /// unproven `None` decline — in both keyed arms, the exact conjunction
    /// and a disjunction fold's base. The interned shapes resolve to their
    /// sorted, deduplicated ids; a mixed base declines.
    #[test]
    fn an_uninterned_required_label_proves_the_endpoint_empty() {
        let g = store();

        // Exact: every label interned resolves to the sorted id set.
        let exact = EndpointLabelFilter::resolve(&g, &node(&["Post", "Person", "Post"], None));
        let mut want = vec![id(&g, "Person"), id(&g, "Post")];
        want.sort_unstable();
        assert!(
            matches!(&exact, Some(EndpointLabelFilter::Match { req, any_of: None }) if *req == want),
            "the interned conjunction resolves to its sorted, deduplicated ids: {exact:?}"
        );

        // Exact: one uninterned required label is the proven-empty set.
        let ghost = EndpointLabelFilter::resolve(&g, &node(&["Person", "Ghost"], None));
        assert!(
            matches!(ghost, Some(EndpointLabelFilter::Empty)),
            "an uninterned required label proves the endpoint empty: {ghost:?}"
        );

        // Disjunction: an uninterned base label is the proven-empty set too.
        let fold_ghost = EndpointLabelFilter::resolve(
            &g,
            &node(
                &["Ghost"],
                Some(and_beside(&["Ghost"], or_expr(&["Person", "Post"]))),
            ),
        );
        assert!(
            matches!(fold_ghost, Some(EndpointLabelFilter::Empty)),
            "an uninterned disjunction base proves the endpoint empty: {fold_ghost:?}"
        );

        // Disjunction: every disjunct uninterned is the proven-empty set.
        let no_arm = EndpointLabelFilter::resolve(
            &g,
            &node(
                &["Person"],
                Some(and_beside(&["Person"], or_expr(&["Ghost", "Wraith"]))),
            ),
        );
        assert!(
            matches!(no_arm, Some(EndpointLabelFilter::Empty)),
            "a disjunction with no interned arm proves the endpoint empty: {no_arm:?}"
        );

        // Mixed base (`Person&!Post`): a superset the filter cannot express
        // declines, unproven.
        let mixed = EndpointLabelFilter::resolve(
            &g,
            &node(
                &["Person"],
                Some(and_beside(
                    &["Person"],
                    LabelExpr::Not(Box::new(LabelExpr::Label("Post".into()))),
                )),
            ),
        );
        assert!(mixed.is_none(), "a mixed base declines: {mixed:?}");
    }
}
