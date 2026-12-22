//! The index-backed start (ADR-0486): the one derivation that decides
//! whether a MATCH's start element narrates as an index seek — the
//! operator name, the `RANGE INDEX …` details line, and the seek's own
//! count, one `Option` the subject rendering and the estimate both read
//! so the narration and the estimate gate together. LABS-1083 adds the
//! per-row keyed lookup: an equality predicate whose bound the stats
//! cannot price (a row-bound expression, `m.id = n.id`) still keys the
//! runtime funnel one bound row at a time, and narrates as
//! `NodeByLabelSeek` instead of the fused scan name that overstated it.
//! A mixed base narrates the same seeks its positive base keys: the
//! retained labels name a population the expression's residual narrows
//! per candidate (`(c:Cell&!Symbol)` keying `:Cell`), so the clause's
//! details derive the `WHERE filter` entry the WHERE form's own
//! residual gets from the start element's classification
//! ([`mixed_base`]) at the render site.
//!
//! The pick comes from the planner's order module — [`best_seek`], the
//! one equality-before-window derivation the ladder's measured level
//! itself consumes (LABS-351); this module never re-recognizes a
//! comparison conjunct or re-ranks it against the point read.

use std::collections::BTreeMap;

use relate_executor::{RangeIndexGroup, StringIndex, StringStart};
use relate_ir::{BinaryOp, DisjunctionArms, Expr, LabelScanShape, NodePattern, PathPattern};
use relate_model::identifier::parameter_reference;
use relate_names::SmallName;
use relate_planner::{best_priced_seek, where_conjuncts_of, PricedSeek, SeekPick};

use super::subject::single_scan_label;
use crate::stats::PlanStats;

/// The anchored-equality point read's operator name (ADR-0486): the Neo4j
/// vocabulary for a seek to one indexed value.
const NODE_INDEX_SEEK: &str = "NodeIndexSeek";

/// The v1 comparison window's operator name (ADR-0486): the Neo4j
/// vocabulary for a seek over an indexed range.
const NODE_INDEX_SEEK_BY_RANGE: &str = "NodeIndexSeekByRange";

/// The `CONTAINS` TEXT-index start's operator name (ADR-0902): the Neo4j
/// vocabulary for a scan of the trigram candidates of a substring.
const NODE_INDEX_CONTAINS_SCAN: &str = "NodeIndexContainsScan";

/// The `ENDS WITH` TEXT-index start's operator name (ADR-0902): the Neo4j
/// vocabulary for a scan of the candidates of a suffix.
const NODE_INDEX_ENDS_WITH_SCAN: &str = "NodeIndexEndsWithScan";

/// The per-row keyed lookup's operator name (LABS-1083): the funnel keys
/// the start element's equality predicate into the label's RANGE index
/// one bound row at a time — a seek, not the `NodeByLabelScan` the fused
/// narration overstated. `pub(super)`: the warning tests thread a
/// narrated seek through `match_warnings`' typed parameter.
pub(super) const NODE_BY_LABEL_SEEK: &str = "NodeByLabelSeek";

/// One index-backed start the plan tree narrates (ADR-0486): the seek
/// operator's name, its details line, and its own count — the
/// narration and the estimate gate together on the same `Option`, so
/// the tree never prices a narrated seek at anything but the seek's
/// count. The count is `None` for the per-row keyed lookup
/// (LABS-1083): a row-bound predicate has no pre-execution count, so
/// the estimate keeps the fused path's. `Clone`: the fused breakdown
/// (virtual plan operators) holds the seek while the clause builder
/// keeps its own for the estimate and warnings.
///
/// A mixed base's `WHERE filter` entry is derived at the render site
/// ([`mixed_base`] over the clause's start element), never carried
/// here: the flag would mirror the classification the render can ask
/// directly.
#[derive(Clone)]
pub(super) struct IndexSeek {
    /// [`NODE_INDEX_SEEK`] (the anchored-equality point read),
    /// [`NODE_INDEX_SEEK_BY_RANGE`] (the v1 comparison window), or
    /// [`NODE_BY_LABEL_SEEK`] (the per-row keyed lookup).
    pub(super) operator: &'static str,
    /// The `RANGE INDEX …` details line that leads the subject.
    pub(super) line: String,
    /// The seek's own count: the hit count for the point read, the
    /// posting-length window for the comparison — the tree's
    /// `estimated_rows` (a pre-execution, statistics-derived hint,
    /// ADR-0344 phase 3 semantics). `None` for the per-row keyed
    /// lookup, whose bound no statistics read can price.
    pub(super) rows: Option<u64>,
    /// `rows` is a complete key's modelled joint count (ADR-1012), a
    /// statistic rather than an index measurement: every estimate that
    /// reads the count stamps that provenance.
    pub(super) modelled: bool,
}

