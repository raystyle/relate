//! Far-node index prefilters. Built only when the candidate set is no larger
//! than the relationship frontier already walked.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use relate_core::{NodeId, Result, Value};
use relate_ir::{NodePattern, PathPattern};
use relate_names::SmallName;

use crate::overlay::{intersect_ids, ExecGraph};
use crate::pattern_walk::PatternMapRole;
use crate::row::Row;

use super::pushdown::Residual;
use super::semi_mask::SemiMask;
use super::statement_errors::ends_the_statement;
use crate::pattern_walk::{leaf_seek, pattern_props, Seek, ServedIds};

/// One far node's probe, from the cardinality decision through the built set.
enum Probe {
    /// An index-served seek matched nothing. The path cannot match.
    Empty,
    /// A text or spatial seek, or a dirty write overlay. Build on first use.
    Unpriced,
    /// Counted cost. `seen` is neighbors reached before the set exists.
    Pending { cost: usize, seen: usize },
    /// `None` means the seeks were considered and none is index-served.
    /// `Some` holds the served intersection, ascending and deduplicated
    /// (every serve's contract, kept by the LABS-803 sorted-slice fold)
    /// — the reject probe binary-searches it.
    Ready(Option<Vec<NodeId>>),
}

struct FarNodeSeeks {
    labels: Vec<String>,
    seeks: Vec<Seek>,
    state: RefCell<Probe>,
}

/// Far-node index prefilters, built only when they are no larger than the
/// relationship frontier about to be walked.
pub(crate) struct FarProbe {
    nodes: HashMap<String, FarNodeSeeks>,
    /// A prefilter set exists. Neighbor rejection stays off the probe state
    /// until then: borrowing it on every neighbor regressed Q22 by about 18%
    /// when no set was installed. Written only from [`Self::materialize`].
    filtering: Cell<bool>,
    /// Optional SemiMask SIP prefilter on a shared join variable.
    semi_mask: Option<(SmallName, Rc<SemiMask>)>,
}

