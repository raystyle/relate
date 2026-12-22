//! The anchoring of one routed pattern against one input row: how the two
//! endpoints resolve, once per row, and which searches that picks — the
//! pair product, a fan from one side, or the same-node loop. The endpoint
//! resolution rides the counted candidate funnel with the pair bound as
//! its cap, so a non-selective seek never lists every match.

#[cfg(test)]
use std::cell::Cell;

use relate_core::{Error, NodeId, Result};
use relate_ir::NodePattern;

use crate::ctx::ExecCtx;
use crate::exec::pushdown::expr_ready;
use crate::pattern_walk::{
    admitted, binding, bound_node, node_candidates, node_candidates_capped,
    node_candidates_for_want, point_candidates_capped, Admitted, Capped, NodeBinding,
};
use crate::shortest::dag::TrailOrder;
use crate::shortest::Search;

use super::end_filter::SideCell;
use super::far_set::FarSet;
use super::route::Route;

/// The pair product's candidate bound: past it, the product's
/// bidirectional searches would out-count the fan's one ball per start,
/// and the fan covers the shape.
pub(super) const SEEK_PAIR_LIMIT: usize = 16;

/// The most candidates one over-bound side is listed in full — the
/// both-sides-over fan needs both lists to pick the shorter (ADR-0567).
/// Past it the route refuses with a typed capacity error rather than
/// materializing every match.
const SEEK_LIST_LIMIT: usize = 1 << 20;

#[cfg(test)]
thread_local! {
    static LIST_LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
}

/// [`SEEK_LIST_LIMIT`], or the test override that lets a small graph
/// reach the refusal; the override is absent outside test builds.
fn list_limit() -> usize {
    #[cfg(test)]
    if let Some(limit) = LIST_LIMIT.with(Cell::get) {
        return limit;
    }
    SEEK_LIST_LIMIT
}

/// Run `f` with the listing limit lowered to `limit` on this thread.
#[cfg(test)]
pub(super) fn with_list_limit<T>(limit: usize, f: impl FnOnce() -> T) -> T {
    crate::exec::test_support::with_override(&LIST_LIMIT, limit, f)
}

#[cfg(test)]
thread_local! {
    static FAR_SET_OFF: Cell<bool> = const { Cell::new(false) };
}

/// The far-side set of a listed side, `None` when its ids span too wide or
/// the test override turns the far set off (the per-reached-node end test
/// is the oracle).
fn far_set(ids: &[NodeId]) -> Option<FarSet> {
    #[cfg(test)]
    if FAR_SET_OFF.with(Cell::get) {
        return None;
    }
    let set = FarSet::of(ids);
    #[cfg(test)]
    if set.is_some() {
        FAR_LISTINGS.with(|c| c.set(c.get() + 1));
    }
    set
}

#[cfg(test)]
thread_local! {
    static FAR_LISTINGS: Cell<u64> = const { Cell::new(0) };
}

/// Take and reset this thread's count of far sets built — the fans whose
/// far side was listed (the `take_batches` and [`take_anchor_arms`]
/// precedent).
#[cfg(test)]
pub(super) fn take_far_listings() -> u64 {
    FAR_LISTINGS.with(|c| c.replace(0))
}

/// Run `f` with the far set disabled on this thread.
#[cfg(test)]
pub(super) fn without_far_set<T>(f: impl FnOnce() -> T) -> T {
    crate::exec::test_support::with_flag_disabled(&FAR_SET_OFF, f)
}

/// Which arm of [`Route::anchor`] answered one route run — the value the
/// anchor tests assert against (the `take_route_runs` precedent). The
/// variants are derived from [`Anchor`] by [`Anchor::arm`].
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnchorArm {
    Pair,
    FanForward,
    FanBackward,
    Loop,
}

