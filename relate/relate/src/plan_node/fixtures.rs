//! Shared plan-node test fixtures: the pattern builders the plan_node
//! submodules' tests build their subjects from — one spelling of the
//! bare `NodePattern` (and its companions), never a per-module copy —
//! plus the seek-capable stats stub ADR-0486's derivation tests read.

use relate_names::RelTypeId;
use std::collections::BTreeMap;

use relate_ir::{BinaryOp, Expr, LabelExpr, NodePattern, PathPattern, RelPattern};
use relate_names::{NamedToken, PropKeyId, SmallName};
use relate_planner::PatternStats;
use relate_test_support::fold_shapes::{and_beside, or_expr};

use crate::stats::PlanStats;

/// The fold-shape builders shared with the executor's candidate-funnel
/// suite — one spelling, re-exported for the plan-node submodules.
pub(super) use relate_test_support::fold_shapes::{comparison, or_node};

/// A bare node pattern with the given variable and labels.
pub(super) fn node(variable: Option<&str>, labels: &[&str]) -> NodePattern {
    NodePattern {
        variable: variable.map(SmallName::from_name),
        labels: labels
            .iter()
            .map(|s| (SmallName::from_name(s), Default::default()))
            .collect(),
        label_expr: None,
        properties: None,
        prop_keys: Vec::new(),
        where_clause: None,
        force_scan: false,
    }
}

/// The mixed-base node shape: the retained list keys a positive
/// required base and the expression keeps a residual the per-candidate
/// check narrows — what `MATCH (c:Cell&!Symbol)` carries once the
/// lowering populates the base.
pub(super) fn mixed_node(variable: Option<&str>, base: &str, negated: &str) -> NodePattern {
    let mut pattern = node(variable, &[base]);
    // `And([base, Not(negated)])` — the shared [`and_beside`] spine
    // with the base the single retained label.
    pattern.label_expr = Some(and_beside(
        &[base],
        LabelExpr::Not(Box::new(LabelExpr::Label(SmallName::from_name(negated)))),
    ));
    pattern
}

/// The fold's base-carrying shape (LABS-1083): `And([C, Or([A, B])])`
/// with the base retained — the `:C` population the scan and a counted
/// seek key on, the arms serving the union.
pub(super) fn fold_base_node(
    variable: Option<&str>,
    base: &str,
    disjuncts: &[&str],
) -> NodePattern {
    let mut pattern = node(variable, &[base]);
    // `And([base, Or(disjuncts)])` — the shared [`and_beside`] spine
    // with the base the single retained label.
    pattern.label_expr = Some(and_beside(&[base], or_expr(disjuncts)));
    pattern
}

/// A node pattern with a folded property map — ADR-0024's fold shape,
/// the anchored-equality payload the point read narrates (ADR-0486).
pub(super) fn predicated(
    variable: Option<&str>,
    label: &str,
    prop: &str,
    value: Expr,
) -> NodePattern {
    let mut pattern = node(variable, &[label]);
    pattern.properties = Some(Expr::Map(vec![(prop.to_string(), value)]));
    pattern
}

/// The per-row bound of a keyed lookup (LABS-1083): `var.prop` as an
/// expression — the shape the funnel keys one bound row at a time, and
/// the one the stats cannot price.
pub(super) fn row_bound(var: &str, prop: &str) -> Expr {
    Expr::property(
        Expr::Variable(SmallName::from_name(var)),
        SmallName::from_name(prop),
    )
}

/// One rel pattern with the given types and quantification.
pub(super) fn rel(types: &[&str], quantification: relate_ir::RelQuantification) -> RelPattern {
    RelPattern {
        types: types
            .iter()
            .map(|s| (SmallName::from_name(s), Default::default()))
            .collect(),
        quantification,
        ..RelPattern::anonymous()
    }
}

/// A compact alternating pattern: nodes then rels between them.
pub(super) fn compact(nodes: Vec<NodePattern>, rels: Vec<RelPattern>) -> PathPattern {
    PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        elements: Vec::new(),
        nodes,
        rels,
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    }
}