#[cfg(test)]
thread_local! {
    static FAR_RANGE_MATERIALIZATIONS: Cell<u64> = const { Cell::new(0) };
    /// Equality (`=` / `IN`) seeks the probe built a served set for.
    static FAR_EQUALITY_MATERIALIZATIONS: Cell<u64> = const { Cell::new(0) };
    /// The far-node index's rejections: one per candidate the prefilter
    /// refused, bumped by the admission path ([`super::expand`]).
    static FAR_NODE_INDEX_REJECTS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn count_far_node_reject() {
    FAR_NODE_INDEX_REJECTS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
pub(super) fn take_far_range_materializations() -> u64 {
    FAR_RANGE_MATERIALIZATIONS.with(|count| count.replace(0))
}

#[cfg(test)]
pub(super) fn take_far_equality_materializations() -> u64 {
    FAR_EQUALITY_MATERIALIZATIONS.with(|count| count.replace(0))
}

#[cfg(test)]
pub(super) fn take_far_node_index_rejects() -> u64 {
    FAR_NODE_INDEX_REJECTS.with(|count| count.replace(0))
}

impl FarProbe {
    pub(crate) fn prepare(
        graph: &ExecGraph<'_>,
        path: &PathPattern,
        row: &Row,
        params: &BTreeMap<String, Value>,
        residual: &Residual<'_>,
    ) -> Result<Self> {
        let mut nodes = HashMap::new();
        let overlay_dirty = graph.overlay_changes_node_membership();
        for node in path.nodes.iter().skip(1) {
            let Some(var) = node.variable.as_ref() else {
                continue;
            };
            if var.with_str(|text| row.contains_key(text)) {
                continue;
            }
            // Text render, once: the prefilter's tables and the servability
            // check are String-keyed.
            let labels: Vec<String> = node.label_names().map(|label| label.to_string()).collect();
            let seeks = far_node_seeks(graph, node, &labels, var, row, params, residual)?;
            if seeks.is_empty() {
                continue;
            }
            let state = initial_probe(graph, &labels, &seeks, overlay_dirty);
            nodes.insert(
                var.to_string(),
                FarNodeSeeks {
                    labels,
                    seeks,
                    state: RefCell::new(state),
                },
            );
        }
        Ok(Self {
            nodes,
            filtering: Cell::new(false),
            semi_mask: None,
        })
    }

    /// Install a SemiMask SIP filter on a shared join variable.
    pub(crate) fn install_semi_mask(&mut self, var: SmallName, mask: Rc<SemiMask>) {
        self.semi_mask = Some((var, mask));
    }

    /// A mandatory far node is index-proven empty, so the path matches nothing.
    pub(crate) fn blocks_path(&self) -> bool {
        self.nodes
            .values()
            .any(|node| matches!(*node.state.borrow(), Probe::Empty))
    }

    /// `true` when this expansion's decision depends on the relationship frontier.
    pub(crate) fn needs_frontier(&self, var: &str) -> bool {
        let Some(node) = self.nodes.get(var) else {
            return false;
        };
        matches!(*node.state.borrow(), Probe::Pending { .. })
    }

    /// Install this variable's prefilter for the expansion about to start.
    /// `frontier` is [`usize::MAX`] for a variable-length walk, which does not
    /// have a one-hop bound. `false` means the destination cannot match.
    pub(crate) fn admit(&self, graph: &ExecGraph<'_>, var: &str, frontier: usize) -> bool {
        let Some(node) = self.nodes.get(var) else {
            return true;
        };
        // Copy the phase out so materialize can borrow the state mutably.
        let step = match *node.state.borrow() {
            Probe::Ready(_) => return true,
            Probe::Empty => return false,
            Probe::Unpriced => None,
            Probe::Pending { cost, seen } => Some((cost, seen)),
        };
        let Some((cost, seen)) = step else {
            self.materialize(graph, var);
            return true;
        };
        // One hub can be smaller than the estimate while the expansions
        // already walked are not. The set is built once that total catches
        // the estimate, then reused.
        if frontier >= cost || seen.saturating_add(frontier) >= cost {
            self.materialize(graph, var);
        } else {
            *node.state.borrow_mut() = Probe::Pending {
                cost,
                seen: seen.saturating_add(frontier),
            };
        }
        true
    }

    pub(crate) fn rejects(&self, var: &str, id: NodeId) -> bool {
        if let Some((mask_var, mask)) = &self.semi_mask {
            if mask_var.with_str(|text| text == var) && !mask.contains(id) {
                return true;
            }
        }
        if !self.filtering.get() {
            return false;
        }
        let Some(node) = self.nodes.get(var) else {
            return false;
        };
        match &*node.state.borrow() {
            // The served set is ascending (every serve's contract), so
            // the per-neighbor rejection is a binary search — no hash
            // set materialization (LABS-803).
            Probe::Ready(Some(ids)) => ids.binary_search(&id).is_err(),
            Probe::Ready(None) | Probe::Empty | Probe::Unpriced | Probe::Pending { .. } => false,
        }
    }

    fn materialize(&self, graph: &ExecGraph<'_>, var: &str) {
        let Some(node) = self.nodes.get(var) else {
            return;
        };
        // The served answers compose through the funnel's own fold —
        // `ServedIds::folded` over the ascending-list intersection, the
        // same spelling the OR-union pass accumulates with; the
        // exactness tag is discarded on install (`into_ids`), the probe
        // filters by membership only.
        let mut served: Option<ServedIds> = None;
        for seek in &node.seeks {
            let Some(answer) = seek.serve(graph, &node.labels, None) else {
                continue;
            };
            #[cfg(test)]
            match seek {
                Seek::Range(_, crate::graph::RangeSeek::Cmp { .. }) => {
                    FAR_RANGE_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
                }
                Seek::Range(_, crate::graph::RangeSeek::Equals(_)) => {
                    FAR_EQUALITY_MATERIALIZATIONS.with(|count| count.set(count.get() + 1));
                }
                _ => {}
            }
            served = Some(match served.take() {
                None => answer,
                Some(previous) => previous.folded(answer, intersect_ids),
            });
        }
        if served.is_some() {
            self.filtering.set(true);
        }
        *node.state.borrow_mut() = Probe::Ready(served.map(ServedIds::into_ids));
    }
}

fn initial_probe(
    graph: &ExecGraph<'_>,
    labels: &[String],
    seeks: &[Seek],
    overlay_dirty: bool,
) -> Probe {
    if overlay_dirty {
        return Probe::Unpriced;
    }
    let mut largest = 0usize;
    for seek in seeks {
        match seek.cardinality(graph, labels) {
            Some(0) => return Probe::Empty,
            Some(n) => largest = largest.max(n),
            // An equality seek served from the lazy postings has no count
            // without building its pair (ADR-0614 §6). Its bucket is a
            // subset of the label's ids, so the label count prices it: the
            // probe then waits for the frontier like any counted seek
            // instead of building whole buckets for a handful of neighbors
            // on every input row.
            None => {
                if let Some(bound) = equality_upper_bound(graph, labels, seek) {
                    largest = largest.max(bound);
                }
            }
        }
    }
    // A counted seek is at least one id: zero returned `Empty` above.
    if largest > 0 {
        Probe::Pending {
            cost: largest,
            seen: 0,
        }
    } else {
        Probe::Unpriced
    }
}

/// An upper bound on the ids an equality (`=` / `IN`) seek can return on a
/// labelled node: the smallest live count among its labels (each bucket is
/// a subset of every one of its labels' ids). The labels are the seek's
/// keyed population — for a mixed expression's base, a superset of the
/// pattern's matches — so the bound prices what the probe would build,
/// never the per-candidate-filtered count. `None` for any other seek, an
/// unlabelled node, or a count of zero — the count is a plan-time estimate
/// (ADR-0218), never proof of emptiness, so it only ever prices the probe.
fn equality_upper_bound(graph: &ExecGraph<'_>, labels: &[String], seek: &Seek) -> Option<usize> {
    if !seek.is_range_equality() {
        return None;
    }
    labels
        .iter()
        .map(|label| graph.label_count(label))
        .min()
        .filter(|count| *count > 0)
        .map(|count| usize::try_from(count).unwrap_or(usize::MAX))
}

fn far_node_seeks(
    graph: &ExecGraph<'_>,
    node: &NodePattern,
    labels: &[String],
    var: &SmallName,
    row: &Row,
    params: &BTreeMap<String, Value>,
    residual: &Residual<'_>,
) -> Result<Vec<Seek>> {
    let mut seeks = Vec::new();
    // The label criterion the property-map arm reads is the seek
    // family's own ([`Seek::labels_key_population`]): the retained
    // labels key the population the map's lookups serve. The probe is
    // lenient by design: a malformed property map just means no
    // property seeks (the main funnel's typed error policy lives in
    // pattern_props itself). The same evaluation can also fail the whole
    // statement ([`ends_the_statement`]: cancellation — a statement
    // deadline included, the connection maps it to a timeout — or a
    // blown budget), which is no verdict on the map and propagates
    // instead of degrading the plan into a seekless one; every other
    // error stays "no seeks" here and is raised by the funnel when it
    // evaluates the same map. The property-map seeks
    // skip `Seek::servable` deliberately: they mirror the funnel's
    // property-map lookup (`scan_ids`' label/property arm), which
    // ADR-0493's crossover never gates — the crossover prices a
    // WHERE window against the label scan it replaces, and the
    // pattern map is that scan's own lookup.
    if Seek::labels_key_population(labels) {
        match pattern_props(
            graph,
            row,
            node.properties.as_ref(),
            PatternMapRole::Match,
            params,
        ) {
            Ok(properties) => {
                for (key, value) in properties {
                    seeks.push(Seek::Range(key, crate::graph::RangeSeek::eq(value)));
                }
            }
            Err(error) if ends_the_statement(&error) => return Err(error),
            Err(_) => {}
        }
    }
    for conjunct in residual.conjuncts {
        let Some(seek) = leaf_seek(var, conjunct, graph, row, params) else {
            continue;
        };
        if !seek.servable(graph, labels) {
            continue;
        }
        seeks.push(seek);
    }
    Ok(seeks)
}