/// The index-backed start of a MATCH (ADR-0486): a single-pattern MATCH
/// whose start element — element 0 of the post-rewrite pattern, the
/// element the rewrite chose — passes `single_scan_label` with a
/// predicate a RANGE index serves: an exact label's population or a
/// mixed base's, the one derivation the funnel's keyed set shares. The
/// pick's op names the operator: the anchored-equality point read (the
/// folded property map of ADR-0024's fold, the degenerate tightest
/// window on the same index) carries `Eq` and names `NodeIndexSeek`; a
/// servable comparison conjunct's oriented op names
/// `NodeIndexSeekByRange`; when an indexed equality and an indexed
/// comparison both sit on the start element, the equality wins the
/// pick — it outranks in the ladder, an ordering [`best_seek`] owns
/// and the pick's own `op` carries. A pick the stats cannot price (no
/// countable bound) or a narration that cannot spell falls through to
/// the per-row keyed lookup ([`keyed_label_seek`], LABS-1083).
/// Everything else — multi-pattern clauses, no start element, dynamic
/// label expressions, unindexed pairs, declined counts — answers
/// `None` and keeps today's fused narration (ADR-0486's fallbacks: the
/// plan never claims a seek the funnel would decline).
pub(super) fn index_seek(
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
) -> Option<IndexSeek> {
    let [_] = patterns else {
        return None;
    };
    let node = super::subject::start_element(patterns)?;
    // The clause's own node variables: the bounds a keyed lookup cannot
    // evaluate (they bind inside this clause's walk) — threaded to the
    // keyed path's bound filter below, the one enumeration helper.
    let pattern_vars = super::subject::clause_node_variables(patterns);
    // A complete composite key leads: the funnel serves every key through
    // one probe, so the narration names the composite index before any
    // single-property pick the stats could price.
    keyed_label_seek(
        node,
        &pattern_vars,
        where_clause,
        stats,
        KeyedRank::Composite,
    )
    .or_else(|| counted_seek(node, where_clause, stats))
    .or_else(|| string_seek(node, where_clause, stats))
    .or_else(|| spatial_seek(node, where_clause, stats))
    .or_else(|| keyed_label_seek(node, &pattern_vars, where_clause, stats, KeyedRank::Any))
}

/// Whether the start element's label requirement is a mixed base — the
/// one classification arm whose scan is a superset: a positive base the
/// retained labels key and a residual the per-candidate check narrows,
/// neither the exact by-name serve nor a fold's per-arm union. The
/// seek's answer is then a superset, so the clause's details derive the
/// `WHERE filter` entry the WHERE form's own residual gets from this
/// predicate at its one render site — never a flag carried on the seek.
pub(super) fn mixed_base(node: &NodePattern) -> bool {
    matches!(node.label_scan(), LabelScanShape::Superset)
}

/// The counted start (ADR-0486): a single scan label — an exact label
/// or a mixed base's — whose pick the stats price; the ladder's own
/// pick (the winning identity the plan decorates, never a second
/// spelling of the min policy or the equality-first ranking), rendered
/// only when the narration can spell it. Everything else — no countable
/// pick, an unspellable narration — declines to the per-row keyed
/// lookup the composition above reads.
fn counted_seek(
    node: &NodePattern,
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
) -> Option<IndexSeek> {
    single_scan_label(node)?;
    let pick = best_priced_seek(node, where_conjuncts_of(where_clause), stats)?;
    seek_narration(
        node.variable.as_ref().map(|v| v.to_string()).as_deref(),
        pick,
    )
}