#[cfg(test)]
thread_local! {
    static ANCHOR_ARMS: std::cell::RefCell<Vec<AnchorArm>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Record the anchor arm one route run took.
#[cfg(test)]
pub(super) fn note_anchor(arm: AnchorArm) {
    ANCHOR_ARMS.with(|c| c.borrow_mut().push(arm));
}

/// Take and reset this thread's recorded anchor arms.
#[cfg(test)]
pub(super) fn take_anchor_arms() -> Vec<AnchorArm> {
    ANCHOR_ARMS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// How the endpoints of one input row resolve, once per row.
pub(super) enum Anchor {
    /// Both endpoints resolved to real sides — a row-bound node is `One`,
    /// a seeked list is `Many`: pair partitions over the product, the
    /// bidirectional search per pair.
    Pair { starts: Side, ends: Side },
    /// One fan search per origin candidate, along `way` — the origins
    /// (a bound node or a resolved candidate list) come from `anchor`,
    /// never re-materialized.
    Fan {
        origins: Side,
        way: Way,
        /// The listed side the fan does not drive from; `None` when that
        /// side is a pattern or over the pair bound, or its ids span too
        /// wide ([`far_set`]'s `None` reasons, the one spelling) — tested
        /// per reached node.
        far: Option<FarSet>,
    },
    /// One unbound variable at both ends (`(a)-[*]-(a)`): the (s, s)
    /// partition of every start candidate — the loop's starts are a
    /// materialized list by construction (the pre-check above excludes a
    /// row-bound start), resolved once here.
    Loop { starts: Vec<NodeId> },
}

impl Anchor {
    /// Whether the pair product of two listed sides is within
    /// [`SEEK_PAIR_LIMIT`] — the one home of the pair bound's decision,
    /// read by [`Route::listed`] and the count-selector early block.
    fn fits_pair(starts: &Side, ends: &Side) -> bool {
        starts.ids().len().saturating_mul(ends.ids().len()) <= SEEK_PAIR_LIMIT
    }

    /// A fan from `origins` along `way` with no listed far side: each
    /// reached node is tested against the end pattern alone.
    fn fan(origins: Side, way: Way) -> Self {
        Anchor::Fan {
            origins,
            way,
            far: None,
        }
    }

    /// The arm this anchoring is — the one derivation of [`AnchorArm`], so
    /// the recorded vocabulary cannot drift from the variants.
    #[cfg(test)]
    pub(super) fn arm(&self) -> AnchorArm {
        match self {
            Anchor::Pair { .. } => AnchorArm::Pair,
            Anchor::Fan {
                way: Way::Forward, ..
            } => AnchorArm::FanForward,
            Anchor::Fan {
                way: Way::Backward, ..
            } => AnchorArm::FanBackward,
            Anchor::Loop { .. } => AnchorArm::Loop,
        }
    }
}

/// One resolved endpoint side of a routed pattern: a row-bound endpoint
/// is one node, a property seek or the start scan is a candidate list.
/// A side past [`SEEK_PAIR_LIMIT`] is not a `Side`: its list was never
/// built ([`Probed::Over`]).
pub(super) enum Side {
    One(NodeId),
    Many(Vec<NodeId>),
}

impl Side {
    /// The candidates, in list order.
    pub(super) fn ids(&self) -> &[NodeId] {
        match self {
            Side::One(id) => std::slice::from_ref(id),
            Side::Many(ids) => ids,
        }
    }

    /// Whether the side has enough origins for a fan's work to be shared:
    /// at least two — one origin has nothing to share, and a listing per
    /// input row would re-list the far side for it. The one home of the
    /// threshold.
    pub(super) fn shares(&self) -> bool {
        self.ids().len() >= 2
    }
}

/// One endpoint's bounded resolution ([`Route::probe`]).
enum Probed {
    /// Scan territory: the fan answers the endpoint itself. `props_ready`
    /// is the side's map readiness, answered once by [`Route::probe`] (a
    /// side with no map is ready): the far listing reads it instead of
    /// asking again.
    Scan { props_ready: bool },
    /// More than [`SEEK_PAIR_LIMIT`] nodes match: no list was built, and
    /// the side counts as longer than any listed one. The ask that
    /// produced it rides along: the full listing ([`Route::listed_side`])
    /// re-asks through the same entry, never a re-derived one.
    Over(Ask),
    /// The complete candidate list, at most [`SEEK_PAIR_LIMIT`] long.
    Within(Side),
}

/// A fan's far side that is scan territory: its pattern and the map
/// readiness the probe already answered.
#[derive(Clone, Copy)]
struct ScanFar<'a> {
    np: &'a NodePattern,
    props_ready: bool,
}

impl Probed {
    /// The far side `np` when this probe left it scan territory: the only
    /// far side a fan lists on its own behalf. An over-bound side is
    /// `None`; a listed side never reaches a fan's far position.
    fn scan_side(self, np: &NodePattern) -> Option<ScanFar<'_>> {
        match self {
            Probed::Scan { props_ready } => Some(ScanFar { np, props_ready }),
            Probed::Over(_) | Probed::Within(_) => None,
        }
    }

    /// The funnel ask for listing this side in full, or `None` for a scan side.
    fn listing_ask(self) -> Option<Ask> {
        match self {
            Probed::Over(ask) => Some(ask),
            Probed::Scan { .. } | Probed::Within(_) => None,
        }
    }
}

