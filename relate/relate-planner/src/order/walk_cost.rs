//! Hop-degree and multi-hop walk cost pricing for pattern ordering.

use relate_ir::{Direction, NodePattern, RelPattern};
use relate_names::{NamedToken, RelTypeId};

use crate::stats::{NoPatternStats, PatternStats};

use super::estimate::{label_hits, Estimate};
use super::{conditional_two_hop_fanout, directional_stats_for_labels, OrderedF64, TraversalDir};

/// What one hop's input rows are — the fact that decides whether the
/// degree-sum clamp holds ([`apply_degree`] vs [`apply_path_degree`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum HopRows {
    /// Distinct seed nodes: their degree sum cannot exceed the rel
    /// type's total, so the tail estimate clamps at it.
    Seeds,
    /// Paths: one node recurs across many rows (every path through it),
    /// so the distinct-seed sum bound does not hold and the tail
    /// multiplies unclamped.
    Paths,
}

/// How many relationship types a hop names: the one discriminator the
/// hop-pricing sites share, so the "exactly one type" test cannot drift
/// between them.
pub(super) enum RelTypes<'a> {
    /// An untyped rel.
    None,
    /// Exactly one named type.
    One(&'a NamedToken<RelTypeId>),
    /// An alternation (`[:A|B]`).
    Many,
}

impl<'a> RelTypes<'a> {
    pub(super) fn of(rel: &'a RelPattern) -> Self {
        match rel.types.as_slice() {
            [] => Self::None,
            [one] => Self::One(one),
            _ => Self::Many,
        }
    }

    pub(super) fn single(self) -> Option<&'a NamedToken<RelTypeId>> {
        match self {
            Self::One(rel_type) => Some(rel_type),
            Self::None | Self::Many => None,
        }
    }
}

/// One hop of the walk model's input: the node the walk is leaving,
/// the rel it traverses, and the hop's derived orientation fact
/// (`seed_is_start`, from the one typed derivation
/// [`super::seed_on_rel_start`]) — computed once by the orientation owner,
/// never re-derived inside the walk.
#[derive(Clone, Copy)]
pub struct Hop<'a> {
    pub node: &'a NodePattern,
    pub rel: &'a RelPattern,
    pub seed_is_start: bool,
}

impl<'a> Hop<'a> {
    pub fn new(node: &'a NodePattern, rel: &'a RelPattern, seed_is_start: bool) -> Self {
        Self {
            node,
            rel,
            seed_is_start,
        }
    }
}

pub(super) fn scale_rate(rows: u128, rate: f64, edge_cap: Option<u64>) -> u128 {
    if rows == 0 || rate <= 0.0 || !rate.is_finite() {
        return 0;
    }
    let rounded = ((rows as f64) * rate).round() as u128;
    let nonzero = rounded.max(1);
    edge_cap.map_or(nonzero, |cap| nonzero.min(u128::from(cap)))
}

/// One hop's fanout over a distinct seed set — the planner's walk model
/// and the kernels' cost gates price a hop leaving distinct nodes with
/// it (see [`HopRows::Seeds`]).
pub fn apply_degree(
    rows: u128,
    start: &NodePattern,
    rel: &RelPattern,
    seed_is_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    scale_degree(
        rows,
        Hop::new(start, rel, seed_is_start),
        stats,
        HopRows::Seeds,
        1,
    )
}

/// One hop's fanout over a path multiset — [`apply_degree`]'s policy
/// without its degree-sum clamp ([`HopRows::Paths`]): a chained path
/// multiplicity (a quantifier's second and later hops) whose rows are
/// paths, not distinct nodes. `pub` for the frontier family's cost gate,
/// which prices the DFS's path count against the distinct endpoints.
pub fn apply_path_degree(
    rows: u128,
    start: &NodePattern,
    rel: &RelPattern,
    seed_is_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    scale_degree(
        rows,
        Hop::new(start, rel, seed_is_start),
        stats,
        HopRows::Paths,
        1,
    )
}

fn scale_degree(
    rows: u128,
    hop: Hop<'_>,
    stats: &dyn PatternStats,
    hop_rows: HopRows,
    scale: u128,
) -> u128 {
    priced_degree(rows, hop, stats, hop_rows, scale).unwrap_or(rows)
}