/// The POINT-index start (ADR-0838): a single static label and named
/// start variable whose `WHERE` conjunct is a `point.distance` /
/// `point.withinBBox` window the funnel serves from the label's POINT
/// index. The conjunct recognition and the count are the executor's, read
/// through [`PlanStats::spatial_rows`]; the tightest window across
/// conjuncts names the seek (the range pick's min policy). It follows the
/// RANGE pick: when both apply, the funnel starts at the RANGE seek.
fn spatial_seek(
    node: &NodePattern,
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
) -> Option<IndexSeek> {
    let label = single_scan_label(node)?;
    let var = node.variable.as_ref()?;
    let var_text = var.to_string();
    let label_text = label.to_string();
    where_conjuncts_of(where_clause)
        .into_iter()
        .filter_map(|conjunct| {
            let hit = stats.spatial_rows(&label_text, var, conjunct)?;
            Some((conjunct, hit))
        })
        .min_by_key(|(_, hit)| hit.rows)
        .map(|(conjunct, hit)| IndexSeek {
            operator: NODE_INDEX_SEEK_BY_RANGE,
            line: format!(
                "POINT INDEX {var_text}:{label_text}({}) WHERE {}",
                hit.property,
                relate_planner::expr_text(conjunct)
            ),
            rows: Some(hit.rows),
            modelled: false,
        })
}

/// The string-index start (ADR-0902): a single static label and named
/// start variable whose `WHERE` conjunct is a `STARTS WITH`, `CONTAINS`
/// or `ENDS WITH` the funnel serves from the label's index — `STARTS
/// WITH` from the RANGE index's ordered postings (the existing range
/// operator), the other two from the TEXT index's trigrams (two operators
/// of their own). Recognition, the index-kind gate and the count are the
/// executor's, read through [`PlanStats::string_rows`]; the smallest
/// candidate set across conjuncts names the start (the range pick's min
/// policy). It follows the RANGE pick: when both apply the funnel starts
/// at the RANGE seek the pick names.
fn string_seek(
    node: &NodePattern,
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
) -> Option<IndexSeek> {
    let label = single_scan_label(node)?;
    let var = node.variable.as_ref()?;
    let label_text = label.to_string();
    let var_text = var.to_string();
    where_conjuncts_of(where_clause)
        .into_iter()
        .filter_map(|conjunct| {
            let hit = stats.string_rows(&label_text, var, conjunct)?;
            Some((conjunct, hit))
        })
        .min_by_key(|(_, hit)| hit.rows)
        .map(|(conjunct, hit)| {
            let operator = match hit.start {
                StringStart::Prefix => NODE_INDEX_SEEK_BY_RANGE,
                StringStart::Contains => NODE_INDEX_CONTAINS_SCAN,
                StringStart::EndsWith => NODE_INDEX_ENDS_WITH_SCAN,
            };
            let kind = match hit.index {
                StringIndex::Range => "RANGE",
                StringIndex::Text => "TEXT",
            };
            IndexSeek {
                operator,
                line: format!(
                    "{kind} INDEX {var_text}:{label_text}({}) WHERE {}",
                    hit.property,
                    relate_planner::expr_text(conjunct)
                ),
                rows: Some(hit.rows),
                modelled: false,
            }
        })
}

/// Whether a keyed-seek candidate is a point/membership lookup (`=`, `IN`,
/// narrating `NodeByLabelSeek`) or a range comparison (`<`, `<=`, `>`, `>=`,
/// narrating `NodeIndexSeekByRange`).
enum KeyedSeekKind {
    Point,
    Range,
}

/// One keyed-seek candidate in priority order: every key in `keys` must be
/// served by a RANGE index on every label arm (a multi-key unit for the
/// pattern's property map; a single key for each WHERE conjunct), with
/// `keys[0]` narrated in the details line.
struct KeyedSeekCandidate {
    keys: Vec<String>,
    kind: KeyedSeekKind,
}