/// The funnel entry a side is asked through — the vocabulary of
/// [`Route::asked`]'s dispatch table, shared by every ask: the capped probe
/// ([`Probed::Over`] carries it back to the full listing), the full
/// listing and the far listing. A scan side is never asked, so `Scan` is
/// unrepresentable here.
#[derive(Clone, Copy)]
enum Ask {
    Point,
    Map,
}

/// The endpoint a fan search starts from.
#[derive(Clone, Copy)]
pub(super) enum Way {
    /// From the start, along the pattern's direction.
    Forward,
    /// From the end, against the pattern's direction.
    Backward,
}

impl Way {
    /// The fan search along this way: forward follows the pattern's own
    /// direction from the start, backward runs the reversed search from the
    /// end.
    pub(super) fn search<'a, 'g>(self, base: &Search<'a, 'g>) -> Search<'a, 'g> {
        match self {
            Way::Forward => base.clone(),
            Way::Backward => base.reversed(),
        }
    }

    /// The (start, end) partition of `far`, a node reached from `origin`.
    pub(super) fn ends(self, origin: NodeId, far: NodeId) -> (NodeId, NodeId) {
        match self {
            Way::Forward => (origin, far),
            Way::Backward => (far, origin),
        }
    }

    /// Predecessor-DAG trail emission order for a fan rooted on this side.
    pub(super) fn trail_order(self) -> TrailOrder {
        match self {
            Way::Forward => TrailOrder::OriginFirst,
            Way::Backward => TrailOrder::TargetFirst,
        }
    }
}

