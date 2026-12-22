//! The plan-warning detection at tree construction (ADR-0344, typed node
//! warnings): the MATCH-shape checks that construct the typed warnings a
//! plan node carries. The vocabulary itself — the [`PlanWarning`] enum,
//! its names, message texts, and notification projection — lives in the
//! model beside the notification vocabulary it projects into and the
//! wire parse it coordinates (LABS-461: one warning type); this module
//! is its engine-side construction site.
//!
//! [`PlanWarning::EstimationMiss`] is not detected at MATCH shape —
//! [`estimation_miss_warning`] derives it where the PROFILE metrics are
//! stamped (the same 10x policy the ratio cell's warning marker reads,
//! never a second computation).

use relate_ir::{Expr, NodePattern, PathPattern, SearchClause};
use relate_model::wire::estimation_miss;
pub use relate_model::wire::PlanWarning;
use relate_names::SmallName;

use crate::stats::PlanStats;

use super::seek::IndexSeek;

/// The `EstimationMiss` warning (typed node warnings), derived from the
/// one 10x overshoot policy ([`estimation_miss`]) the
/// ratio cell's warning marker reads — never a second computation — so
/// the warning fires exactly where the cell carries the `!`. `None`
/// where the policy does not fire or the operator carries no estimate to
/// judge.
pub(super) fn estimation_miss_warning(
    estimated: Option<u64>,
    actual: Option<u64>,
) -> Option<PlanWarning> {
    match (estimated, actual) {
        (Some(estimated), Some(actual)) if estimation_miss(estimated, actual) => {
            Some(PlanWarning::EstimationMiss)
        }
        _ => None,
    }
}

/// The warnings a `MATCH` subject carries, detected at tree construction
/// (typed node warnings): a multi-pattern `MATCH` whose patterns share no
/// join anchor, and the two scan shapes — the label-less scan
/// (`AllNodesScan`, ADR-0363) and the folded label disjunction no seek
/// serves (`LabelDisjunctionScan`, LABS-1083). The stats contract
/// ([`PlanStats`], the one every plan-tree stats read reads) supplies
/// the store's property indexes — the suggestions both scan warnings
/// name.
pub(super) fn match_warnings(
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    stats: &dyn PlanStats,
    seek: Option<&IndexSeek>,
    search: Option<&SearchClause>,
) -> Vec<PlanWarning> {
    let mut warnings = Vec::new();
    if !relate_ir::patterns_share_an_anchor(patterns) {
        warnings.push(PlanWarning::CartesianProduct);
    }
    // The scan warnings: the same subject shape the operator naming
    // derives (`lone_node_of`), never a second shape derivation — the
    // clause's own variables and the narrated seek threaded through, so
    // a bound the keyed lookup could never evaluate never drives the
    // suggestion, and a seek the plan narrates suppresses the scan
    // warning it would contradict.
    if let Some(node) = super::subject::lone_node_of(patterns) {
        let pattern_vars = super::subject::clause_node_variables(patterns);
        if let Some(warning) = scan_warning(node, where_clause, &pattern_vars, stats, seek, search)
        {
            warnings.push(warning);
        }
    }
    warnings
}