/// Ordered keyed-seek candidates for `keyed_label_seek`: pattern-map
/// equalities (as one all-or-nothing unit), then WHERE equality conjuncts,
/// then WHERE `IN` conjuncts, then non-constant WHERE comparison conjuncts
/// (`<`, `<=`, `>`, `>=`). Bounds that read any variable introduced by the
/// clause's own patterns are skipped, matching the runtime funnel's
/// readiness gate.
fn keyed_seek_candidates(
    node: &NodePattern,
    where_clause: Option<&Expr>,
    pattern_vars: &[SmallName],
) -> Vec<KeyedSeekCandidate> {
    let eq = super::subject::keyed_equalities(node, where_clause, pattern_vars);
    let mut out = Vec::new();
    if !eq.map_keys.is_empty() {
        out.push(KeyedSeekCandidate {
            keys: eq.map_keys,
            kind: KeyedSeekKind::Point,
        });
    }
    // The WHERE spelling of a complete key leads as one unit, the way the
    // funnel collects the conjuncts into one keyed lookup, so the details
    // line names the composite index and not the first conjunct's property.
    if relate_ir::is_complete_key(&eq.conjunct_keys) {
        out.push(KeyedSeekCandidate {
            keys: eq.conjunct_keys.clone(),
            kind: KeyedSeekKind::Point,
        });
    }
    for key in eq.conjunct_keys {
        out.push(KeyedSeekCandidate {
            keys: vec![key],
            kind: KeyedSeekKind::Point,
        });
    }
    let Some(var) = node.variable.as_ref() else {
        return out;
    };
    let mut cmp_keys = Vec::new();
    for conjunct in where_conjuncts_of(where_clause) {
        let Expr::Binary { op, left, right } = conjunct else {
            continue;
        };
        if !matches!(
            op,
            BinaryOp::In | BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte
        ) {
            continue;
        }
        let Some((key, bound, oriented_op)) =
            relate_ir::orient(|e| relate_ir::key_of(e, var), left, right, *op)
        else {
            continue;
        };
        if super::subject::bound_reads_pattern_var(bound, pattern_vars) {
            continue;
        }
        match oriented_op {
            BinaryOp::In => out.push(KeyedSeekCandidate {
                keys: vec![key.to_string()],
                kind: KeyedSeekKind::Point,
            }),
            // Statically-priceable bounds (literals and parameters) are
            // already evaluated — and possibly crossover-declined
            // (ADR-0493) — by `counted_seek`; do not re-admit them here
            // as an unpriced range seek.
            BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte
                if !bound.is_seek_const() && !matches!(bound, Expr::RuntimeValue(_)) =>
            {
                cmp_keys.push(key.to_string());
            }
            _ => {}
        }
    }
    for key in cmp_keys {
        out.push(KeyedSeekCandidate {
            keys: vec![key],
            kind: KeyedSeekKind::Range,
        });
    }
    out
}

/// Which keyed candidates a narration pass admits: any candidate, or only
/// a complete composite key (two or more distinct keys, every one served).
#[derive(Clone, Copy)]
enum KeyedRank {
    Composite,
    Any,
}

impl KeyedRank {
    fn admits(self, keys: &[String]) -> bool {
        match self {
            KeyedRank::Composite => relate_ir::is_complete_key(keys),
            KeyedRank::Any => true,
        }
    }
}