/// One hop's fanout bound for a kernel's cost gate (LABS-991), over distinct
/// seed nodes ([`HopRows::Seeds`]).
///
/// Exactly-one-type rels ride their per-type priced degree when statistics can
/// name one; untyped and alternated (`[:A|B]`) rels — and single-type hops
/// leaving an unlabeled node — ride the out-degree tail over every labeled
/// node ([`PatternStats::any_degree_tail`], unclamped so the bound compounds
/// across a chain's hops) so the upper bound never under-approximates via
/// per-type mean sums. A hop leaving the walk's seed on the rel's start side
/// only: in-degree and undirected shapes have no histogram to ride and keep
/// the input row count, as does a stats source with no histogram.
pub fn apply_hop_bound(
    rows: u128,
    start: &NodePattern,
    rel: &RelPattern,
    seed_is_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    hop_bound(
        rows,
        Hop::new(start, rel, seed_is_start),
        stats,
        HopRows::Seeds,
    )
}

/// [`apply_hop_bound`] over a path multiset ([`HopRows::Paths`]) — without the
/// distinct-seed edge-total clamp. Used when the input rows may repeat the same
/// anchor node (e.g. two-pattern and non-distinct cross-clause nested
/// expansion).
pub(super) fn apply_path_hop_bound(
    rows: u128,
    start: &NodePattern,
    rel: &RelPattern,
    seed_is_start: bool,
    stats: &dyn PatternStats,
) -> u128 {
    hop_bound(
        rows,
        Hop::new(start, rel, seed_is_start),
        stats,
        HopRows::Paths,
    )
}

fn hop_bound(rows: u128, hop: Hop<'_>, stats: &dyn PatternStats, hop_rows: HopRows) -> u128 {
    let single = RelTypes::of(hop.rel).single();
    if let Some(priced) =
        single.and_then(|rel_type| priced_degree_for_type(rows, hop, rel_type, stats, hop_rows, 1))
    {
        return priced;
    }
    if !hop.seed_is_start {
        return rows;
    }
    stats
        .any_degree_tail(single)
        .map_or(rows, |tail| rows.saturating_mul(u128::from(tail)))
}

/// Canonical sum of `stats.rel_type_rows` across all listed types on `rel`.
/// Returns `None` when `rel` is untyped or any listed type lacks a row count
/// (all-or-nothing, so partial statistics never masquerade as a full bound).
fn rel_type_rows_sum(rel: &RelPattern, stats: &dyn PatternStats) -> Option<u128> {
    if rel.types.is_empty() {
        return None;
    }
    rel.types.iter().try_fold(0_u128, |acc, rel_type| {
        stats
            .rel_type_rows(rel_type)
            .map(|n| acc.saturating_add(u128::from(n)))
    })
}

/// Direction-aware sum of `stats.rel_type_rows` across all listed types on
/// `rel`, doubled when traversing `Direction::Both`.
pub(super) fn rel_type_rows_total(
    rel: &RelPattern,
    dir: Direction,
    stats: &dyn PatternStats,
) -> Option<u128> {
    let total = rel_type_rows_sum(rel, stats)?;
    Some(match dir {
        Direction::Both => total.saturating_mul(2),
        Direction::Outgoing | Direction::Incoming => total,
    })
}

/// The walk model's price for one hop, or `None` when the statistics
/// cannot name one (an untyped rel, any listed type missing a row count,
/// or a seed with no label count) — the callers differ only in what an
/// unpriced hop costs. For an alternated rel (`[:A|B]`), sums the
/// per-type directional prices across all listed types.
fn priced_degree(
    rows: u128,
    hop: Hop<'_>,
    stats: &dyn PatternStats,
    hop_rows: HopRows,
    scale: u128,
) -> Option<u128> {
    if hop.rel.types.is_empty() {
        return None;
    }
    hop.rel.types.iter().try_fold(0_u128, |acc, rel_type| {
        priced_degree_for_type(rows, hop, rel_type, stats, hop_rows, scale)
            .map(|priced| acc.saturating_add(priced))
    })
}