/// The lone-node scan's typed warning (ADR-0363; LABS-1083's fix): the
/// scan shape selects the warning from one fact — never a shared
/// payload over two shapes. The label-less scan (`MATCH (n)`) keeps
/// ADR-0363's `AllNodesScan`, the suggestion naming the first property
/// index the store carries, in the catalog's own listing order. The
/// folded label disjunction — `MATCH (p) WHERE p:Model OR p:Source`
/// after the rewrite: no conjunction labels, the `Or` in the label
/// expression, no seek serving it — carries its own
/// `LabelDisjunctionScan` (the scan answers per disjunct label, never
/// every node): the suggestion names the predicate's own per-disjunct
/// `:Label(property)` pairs, never an unrelated store index the
/// predicate never mentions. `None` otherwise: a labeled node, a
/// disjunction a seek serves (no scan to warn about), a map that
/// exists but names no eligible key (a `$param` whole map, a
/// disqualified bound — nothing to suggest, never an every-node claim),
/// or a `SEARCH` clause binding the scan's variable (the scan starts
/// from the index, REL8-2999),
/// or a label shape beyond the plain `Or` of single labels. The bare
/// `Or` with nothing keyed warns `AllNodesScan` — the every-node shape
/// the naming's own derivation answers.
fn scan_warning(
    node: &NodePattern,
    where_clause: Option<&Expr>,
    pattern_vars: &[SmallName],
    stats: &dyn PlanStats,
    seek: Option<&IndexSeek>,
    search: Option<&SearchClause>,
) -> Option<PlanWarning> {
    // A SEARCH clause binding the scan's variable drives the scan from
    // its index (the plan's `start: index-N`): no every-node scan to
    // warn about, whatever the label shape (REL8-2999).
    if search.is_some_and(|search| Some(&search.binding_var) == node.variable.as_ref()) {
        return None;
    }
    // The `AllNodesScan` gate both every-node shapes below read: whether
    // the store carries any property index. The warning names no index.
    let all_nodes_scan = || {
        stats
            .has_property_index()
            .then_some(PlanWarning::AllNodesScan)
    };
    // The classic label-less scan, whatever predicates filter it — the
    // naming's derivation's own half, read here (ADR-0363).
    if super::subject::is_label_less(node) {
        return all_nodes_scan();
    }
    if seek.is_some() {
        return None;
    }
    // The fold's plain-`Or` shape: every arm a single label — an empty
    // shared base (a base-carrying shape keeps its labels and its
    // `NodeByLabelScan` narration, which names them). The warning's
    // WHERE-aware refinement over the where-blind naming: a keyed
    // equality — the pattern map's or a WHERE conjunct's — selects the
    // disjunction suggestion instead of the every-node warning.
    let arms = node.static_disjunction_arms()?;
    if !arms.base().is_empty() {
        return None;
    }
    let keys = super::subject::keyed_equalities(node, where_clause, pattern_vars);
    // A map that exists but names no eligible key (a `$param` whole
    // map, or every bound disqualified by the keyed recognition) keys
    // nothing the suggestion can name — stay silent rather than claim
    // or suggest (LABS-1083 review).
    if !super::subject::map_keys_nothing(node) && keys.map_keys.is_empty() {
        return None;
    }
    // The predicate's own filtered property: the first equality-filtered
    // key — the pair each disjunct label would want indexed. With
    // nothing keyed (no map, no eligible conjunct — the silent gate
    // above passed the map-present shapes), the scan answers every
    // node: the naming's own where-blind shape for the bare `Or`, the
    // same `AllNodesScan` warning the classic scan reads.
    let key = match keys.map_keys.iter().chain(&keys.conjunct_keys).next() {
        Some(key) => key.clone(),
        None => return all_nodes_scan(),
    };
    let indexes = arms
        .disjuncts()
        .iter()
        .map(|label| relate_catalog::index_schema_text(&label.to_string(), &key))
        .collect::<Vec<_>>()
        .join(", ");
    Some(PlanWarning::LabelDisjunctionScan { indexes })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_ir::{BinaryOp, Expr, NodePattern};

    use super::super::fixtures::{comparison, or_node, seeking};
    use super::*;

    /// A lone-node pattern — the scan shape.
    fn lone(node: NodePattern) -> PathPattern {
        PathPattern {
            variable: None,
            subpath_variable: None,
            length_variable: None,
            elements: Vec::new(),
            nodes: vec![node],
            rels: Vec::new(),
            where_clause: None,
            mode: None,
            selector: None,
            is_shortest_path_function: false,
        }
    }

    /// LABS-1083: the folded label disjunction that no seek serves warns
    /// with the predicate's own `:Label(property)` pairs — the
    /// disjunct labels times the equality-filtered property — never an
    /// unrelated store index. A seek that serves the union suppresses
    /// the warning (no scan to warn about), and a disjunction with no
    /// equality predicate names nothing (there is no pair to suggest).
    #[test]
    fn the_folded_disjunction_scan_names_the_predicates_own_pairs() {
        let stats = seeking(&[("Model", 4), ("Source", 6)], &[], &[], BTreeMap::new());
        let patterns = [lone(or_node(Some("p"), &["Model", "Source"]))];
        let where_eq = comparison("p", "id", BinaryOp::Eq, Expr::Int(7));
        assert_eq!(
            match_warnings(&patterns, Some(&where_eq), &stats, None, None),
            vec![PlanWarning::LabelDisjunctionScan {
                indexes: ":Model(id), :Source(id)".to_string()
            }]
        );
        // The pattern-map spelling of the same predicate suggests the
        // same pairs.
        let mut mapped = or_node(Some("p"), &["Model", "Source"]);
        mapped.properties = Some(Expr::Map(vec![("id".to_string(), Expr::Int(7))]));
        assert_eq!(
            match_warnings(&[lone(mapped)], None, &stats, None, None),
            vec![PlanWarning::LabelDisjunctionScan {
                indexes: ":Model(id), :Source(id)".to_string()
            }]
        );
        // A narrated seek suppresses the scan warning (no scan to warn
        // about) — the same `Option` the clause node threads.
        let served = stats.clone().indexed(&[("Model", "id"), ("Source", "id")]);
        let narrated = super::super::seek::IndexSeek {
            operator: super::super::seek::NODE_BY_LABEL_SEEK,
            line: String::new(),
            rows: None,
            modelled: false,
        };
        assert!(
            match_warnings(&patterns, Some(&where_eq), &served, Some(&narrated), None).is_empty()
        );
        // No equality predicate: no pair to suggest.
        assert!(match_warnings(&patterns, None, &stats, None, None).is_empty());
    }

    /// REL8-2999: a `SEARCH` clause binding the scan's variable drives
    /// the scan from its index — no `AllNodesScan` on the label-less
    /// shape it serves. (The binding comparison is defence only:
    /// `relate-front`'s `InvalidSearchVariableReference` rule means the
    /// lone-node scan's SEARCH always binds its variable.)
    #[test]
    fn a_search_driven_scan_warns_no_all_nodes_scan() {
        let search = SearchClause {
            binding_var: SmallName::from_name("n"),
            spec: relate_ir::SearchSpec::Index(Box::new(relate_ir::SearchIndexSpec {
                kind: relate_ir::SearchKind::Fulltext,
                index_name: "names".to_string(),
                for_expr: Expr::String("delta".to_string()),
                analyzer: None,
                filters: Vec::new(),
                offset_expr: None,
                limit_expr: Expr::Int(5),
            })),
            score_var: None,
            post_where: None,
        };
        let stats = seeking(&[("Person", 3)], &[], &[], BTreeMap::new()).with_property_index();
        let patterns = [lone(super::super::fixtures::node(Some("n"), &[]))];
        // The label-less scan with no SEARCH warns (the store carries a
        // property index to suggest).
        assert_eq!(
            match_warnings(&patterns, None, &stats, None, None),
            vec![PlanWarning::AllNodesScan]
        );
        // SEARCH binding the scan's variable: index-driven, no warning.
        assert!(match_warnings(&patterns, None, &stats, None, Some(&search)).is_empty());
    }
}