/// The per-row keyed lookup's narration (LABS-1083): the start element's
/// equality predicate on a range-indexed (label, property) pair whose
/// bound the stats cannot price — a per-row expression, `m.id = n.id` —
/// still keys the runtime funnel one bound row at a time, so the
/// operator is the seek's name, never the fused `NodeByLabelScan` that
/// overstated a scan. The label arms the funnel's keyed path serves:
/// the single scan label (an exact label's or a mixed base's), or the
/// disjunction fold's per-arm conjunctions (LABS-1083's union arm).
/// Every arm must carry the pair in the store's range indexes —
/// ADR-0486's rule, the plan never claims a seek the funnel would
/// decline; the bound itself stays the funnel's to decline at runtime
/// (a null bound, a crossover-declined window), which falls to the
/// scan without changing the narration. No rows: a per-row bound has
/// no pre-execution count, so the estimate keeps the fused path's.
fn keyed_label_seek(
    node: &NodePattern,
    pattern_vars: &[SmallName],
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
    rank: KeyedRank,
) -> Option<IndexSeek> {
    // The label arms the funnel's keyed path serves, one view shape: the
    // one classification's disjunction arms when the pattern carries
    // them (they cover the base-carrying `And([C, Or(..)])` shape too —
    // the same arm classification the executor's union serve and
    // per-arm scan read, LABS-1083's review, so the narration and the
    // funnel can never disagree about the arms), else the keyed
    // shapes' one-arm view — both read the one retained label (the
    // Exact arm's list is the whole requirement, the Superset arm's a
    // base the per-candidate check narrows), a second label or an
    // unkeyed shape declining the keyed path.
    let arms = match node.label_scan() {
        LabelScanShape::Disjunction(arms) => arms,
        LabelScanShape::Exact | LabelScanShape::Superset => {
            let [(label, _)] = node.labels.as_slice() else {
                return None;
            };
            DisjunctionArms::single(label)
        }
        LabelScanShape::All => return None,
    };
    let var = node.variable.as_ref().map(|v| v.to_string());
    // One derivation serves the accept gate and the line: a candidate is
    // admitted when every arm has indexes covering every key (the pattern
    // map's anchored equalities are one unit; each WHERE conjunct its own
    // single-key candidate), and the line names those very indexes.
    let groups = stats.range_index_groups();
    let (winner, served) = keyed_seek_candidates(node, where_clause, pattern_vars)
        .into_iter()
        .filter(|cand| rank.admits(&cand.keys))
        .find_map(|cand| {
            let served: Option<Vec<_>> = arms
                .arms()
                .map(|arm| {
                    let labels: Vec<String> = arm.map(|label| label.to_string()).collect();
                    ArmIndexes::serving(&groups, labels, &cand.keys)
                })
                .collect();
            served.map(|served| (cand, served))
        })?;
    let operator = match winner.kind {
        KeyedSeekKind::Point => NODE_BY_LABEL_SEEK,
        KeyedSeekKind::Range => NODE_INDEX_SEEK_BY_RANGE,
    };
    Some(IndexSeek {
        operator,
        line: keyed_seek_line(var.as_deref(), &served),
        rows: None,
        modelled: false,
    })
}

/// One label arm of a keyed lookup with the indexes that serve its keys.
struct ArmIndexes<'g> {
    labels: Vec<String>,
    indexes: Vec<&'g RangeIndexGroup>,
}

impl<'g> ArmIndexes<'g> {
    /// The indexes the arm's lookup on `keys` reads, `None` when `keys` is
    /// empty or some key has no index on the arm (the narration then
    /// declines: the plan never claims a seek it cannot name). Keys are
    /// taken in sorted order, so the line reads the same whichever way the
    /// predicate was spelled; each takes the index covering the most
    /// still-uncovered keys (a composite index the keys cover whole before
    /// a single-property one, ties to the narrower index, then the
    /// catalog's order).
    fn serving(
        groups: &'g [RangeIndexGroup],
        labels: Vec<String>,
        keys: &[String],
    ) -> Option<Self> {
        if keys.is_empty() {
            return None;
        }
        let mut remaining: Vec<&String> = keys.iter().collect();
        remaining.sort();
        let mut indexes: Vec<&'g RangeIndexGroup> = Vec::new();
        while let Some(&key) = remaining.first() {
            let group = groups
                .iter()
                .filter(|g| labels.contains(&g.label) && g.properties.contains(key))
                .min_by_key(|g| {
                    let covers = g
                        .properties
                        .iter()
                        .filter(|p| remaining.contains(p))
                        .count();
                    (std::cmp::Reverse(covers), g.properties.len())
                })?;
            remaining.retain(|k| !group.properties.contains(*k));
            if !indexes.iter().any(|used| std::ptr::eq(*used, group)) {
                indexes.push(group);
            }
        }
        Some(Self { labels, indexes })
    }
}