fn priced_degree_for_type(
    rows: u128,
    hop: Hop<'_>,
    rel_type: &NamedToken<RelTypeId>,
    stats: &dyn PatternStats,
    hop_rows: HopRows,
    scale: u128,
) -> Option<u128> {
    // REL8-2353 / REL8-2254: prefer exact direction-aware degree stats when
    // available (`rate = edges / label_rows` with zero-degree nodes in the
    // denominator), clamped into `[lower_bound, upper_bound]`.
    let dir = TraversalDir::from_hop(hop.rel, hop.seed_is_start);
    if let Some(dstats) = directional_stats_for_labels(&hop.node.labels, rel_type, dir, stats) {
        if dstats.label_rows == 0 || dstats.edges == 0 {
            return Some(0);
        }
        let est = scale_rate(rows, dstats.rate(), None);
        return Some(dstats.clamp_estimate(rows, est, hop_rows == HopRows::Seeds, scale));
    }
    // LABS-426 (the mean-to-tail flip): fallback for stats sources that carry
    // an out-degree histogram tail without `DirectionalDegreeStats`.
    if hop.seed_is_start {
        if let Some(tail) = hop
            .node
            .labels
            .iter()
            .filter_map(|label| stats.degree_tail(label, rel_type))
            .min()
        {
            let scaled = rows.saturating_mul(u128::from(tail));
            return Some(match (hop_rows, stats.rel_type_rows(rel_type)) {
                (HopRows::Seeds, Some(total)) => scaled.min(u128::from(total)),
                _ => scaled,
            });
        }
    }
    let rel_rows = stats.rel_type_rows(rel_type)?;
    let label_rows = label_hits(hop.node, stats)?;
    if label_rows == 0 {
        return Some(0);
    }
    let scaled = rows.saturating_mul(u128::from(rel_rows)) / u128::from(label_rows);
    Some(if rows > 0 && rel_rows > 0 && scaled == 0 {
        1
    } else {
        scaled
    })
}

/// Orientation-work fallback for an unlabeled bound seed (e.g. `(f)` inside
/// `EXISTS { MATCH (f)-[:R]->... }`): when no label-scoped degree stat exists,
/// scale by the complete rel-type row sum so a sparse rel type still beats a
/// dense one.
fn unlabeled_seed_rel_span(rows: u128, hop: Hop<'_>, stats: &dyn PatternStats) -> Option<u128> {
    if !hop.node.labels.is_empty() {
        return None;
    }
    let sum = rel_type_rows_sum(hop.rel, stats)?;
    Some(rows.saturating_mul(sum))
}