/// A seek-capable stats stub (ADR-0486's derivation tests): the label
/// counts, the equality hit counts, the range window counts, and the
/// range-indexed (label, property) pairs (LABS-1083's keyed-lookup
/// narration), answered from tables. The indexed lookups model the live
/// stats' bound resolution — `seek_value` through the stub's parameters —
/// so a bound that does not resolve stays uncounted exactly the way the
/// real index layer declines it.
#[derive(Clone)]
pub(super) struct Seeking {
    labels: Vec<(&'static str, u64)>,
    equalities: Vec<(&'static str, &'static str, u64)>,
    ranges: Vec<(&'static str, &'static str, u64)>,
    indexed: Vec<(&'static str, &'static str)>,
    /// The composite RANGE indexes `(label, ordered properties)`, each one
    /// group the keyed-lookup narration reads whole.
    composite: Vec<(&'static str, Vec<&'static str>)>,
    /// The POINT-indexed `(label, property, window rows)` the spatial
    /// stub answers for any function-call conjunct (ADR-0838).
    spatial: Vec<(&'static str, &'static str, u64)>,
    /// The string-indexed `(label, property, start, rows)` the string
    /// stub answers: a `STARTS WITH` / `CONTAINS` / `ENDS WITH` conjunct
    /// on the property prices at `rows` only when its predicate matches
    /// the entry's kind (the live recognizer's index-kind gate).
    strings: Vec<StringEntry>,
    property_indexed: bool,
    /// The per-key value statistics the grouping estimates read (REL8-2250).
    keys: Vec<(&'static str, &'static str, (u64, u64))>,
    params: BTreeMap<String, crate::Value>,
}

/// Named per-key statistic entry for [`Seeking::with_key_stats`], preventing
/// positional `(count, distinct)` transposition.
#[derive(Clone, Copy)]
pub(super) struct KeyStatSpec {
    pub(super) label: &'static str,
    pub(super) property: &'static str,
    pub(super) count: u64,
    pub(super) distinct: u64,
}

/// One string-indexed start the stub prices: label, property, predicate,
/// serving index kind, candidate count.
pub(super) type StringEntry = (
    &'static str,
    &'static str,
    relate_executor::StringStart,
    relate_executor::StringIndex,
    u64,
);

/// The one construction of the [`Seeking`] stub.
pub(super) fn seeking(
    labels: &[(&'static str, u64)],
    equalities: &[(&'static str, &'static str, u64)],
    ranges: &[(&'static str, &'static str, u64)],
    params: BTreeMap<String, crate::Value>,
) -> Seeking {
    Seeking {
        labels: labels.to_vec(),
        equalities: equalities.to_vec(),
        ranges: ranges.to_vec(),
        indexed: Vec::new(),
        composite: Vec::new(),
        spatial: Vec::new(),
        strings: Vec::new(),
        property_indexed: false,
        keys: Vec::new(),
        params,
    }
}

impl Seeking {
    /// The range-indexed (label, property) pairs the keyed-lookup
    /// narration reads (LABS-1083) — the store's typed index facts.
    pub(super) fn indexed(mut self, pairs: &[(&'static str, &'static str)]) -> Self {
        self.indexed = pairs.to_vec();
        self
    }

    /// One composite RANGE index on `label` over `properties`, in order.
    pub(super) fn indexed_composite(
        mut self,
        label: &'static str,
        properties: &[&'static str],
    ) -> Self {
        self.composite.push((label, properties.to_vec()));
        self
    }

    /// The per-key value statistics the grouping estimates read.
    pub(super) fn with_key_stats(mut self, keys: &[KeyStatSpec]) -> Self {
        self.keys = keys
            .iter()
            .map(|k| (k.label, k.property, (k.count, k.distinct)))
            .collect();
        self
    }

    /// The POINT-indexed windows the spatial stub prices (ADR-0838).
    pub(super) fn with_spatial(mut self, windows: &[(&'static str, &'static str, u64)]) -> Self {
        self.spatial = windows.to_vec();
        self
    }

    /// The string-indexed starts the string stub prices.
    pub(super) fn with_strings(mut self, starts: &[StringEntry]) -> Self {
        self.strings = starts.to_vec();
        self
    }

    /// Whether the stub's store carries a property index — the
    /// `AllNodesScan` gate (REL8-2999's SEARCH-driven scan test).
    pub(super) fn with_property_index(mut self) -> Self {
        self.property_indexed = true;
        self
    }
}

impl PlanStats for Seeking {
    fn has_property_index(&self) -> bool {
        self.property_indexed
    }
    fn spatial_rows(
        &self,
        label: &str,
        _: &SmallName,
        conjunct: &Expr,
    ) -> Option<relate_executor::SpatialRows> {
        // The live recognizer's shapes only: a two-argument distance or
        // a three-argument bounding box.
        let Expr::Function { name, args, .. } = conjunct else {
            return None;
        };
        let window = name.with_str(|n| {
            (n.eq_ignore_ascii_case("point.distance") && args.len() == 2)
                || (n.eq_ignore_ascii_case("point.withinbbox") && args.len() == 3)
        });
        if !window {
            return None;
        }
        self.spatial
            .iter()
            .find(|(l, _, _)| *l == label)
            .map(|(_, property, rows)| relate_executor::SpatialRows {
                property: (*property).to_string(),
                rows: *rows,
            })
    }
    fn string_rows(
        &self,
        label: &str,
        var: &SmallName,
        conjunct: &Expr,
    ) -> Option<relate_executor::StringRows> {
        use relate_executor::StringStart;
        // The live recognizer's shape: the variable's property on the
        // left, a string literal or parameter on the right.
        let Expr::Binary { op, left, right } = conjunct else {
            return None;
        };
        let start = match op {
            relate_ir::BinaryOp::StartsWith => StringStart::Prefix,
            relate_ir::BinaryOp::Contains => StringStart::Contains,
            relate_ir::BinaryOp::EndsWith => StringStart::EndsWith,
            _ => return None,
        };
        let (v, key) = relate_ir::var_prop(left)?;
        if v != var {
            return None;
        }
        right.seek_value(&self.params)?.as_string()?;
        self.strings
            .iter()
            .find(|(l, p, kind, _, _)| *l == label && key.with_str(|k| k == *p) && *kind == start)
            .map(
                |(_, property, kind, index, rows)| relate_executor::StringRows {
                    property: (*property).to_string(),
                    start: *kind,
                    index: *index,
                    rows: *rows,
                },
            )
    }
    fn range_index_groups(&self) -> Vec<relate_executor::RangeIndexGroup> {
        let singles = self
            .indexed
            .iter()
            .map(|(label, property)| (*label, vec![*property]));
        singles
            .chain(self.composite.iter().cloned())
            .map(|(label, properties)| relate_executor::RangeIndexGroup::new(label, properties))
            .collect()
    }
}

/// The one `(label, property)` → value table lookup the equality, range, and
/// key-stats stubs share — never a second spelling of the lookup policy.
fn pair_lookup<T: Copy>(
    table: &[(&'static str, &'static str, T)],
    label: &str,
    property: &str,
) -> Option<T> {
    table
        .iter()
        .find(|(l, p, _)| *l == label && *p == property)
        .map(|(_, _, val)| *val)
}

/// The one `name` → rows lookup the label-count stubs share.
pub(super) fn rows_of(table: &[(&'static str, u64)], key: &SmallName) -> Option<u64> {
    table
        .iter()
        .find(|(name, _)| key == *name)
        .map(|(_, rows)| *rows)
}

impl PatternStats for Seeking {
    // The fixture tables are (&str, &str, u64) literals; the name-domain
    // parameters probe them through the text bridge.
    fn label_rows(&self, (label, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        rows_of(&self.labels, label)
    }
    fn equality_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        value: &Expr,
    ) -> Option<u64> {
        value.seek_value(&self.params)?;
        label.with_str(|l| property.0.with_str(|p| pair_lookup(&self.equalities, l, p)))
    }
    fn range_rows(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
        _: BinaryOp,
        bound: &Expr,
    ) -> Option<u64> {
        bound.seek_value(&self.params)?;
        label.with_str(|l| property.0.with_str(|p| pair_lookup(&self.ranges, l, p)))
    }
    fn contains_rows(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        _: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<relate_planner::ContainsCount> {
        None
    }
    fn rel_type_rows(&self, _: &NamedToken<RelTypeId>) -> Option<u64> {
        None
    }
    fn key_stats(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        (property, _): &NamedToken<PropKeyId>,
    ) -> Option<std::sync::Arc<relate_planner::KeyStats>> {
        let (count, distinct) =
            label.with_str(|l| property.with_str(|p| pair_lookup(&self.keys, l, p)))?;
        Some(std::sync::Arc::new(relate_planner::KeyStats {
            provenance: relate_planner::Provenance::Sketched,
            count,
            declined: 0,
            distinct,
            min: None,
            max: None,
            numeric_count: 0,
            int_sum: 0,
            float_sum: 0.0,
            heavy: Vec::new(),
        }))
    }
}