impl Route<'_> {
    /// Resolve the endpoints of one input row into a pair product, a fan, or a
    /// same-node loop. Every shape the route takes has an anchor: a 1-hop QPP
    /// anchors like a variable-length hop.
    pub(super) fn anchor(&self) -> Result<Anchor> {
        let (start, end) = (self.shape.start, self.shape.end);
        // The one shape pre-check: one unbound variable at both ends
        // (`(a)-[*]-(a)`) is the (s, s) partition of every start
        // candidate.
        if start.variable.is_some() && start.variable == end.variable && self.bound(start).is_none()
        {
            return Ok(Anchor::Loop {
                starts: self.start_candidates()?,
            });
        }
        // Each endpoint resolves once, bounded: a row-bound node is a
        // one-element side, a property map is a seeked list of at most
        // `SEEK_PAIR_LIMIT`, and a bigger match is [`Probed::Over`] — its
        // list is built only where both sides are over (below).
        // [`Probed::Scan`] is territory the fan answers itself.
        let side_caches = &self.caches.ends;
        let probed = (
            self.probe(start, &side_caches.start)?,
            self.probe(end, &side_caches.end)?,
        );
        let anchor = match probed {
            // Both past the bound: the fan runs from the shorter side,
            // which needs both lists in full.
            (Probed::Over(start_ask), Probed::Over(end_ask)) => self.listed(
                self.listed_side(start, Some(start_ask))?,
                self.listed_side(end, Some(end_ask))?,
            ),
            (Probed::Within(starts), Probed::Within(ends)) => self.listed(starts, ends),
            // One listed side against a side with no list (over the bound,
            // or scan territory): the fan runs from the listed side, or
            // nothing when the listed side is empty — the same empty-side
            // policy either way. The end side drives only when its list is
            // bounded and growth permits backward expansion; under
            // `Growth::Forward`, an over-bound start is listed up to
            // `SEEK_LIST_LIMIT` rather than fanning backward from `ends`.
            (Probed::Within(starts), far @ (Probed::Over(_) | Probed::Scan { .. })) => {
                self.fan_or_empty(starts, Way::Forward, far.scan_side(end))?
            }
            (far @ (Probed::Over(_) | Probed::Scan { .. }), Probed::Within(ends)) => {
                self.end_driven(far, ends, start)?
            }
            // Neither side has a list: the start candidates fan forward —
            // through the same empty-side policy, so an empty scan is the
            // empty pair like an empty listed side.
            (_, far) => self.fan_or_empty(
                Side::Many(self.start_candidates()?),
                Way::Forward,
                far.scan_side(end),
            )?,
        };
        Ok(anchor)
    }

    /// The pair of nothing: an empty side makes the product empty, whatever
    /// the other side is.
    fn empty_pair() -> Anchor {
        Anchor::Pair {
            starts: Side::Many(Vec::new()),
            ends: Side::Many(Vec::new()),
        }
    }

    /// A fan from the listed side of a pair whose other side is not
    /// listed within the pair bound; an empty listed side is the empty
    /// pair. `scan_far` is the far side's pattern when that side is scan
    /// territory ([`Probed::scan_side`]); it is listed on the fan's
    /// behalf, for a fan of several origins, when it fits the full-listing
    /// bound ([`Self::far_listing`]): the fan then has a far set, the
    /// batched sweep and the early stop of ADR-0612. An over-bound side
    /// (`None`) stays unlisted (ADR-0567: its listing is never
    /// materialized unasked).
    fn fan_or_empty(
        &self,
        origins: Side,
        way: Way,
        scan_far: Option<ScanFar<'_>>,
    ) -> Result<Anchor> {
        if origins.ids().is_empty() {
            return Ok(Self::empty_pair());
        }
        // One origin has nothing to share, and a row-by-row loop would
        // re-list the side per input row: the listing is for fans that
        // share ([`Side::shares`]), whose own list is already in full.
        let listing = match scan_far {
            Some(far) if origins.shares() => self.far_listing(far)?,
            _ => None,
        };
        Ok(match listing {
            // An exactly listed side with no member matches nothing.
            Some(far) if far.is_empty() => Self::empty_pair(),
            Some(far) => Anchor::Fan {
                far: far_set(&far),
                origins,
                way,
            },
            None => Anchor::fan(origins, way),
        })
    }

    /// The nodes the unlisted far side of a fan matches, when they number
    /// at most [`SEEK_LIST_LIMIT`] and the scan answers them exactly. Unlike
    /// [`Self::listed_side`] this never refuses: a side over the bound or
    /// with no exact scan answer stays unlisted and each reached node is
    /// tested against the end pattern, as before. The one home of the
    /// "may this side be listed" policy: it needs a label bucket
    /// (a retained label conjunction; a disjunction endpoint never reaches
    /// the route, `shortest::followable`) and a map the input row resolves
    /// (the probe's readiness).
    fn far_listing(&self, far: ScanFar<'_>) -> Result<Option<Vec<NodeId>>> {
        let ScanFar { np, props_ready } = far;
        // A label-less side has no bucket to list: it would read the whole
        // node store per input row, so it stays the fan's to test. A map
        // reading a variable the walk binds later cannot be resolved from
        // the input row either.
        if np.labels.is_empty() || !props_ready {
            return Ok(None);
        }
        Ok(match self.asked(np, Ask::Map, list_limit())? {
            Some(Capped::Within(ids)) => Some(ids),
            Some(Capped::Over) | None => None,
        })
    }

    /// Choose fan direction from this route's [`Growth`](crate::shortest::Growth)
    /// policy: backward only when both preferred and allowed.
    fn fan_way(&self, preferred: Way) -> Way {
        match preferred {
            Way::Backward if self.search.growth.allows_backward() => Way::Backward,
            _ => Way::Forward,
        }
    }

    /// Anchor an over-bound or scan start against a bounded end side: an empty
    /// end side is the empty pair in either direction; otherwise drive backward
    /// from `ends` when growth permits, or list the start side up to
    /// `SEEK_LIST_LIMIT` and hand both sides to [`Self::listed`].
    fn end_driven(&self, far: Probed, ends: Side, start: &NodePattern) -> Result<Anchor> {
        if ends.ids().is_empty() {
            return Ok(Self::empty_pair());
        }
        match self.fan_way(Way::Backward) {
            Way::Backward => self.fan_or_empty(ends, Way::Backward, far.scan_side(start)),
            Way::Forward => {
                let starts = self.listed_side(start, far.listing_ask())?;
                Ok(self.listed(starts, ends))
            }
        }
    }

    /// Both endpoints as listed sides: the pair product while it is within
    /// [`SEEK_PAIR_LIMIT`], else a fan from the preferred shorter side (unless
    /// [`Self::fan_way`] constrains growth to forward), the other side being
    /// its far set. An empty side makes the product empty.
    fn listed(&self, starts: Side, ends: Side) -> Anchor {
        let (s, e) = (starts.ids().len(), ends.ids().len());
        if s == 0 || e == 0 {
            Self::empty_pair()
        } else if Anchor::fits_pair(&starts, &ends) {
            Anchor::Pair { starts, ends }
        } else {
            let preferred = if e < s { Way::Backward } else { Way::Forward };
            let way = self.fan_way(preferred);
            let (origins, far_side) = match way {
                Way::Forward => (starts, ends),
                Way::Backward => (ends, starts),
            };
            Anchor::Fan {
                far: far_set(far_side.ids()),
                origins,
                way,
            }
        }
    }

    /// One endpoint's bounded resolution, once: a row-bound node is
    /// listed; a row-resolvable property map (or a served `WHERE` point
    /// seek) is seeked through the capped funnel — the scan stops at the first match past
    /// [`SEEK_PAIR_LIMIT`], so a non-selective map never materializes
    /// every match to learn the pair product is over the bound.
    fn probe(&self, np: &NodePattern, cell: &SideCell) -> Result<Probed> {
        let class = binding(np, self.row);
        // The classification's one table ([`admitted`]), read here as the
        // sides it already answers — a row-bound endpoint is one node, a
        // null or non-node binding matches nothing, never scan territory,
        // whose fan would run one search per row the admission rejects —
        // and the single fact the sizing needs: whether a named unbound
        // variable the funnel may seek is present.
        let unbound = match admitted(class) {
            Admitted::One(id) => return Ok(Probed::Within(Side::One(id))),
            Admitted::Empty => return Ok(Probed::Within(Side::Many(Vec::new()))),
            Admitted::Scan => false,
            Admitted::Seek(_) => true,
        };
        // The sizing, decided once: no ask answers a scan-territory side
        // through the fan; the ask it chose rides into the over answer —
        // one vocabulary, no re-projection.
        // The map's readiness, answered once: the sizing reads it, and a
        // side that stays scan territory carries it to the far listing.
        let props_ready = np
            .properties
            .as_ref()
            .is_none_or(|props| expr_ready(props, self.row));
        let Some(ask) = self.side_sizing(np, unbound, props_ready) else {
            return self.scanned_side(np, class, cell, props_ready);
        };
        Ok(match self.asked(np, ask, SEEK_PAIR_LIMIT)? {
            Some(Capped::Within(ids)) => Probed::Within(Side::Many(ids)),
            Some(Capped::Over) => Probed::Over(ask),
            // No ask answers this side: the side keeps the fan's own
            // handling.
            None => self.scanned_side(np, class, cell, props_ready)?,
        })
    }

    /// The side no funnel ask answers (scan territory, or a point ask
    /// that declined): a scan filtered by the side's own `WHERE` may still
    /// list it (see `end_filter`); the fan's own seek answers it otherwise
    /// — the one spelling of that fallback, every path into it.
    fn scanned_side(
        &self,
        np: &NodePattern,
        class: NodeBinding<'_>,
        cell: &SideCell,
        props_ready: bool,
    ) -> Result<Probed> {
        Ok(self
            .filtered_side(np, class, cell)?
            .map_or(Probed::Scan { props_ready }, Probed::Within))
    }

    /// Which funnel ask, if any, answers `np`'s side — the one home of
    /// the sizing, over the classification's `unbound` fact (a named
    /// unbound variable the funnel may seek is present) and the map's
    /// readiness `props_ready`, answered once by the probe: a
    /// row-resolvable property map is seeked through the full capped
    /// funnel ([`Ask::Map`]), and that named, unbound variable's
    /// endpoint-only `WHERE` conjuncts are asked point-only (an index
    /// point lookup must serve it — [`Ask::Point`]). `None`: scan
    /// territory, the fan's own answer.
    ///
    /// A shape whose scan is a superset (the funnel's own no-answer) is
    /// not tested
    /// here: the funnel reports it in its own answer, so the sizing stays
    /// a statement about the facts the ask needs, never about how the
    /// funnel would answer.
    ///
    /// The map must resolve from the input row: a variable the walk binds
    /// later (the start's own `a` in `(a)-[*]->(b {id: a.id})`) is fan
    /// territory — the fan resolves the start first, and the partition's
    /// admission then reads the map with it bound. The canonical readiness
    /// kernel (pushdown) answers it. An unready map keeps the side
    /// unseeked even beside a seekable conjunct: the funnel would read the
    /// map against the same unresolvable row.
    ///
    /// The split: a row-resolvable property map asks as
    /// [`Ask::Map`]; a named, unbound variable with no map asks as
    /// [`Ask::Point`] (a point seek serves it, or the side keeps the
    /// fan's handling); anything else — a nameless pattern, an unready
    /// map — is `None` (scan territory, the fan's own answer).
    fn side_sizing(&self, np: &NodePattern, unbound: bool, props_ready: bool) -> Option<Ask> {
        match np.properties.as_ref() {
            Some(_) if props_ready => Some(Ask::Map),
            None if unbound => Some(Ask::Point),
            _ => None,
        }
    }

    /// The node `np`'s variable is bound to in the input row. The guard
    /// admits only node bindings and unbound variables.
    fn bound(&self, np: &NodePattern) -> Option<NodeId> {
        bound_node(np, self.row)
    }

    /// A side's full list, bounded by `SEEK_LIST_LIMIT` (ADR-0567): an
    /// over-bound probe hands `Some(ask)` so the listing re-asks through the
    /// same entry; a scan side hands `None` and streams at most `limit + 1`
    /// candidates without materializing an unbounded population. Any side
    /// exceeding `limit` fails with the typed capacity refusal.
    fn listed_side(&self, np: &NodePattern, ask: Option<Ask>) -> Result<Side> {
        let limit = list_limit();
        let capped = match ask {
            Some(ask) => self.asked(np, ask, limit)?.ok_or_else(|| {
                Error::internal("shortest-path route: a probed side lost its point seek")
            })?,
            None => {
                let ExecCtx { graph, params, .. } = self.ctx;
                let ids = node_candidates_for_want(
                    graph,
                    np,
                    self.row,
                    params,
                    &self.filters.endpoint,
                    Some(limit + 1),
                )?;
                if ids.len() > limit {
                    Capped::Over
                } else {
                    Capped::Within(ids)
                }
            }
        };
        match capped {
            Capped::Within(ids) => Ok(Side::Many(ids)),
            // Over the bound: the first count past it is `limit + 1`.
            Capped::Over => Err(Error::capacity_seek_candidates(
                limit as u64 + 1,
                limit as u64,
            )),
        }
    }

    /// The ask-to-entry dispatch, the one table ([`Ask`]'s two
    /// entries), from the route's endpoint-only residual through the
    /// counted funnel (the seek phase stamped inside it), stopped at the
    /// first match past `cap` — the pair bound's probe
    /// ([`SEEK_PAIR_LIMIT`]) and the full listing's bound
    /// ([`SEEK_LIST_LIMIT`]): the full funnel for a map side
    /// ([`Ask::Map`]), the point ask for a conjunct side
    /// ([`Ask::Point`], no property map). Both answer
    /// `Option<Capped>` — `None` is "no ask answers this side", the one
    /// fact each caller declines on (a superset scan, or a point seek
    /// that served nothing).
    fn asked(&self, np: &NodePattern, ask: Ask, cap: usize) -> Result<Option<Capped>> {
        let ExecCtx { graph, params, .. } = self.ctx;
        let conjuncts = &self.filters.endpoint;
        Ok(match ask {
            Ask::Point => point_candidates_capped(graph, np, self.row, params, conjuncts, cap)?,
            Ask::Map => node_candidates_capped(graph, np, self.row, params, conjuncts, cap)?,
        })
    }

    /// The unbound start pattern's full candidate list through the counted
    /// funnel (the fan anchor's and the loop anchor's one driver); a
    /// `WHERE`-borne `=` / `IN` on the side seeks it.
    fn start_candidates(&self) -> Result<Vec<NodeId>> {
        let ExecCtx { graph, params, .. } = self.ctx;
        node_candidates(
            graph,
            self.shape.start,
            self.row,
            params,
            &self.filters.endpoint,
        )
    }
}