pub fn seed_rows(estimate: Estimate) -> u128 {
    // The seed's own cost IS the zero-hop walk — one spelling, derived
    // from [`walk_cost`] (the compound model's own doc). Stats is never
    // read on an empty chain, so the no-stats placeholder serves.
    walk_cost(estimate, std::iter::empty::<Hop<'_>>(), &NoPatternStats)
}

/// Fixed-point multiplier for [`walk_work`] so bound-endpoint seeds (`rows = 1`)
/// preserve sub-unit degree ratios (`rel_rows / node_count`) instead of
/// truncating every low-density hop to `1`.
const WORK_SCALE: u128 = 1_000;

/// Default hop depth assumed when pricing an unbounded `*0..` relationship
/// (1 hop plus 0-hop pass-through).
const UNBOUNDED_VARLEN_MIN0_HOPS: u32 = 1;

/// Default hop depth assumed when pricing an unbounded `*1..` (or higher)
/// relationship.
const UNBOUNDED_VARLEN_MIN1_HOPS: u32 = 2;

/// Upper cap on compounded hops in [`walk_hops`] so wide bounded ranges
/// (`*1..100`) stay informative without saturating to `u128::MAX`.
const MAX_VARLEN_COST_HOPS: u32 = 4;

/// Assumed depth for an unbounded variable-length relationship (`*0..` → 1 hop
/// plus 0-hop pass-through; `*1..` → at least 2 hops).
fn default_unbounded_hops(min_hops: u32) -> u32 {
    if min_hops == 0 {
        UNBOUNDED_VARLEN_MIN0_HOPS
    } else {
        min_hops.max(UNBOUNDED_VARLEN_MIN1_HOPS)
    }
}

/// Multi-hop fan-out estimate for a variable-length relationship (`*min..max`
/// or unbounded `*0..` / `*1..`), compounding [`HopRows::Seeds`] on the first
/// hop and unclamped [`HopRows::Paths`] on subsequent hops so filtered vs
/// unfiltered seed ratios are preserved across multi-hop walks.
pub(super) fn step_var_length(
    output: u128,
    hop: Hop<'_>,
    stats: &dyn PatternStats,
    scale: u128,
) -> Option<u128> {
    let (min_hops, max_hops) = hop.rel.quantification.bounds()?;
    let max_h = max_hops
        .unwrap_or_else(|| default_unbounded_hops(min_hops))
        .min(MAX_VARLEN_COST_HOPS);
    let min_h = min_hops.min(max_h);
    if max_h == 0 {
        return Some(output);
    }
    let mut total = if min_h == 0 { output } else { 0 };
    let mut frontier = scale_degree(output, hop, stats, HopRows::Seeds, scale);
    if min_h <= 1 {
        total = total.saturating_add(frontier);
    }
    for h in 2..=max_h {
        if frontier == 0 {
            break;
        }
        frontier = scale_degree(frontier, hop, stats, HopRows::Paths, scale);
        if h >= min_h {
            total = total.saturating_add(frontier);
        }
    }
    Some(total)
}

#[derive(Clone, Copy)]
struct WorkHops {
    hop_count: usize,
    end_bound: bool,
}

/// Single hop-scaling core shared by [`walk_cost`] (final output cardinality,
/// `work == None`, `scale == 1`) and [`walk_work`] (cumulative intermediate
/// work for orientation choice, `work == Some(_)`, `scale == WORK_SCALE`).
fn walk_hops<'a>(
    rows: u128,
    hops: impl Iterator<Item = Hop<'a>>,
    work: Option<WorkHops>,
    stats: &dyn PatternStats,
) -> (u128, u128) {
    let scale = if work.is_some() { WORK_SCALE } else { 1 };
    let mut output = rows;
    let mut total_work = rows;
    let mut prev: Option<(&RelPattern, TraversalDir)> = None;
    for (idx, hop) in hops.enumerate() {
        // When the final endpoint of a multi-hop walk is already bound, the
        // closing hop is an `ExpandInto` probe against that bound node, not an
        // unconstrained fanout: charge the rows entering the probe and stop.
        if matches!(work, Some(WorkHops { hop_count, end_bound: true }) if idx + 1 == hop_count) {
            total_work = total_work.saturating_add(output);
            break;
        }
        if let Some(var_total) = step_var_length(output, hop, stats, scale) {
            output = var_total;
            total_work = total_work.saturating_add(output);
            prev = None;
            continue;
        }
        let cur_dir = TraversalDir::from_hop(hop.rel, hop.seed_is_start);
        let two_hop_scaled = prev.and_then(|(prev_rel, prev_dir)| {
            let t1 = RelTypes::of(prev_rel).single()?;
            let t2 = RelTypes::of(hop.rel).single()?;
            let cond = conditional_two_hop_fanout(
                &hop.node.labels,
                t1,
                prev_dir.flip(),
                t2,
                cur_dir,
                stats,
            )?;
            let est = scale_rate(output, cond, None);
            let clamped = directional_stats_for_labels(&hop.node.labels, t2, cur_dir, stats)
                .map_or(est, |dstats| {
                    dstats.clamp_estimate(output, est, false, scale)
                });
            Some(clamped)
        });
        output = two_hop_scaled.unwrap_or_else(|| {
            if prev.is_some() {
                scale_degree(output, hop, stats, HopRows::Paths, scale)
            } else {
                priced_degree(output, hop, stats, HopRows::Seeds, scale)
                    .or_else(|| work.and_then(|_| unlabeled_seed_rel_span(output, hop, stats)))
                    .unwrap_or(output)
            }
        });
        total_work = total_work.saturating_add(output);
        prev = Some((hop.rel, cur_dir));
    }
    (output, total_work)
}

enum EstimateWalk {
    Scaled { rows: u128, floor: u128 },
    Rank(u128),
}

/// Decompose an `Estimate` into either a scalable `(rows, floor)` pair or a
/// rank sentinel (which travels unscaled).
fn decompose_estimate(estimate: Estimate) -> EstimateWalk {
    match estimate {
        Estimate::Measured(rows) => EstimateWalk::Scaled { rows, floor: rows },
        Estimate::Scanned { rows, scan, .. } => EstimateWalk::Scaled { rows, floor: scan },
        Estimate::Rank(rows) => EstimateWalk::Rank(rows),
    }
}