/// The keyed lookup's details line: `RANGE INDEX
/// <var>:<L1>:<L2>(<prop>[, <prop>…])` — the indexes the lookup reads per
/// arm, comma-joined for a disjunction's union — with no `WHERE` clause: the
/// bound is per-row (the statement's own `WHERE` filter, which the
/// details already name), unlike the counted seeks' spelled bounds. A
/// composite index the keys cover is one `(a, b)` target; keys served by
/// separate indexes name each, joined by `INTERSECT` (the probe reads every
/// one). An anonymous start element names no variable, the counted line's
/// way.
fn keyed_seek_line(var: Option<&str>, arms: &[ArmIndexes<'_>]) -> String {
    let targets: Vec<String> = arms
        .iter()
        .map(|arm| {
            let target = format!("{}:{}", var.unwrap_or(""), arm.labels.join(":"));
            arm.indexes
                .iter()
                .map(|index| format!("{target}({})", index.properties.join(", ")))
                .collect::<Vec<_>>()
                .join(" INTERSECT ")
        })
        .collect();
    format!("RANGE INDEX {}", targets.join(", "))
}

/// The pick's narration (ADR-0486): the operator the pick's op names,
/// the `RANGE INDEX …` details line with the bound as spelled, and
/// the pick's own count — [`index_seek`]'s half past the MATCH-shape
/// gates, everything it reads on the pick itself. Declines — `None`,
/// the fused narration — when the bound cannot spell or the op sits
/// outside the seek domain, both the [`bound_text`] decline's
/// pattern: the plan never narrates a seek it cannot name, and never
/// panics on the render.
fn seek_narration(var: Option<&str>, priced: PricedSeek<'_>) -> Option<IndexSeek> {
    let (rows, modelled) = (priced.priced_rows(), priced.is_joint());
    let pick = priced.pick;
    let SeekPick {
        label,
        prop,
        op,
        bound,
        ..
    } = pick;
    // A bound the pick counted but the line cannot spell declines the
    // narration: the live stats' counts resolve through the same
    // `seek_value` forms, so a counted bound always spells.
    let bound = bound_text(bound)?;
    // The op names both facts at once (ADR-0486): the operator — `Eq`,
    // the folded point read, seeks one indexed value; a comparison op
    // seeks the range — and the symbol the seek line spells. One match
    // owns the pair, so no second op vocabulary exists to drift out of
    // lockstep, and an op outside the seek domain declines the
    // narration — the `bound_text` decline's pattern: the recognizer
    // (`range_prop`) gates the four comparison ops and the point read's
    // fold passes `Eq`, so no pick carries another op today; should a
    // future level (the deferred `IN`, ADR-0486) ever hand one over,
    // the narration declines to the fused form instead of panicking
    // the plan render.
    let (operator, symbol) = match op {
        BinaryOp::Eq => (NODE_INDEX_SEEK, "="),
        BinaryOp::Lt => (NODE_INDEX_SEEK_BY_RANGE, "<"),
        BinaryOp::Lte => (NODE_INDEX_SEEK_BY_RANGE, "<="),
        BinaryOp::Gt => (NODE_INDEX_SEEK_BY_RANGE, ">"),
        BinaryOp::Gte => (NODE_INDEX_SEEK_BY_RANGE, ">="),
        _ => return None,
    };
    Some(IndexSeek {
        operator,
        line: seek_line(var, label, &prop, symbol, &bound),
        rows: Some(rows),
        modelled,
    })
}

/// The seek line (ADR-0486): `RANGE INDEX <var>:<Label>(<prop>) WHERE
/// <prop> <op> <bound>` — the serving index and the predicate, the bound
/// as spelled (`$param` or the literal's text; no `, cache[…]` suffix:
/// this engine has no property cache, ADR-0344's emit-nothing rule). An
/// anonymous start element names no variable: `RANGE INDEX
/// :Label(<prop>) …`.
fn seek_line(
    var: Option<&str>,
    label: &SmallName,
    prop: &SmallName,
    op: &str,
    bound: &str,
) -> String {
    let target = match var {
        Some(var) => format!("{var}:{label}"),
        None => format!(":{label}"),
    };
    format!("RANGE INDEX {target}({prop}) WHERE {prop} {op} {bound}")
}

/// The bound as the seek line spells it (ADR-0486): `$name` for a
/// parameter and the literal's Cypher text otherwise, through the one
/// canonical literal rendering (`Value::to_cypher_literal`). `None` when
/// the bound is neither: the plan never narrates a seek whose bound it
/// cannot spell — the count resolves through the same `seek_value` forms,
/// so the live stats' `Some` counts always spell. ADR-0503: plan trees
/// never render cached plans (preamble-flagged statements never hit and
/// `explain_plan` bypasses the cache), so a tree's `$name` is always the
/// parameter's canonical spelling — the shaped `$name` render, never an
/// `$__AUTO_*__` placeholder.
fn bound_text(bound: &Expr) -> Option<String> {
    match bound {
        Expr::Parameter(name) => Some(parameter_reference(name.as_str())),
        other => other
            .seek_value(&BTreeMap::new())
            .map(|value| value.to_cypher_literal()),
    }
}

#[cfg(test)]
#[path = "seek_test.rs"]
mod tests;