fn walk_work<'a>(
    estimate: Estimate,
    hops: impl Iterator<Item = Hop<'a>>,
    work: WorkHops,
    stats: &dyn PatternStats,
) -> u128 {
    match decompose_estimate(estimate) {
        EstimateWalk::Rank(rows) => rows,
        EstimateWalk::Scaled { rows, floor } => {
            let scaled = rows.saturating_mul(WORK_SCALE);
            walk_hops(scaled, hops, Some(work), stats)
                .1
                .max(floor.saturating_mul(WORK_SCALE))
        }
    }
}

/// The walk cost of an endpoint estimate over `hops` — the ONE model
/// of which estimate kind gets which walk, read by the planner's
/// `direction_cost` (the whole pattern's hop chain) and the executor's
/// `GraphStats::estimate` (the first hop of the same chain), so the
/// per-row start selection and the plan-time orientation cannot
/// disagree on the anchor (LABS-671's insurance test ties them at the
/// executor side). A measured seed walks the degree-scaled chain; a
/// sampled `CONTAINS` seed compounds (ADR-0474): its walk cost is the
/// degree-scaled output floored at the whole-label scan — the scan is
/// paid once, before any hop, so it never rides the degree (GBL SF0.1
/// q8: the 13,750-row Forum scan floor keeps the 137-row sampled title
/// seed from undercutting Person's 1,528-row scan whose degree-scaled
/// walk lands on the same 13,750 rels). A rank sentinel carries no
/// measured label to scale — its rows travel unscaled.
pub fn walk_cost<'a>(
    estimate: Estimate,
    hops: impl Iterator<Item = Hop<'a>>,
    stats: &dyn PatternStats,
) -> u128 {
    match decompose_estimate(estimate) {
        EstimateWalk::Rank(rows) => rows,
        EstimateWalk::Scaled { rows, floor } => walk_hops(rows, hops, None, stats).0.max(floor),
    }
}

/// Named cost summary returned by the walk-scoring facades.
pub(super) struct WalkCost {
    pub(super) work: u128,
    pub(super) walked: u128,
    pub(super) uncertainty: OrderedF64,
}

/// Peak hop-degree uncertainty across the walk's chain.
fn walk_uncertainty<'a>(
    hops: impl Iterator<Item = Hop<'a>>,
    stats: &dyn PatternStats,
) -> OrderedF64 {
    let mut peak = 1.0_f64;
    for hop in hops {
        let dir = TraversalDir::from_hop(hop.rel, hop.seed_is_start);
        for rel_type in &hop.rel.types {
            if let Some(dstats) =
                directional_stats_for_labels(&hop.node.labels, rel_type, dir, stats)
            {
                peak = peak.max(dstats.uncertainty());
            }
        }
    }
    OrderedF64(peak)
}

/// Price one walk's work, walked output, and peak uncertainty.
fn score_hops<'a, I: Iterator<Item = Hop<'a>>>(
    estimate: Estimate,
    hops: impl Fn() -> I,
    work_spec: Option<WorkHops>,
    stats: &dyn PatternStats,
) -> WalkCost {
    let walked = walk_cost(estimate, hops(), stats);
    let work = match work_spec {
        None => walked,
        Some(spec) => walk_work(estimate, hops(), spec, stats),
    };
    WalkCost {
        work,
        walked,
        uncertainty: walk_uncertainty(hops(), stats),
    }
}

/// Price a hop chain under output cardinality mode (element patterns and
/// 0/1-hop compact paths).
pub(super) fn score_output_walk<'a, I: Iterator<Item = Hop<'a>>>(
    estimate: Estimate,
    hops: impl Fn() -> I,
    stats: &dyn PatternStats,
) -> WalkCost {
    score_hops(estimate, hops, None, stats)
}

/// Price a multi-hop compact chain (`hops.len() >= 2`) under cumulative work
/// mode, reading the hop count directly from the iterator's exact length.
pub(super) fn score_multi_hop_work<'a, I: ExactSizeIterator<Item = Hop<'a>>>(
    estimate: Estimate,
    hops: impl Fn() -> I,
    end_bound: bool,
    stats: &dyn PatternStats,
) -> WalkCost {
    let hop_count = hops().len();
    score_hops(
        estimate,
        hops,
        Some(WorkHops {
            hop_count,
            end_bound,
        }),
        stats,
    )
}
