//! Retained logical size of a compiled statement and a plan-cache entry.
//!
//! The walk charges every clause and expression the IR walker visits, plus
//! the string payloads those nodes own. `Value::logical_bytes` covers
//! extracted literals. Sizes round up to the workspace quantum at the
//! reservation, not here.

use std::cell::Cell;

use relate_core::str_logical_bytes;
use relate_ir::{
    walk_pattern_payloads, walk_query, Clause, Expr, MapProjectionItem, PathPattern,
    PatternPayload, Query,
};
use relate_names::{LabelId, PropKeyId, RelTypeId, SmallName, Token};
use relate_planner::LogicalPlan;

use crate::plan_cache::Extracted;
use crate::plan_footprint::{PlanFootprint, SeekRecord};

/// Heap overhead charged for one visited clause or expression node.
const NODE_BYTES: u64 = 64;

/// Logical bytes of one cache entry: template, resolved hop-bound parameters,
/// lowered query, plan, optional physical plan (ADR-0914), raw text, extracted
/// literals (values and authored spellings), and the plan's token footprint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn entry_bytes(
    template: &str,
    hop_bounds: &[relate_parser::parser::ResolvedHopParam],
    query: &Query,
    plan: &LogicalPlan,
    physical: Option<&relate_executor::PhysicalPlan>,
    text: &str,
    extracted: &[Extracted],
    footprint: &PlanFootprint,
) -> u64 {
    str_logical_bytes(template)
        .saturating_add(hop_bounds_bytes(hop_bounds))
        .saturating_add(query_bytes(query))
        .saturating_add(plan_bytes(plan))
        .saturating_add(physical.map_or(0, |p| p.estimated_bytes() as u64))
        .saturating_add(str_logical_bytes(text))
        .saturating_add(extracted_bytes(extracted))
        .saturating_add(footprint_bytes(footprint))
}

/// Logical bytes of a cache entry's resolved variable-length hop bounds.
fn hop_bounds_bytes(bounds: &[relate_parser::parser::ResolvedHopParam]) -> u64 {
    bounds.iter().fold(0u64, |total, bound| {
        total
            .saturating_add(str_logical_bytes(&bound.name))
            .saturating_add(std::mem::size_of::<u32>() as u64)
    })
}

/// Logical bytes of the alias-rewrite record (the authored spellings the
/// lowering preserved, one per call site): the record's own stride plus
/// each name's text. Charged wherever a copy is retained — a cache
/// entry's lowered query and its compiled plan each hold one.
fn alias_calls_bytes(calls: &[relate_names::FunctionName]) -> u64 {
    calls.iter().fold(0u64, |total, name| {
        total
            .saturating_add(std::mem::size_of::<relate_names::FunctionName>() as u64)
            .saturating_add(name.with_str(str_logical_bytes))
    })
}

/// Logical bytes of the raw record's extracted literals (ADR-0718): the
/// sum of each literal's own charge — the stored naming input is never
/// free.
fn extracted_bytes(extracted: &[Extracted]) -> u64 {
    extracted.iter().fold(0u64, |total, literal| {
        total.saturating_add(literal.logical_bytes())
    })
}

impl Extracted {
    /// What one literal charges: its value under the placeholder name (the
    /// effective-parameter key), plus its authored spelling (the placeholder
    /// again and the source text). The placeholder is charged on both sides
    /// because the entry's cost has always counted the parameter key and
    /// the spelling record separately; the charge is kept exactly so the
    /// pool accounting does not move. A field added to the record is added
    /// here, in the one place that prices it.
    fn logical_bytes(&self) -> u64 {
        let placeholder = str_logical_bytes(self.placeholder());
        placeholder
            .saturating_add(self.value.logical_bytes())
            .saturating_add(placeholder)
            .saturating_add(str_logical_bytes(&self.spelling.authored))
    }
}

/// Logical bytes of a plan's token footprint (ADR-0687): the property-key
/// ids and the counted label and relationship-type entries beside them,
/// plus each recorded seek's own record and bound expression.
fn footprint_bytes(footprint: &PlanFootprint) -> u64 {
    // Each list is charged at its own element type (ADR-0900 decision 2): a
    // kind may narrow without silently over-charging the other two.
    let counted = (footprint.labels.len() as u64)
        .saturating_mul(std::mem::size_of::<(LabelId, Option<u64>)>() as u64)
        .saturating_add(
            (footprint.rel_types.len() as u64)
                .saturating_mul(std::mem::size_of::<(RelTypeId, Option<u64>)>() as u64),
        );
    (footprint.prop_keys.len() as u64)
        .saturating_mul(std::mem::size_of::<PropKeyId>() as u64)
        .saturating_add(counted)
        .saturating_add(
            footprint
                .seeks
                .iter()
                .fold(0u64, |total, seek| total.saturating_add(seek_bytes(seek))),
        )
}

/// One seek record's logical bytes: the record itself, its bound
/// expression's node, and that expression's own payload.
fn seek_bytes(seek: &SeekRecord) -> u64 {
    (std::mem::size_of::<SeekRecord>() as u64)
        .saturating_add(NODE_BYTES)
        .saturating_add(expr_payload(&seek.bound))
}

/// Logical bytes of the plan an original compile keeps while it runs.
/// Every clause, expression and VALUE-definition binding the plan's full
/// descent ([`relate_planner::walk_plan`]) visits is charged through the
/// one [`charge_clause`]/[`charge_expr`]/[`charge_binding`] policy — the
/// nested bodies' VALUE bindings included, exactly as their expressions
/// always were.
pub(crate) fn plan_bytes(plan: &LogicalPlan) -> u64 {
    let bytes = Cell::new(NODE_BYTES);
    relate_planner::walk_plan(
        plan,
        &mut |clause| charge_clause(&bytes, clause),
        &mut |expr| charge_expr(&bytes, expr),
        &mut |name| charge_binding(&bytes, name),
    );
    // The alias-rewrite record the plan carries beside its clauses: the
    // clause walk never visits it, so it is priced here.
    bytes
        .get()
        .saturating_add(alias_calls_bytes(&plan.authored_alias_calls))
}

/// Logical bytes of the lowered query an entry keeps — the same charge
/// [`plan_bytes`] makes of the plan, over [`walk_query`]'s descent of the
/// query (the two walks' VALUE coverage is the same one, so neither fold
/// keeps a second stage loop).
fn query_bytes(query: &Query) -> u64 {
    let bytes = Cell::new(NODE_BYTES);
    walk_query(
        query,
        &mut |clause| charge_clause(&bytes, clause),
        &mut |expr| charge_expr(&bytes, expr),
        &mut |name| charge_binding(&bytes, name),
    );
    // The statement's own alias-rewrite record, beside the walked
    // clauses: priced like the plan's lifted copy prices its own.
    bytes
        .get()
        .saturating_add(alias_calls_bytes(&query.authored_alias_calls))
}

/// The one per-item charge both retained-size folds hand their walk:
/// [`NODE_BYTES`] plus the clause's payload — never a second fold.
fn charge_clause(bytes: &Cell<u64>, clause: &Clause) {
    add(bytes, NODE_BYTES.saturating_add(clause_payload(clause)));
}

/// [`charge_clause`]'s expression twin.
fn charge_expr(bytes: &Cell<u64>, expr: &Expr) {
    add(bytes, NODE_BYTES.saturating_add(expr_payload(expr)));
}

/// [`charge_clause`]'s VALUE-binding twin: a binding is one retained node
/// plus its name.
fn charge_binding(bytes: &Cell<u64>, name: &SmallName) {
    add(bytes, NODE_BYTES.saturating_add(name_bytes(name)));
}

fn add(bytes: &Cell<u64>, more: u64) {
    bytes.set(bytes.get().saturating_add(more));
}

fn name_bytes(name: &SmallName) -> u64 {
    name.with_str(str_logical_bytes)
}

fn clause_payload(clause: &Clause) -> u64 {
    match clause {
        Clause::Call { name, .. } => name_bytes(name),
        Clause::Unwind { alias, .. }
        | Clause::Foreach {
            variable: alias, ..
        } => name_bytes(alias),
        Clause::With { items, .. } | Clause::Return { items, .. } => {
            items.iter().fold(0u64, |total, item| {
                total
                    .saturating_add(item.alias.as_ref().map(name_bytes).unwrap_or(0))
                    .saturating_add(
                        item.source_text
                            .as_deref()
                            .map(str_logical_bytes)
                            .unwrap_or(0),
                    )
            })
        }
        Clause::CreateIndex {
            name,
            label,
            property,
            ..
        } => name
            .as_deref()
            .map(str_logical_bytes)
            .unwrap_or(0)
            .saturating_add(name_bytes(label))
            .saturating_add(name_bytes(property)),
        Clause::DropIndex { target, .. } => match target {
            relate_ir::DropIndexTarget::Name(name) => str_logical_bytes(name),
            relate_ir::DropIndexTarget::Schema { label, property } => {
                name_bytes(label).saturating_add(name_bytes(property))
            }
        },
        Clause::LoadCsv {
            variable,
            field_terminator,
            ..
        } => name_bytes(variable).saturating_add(
            field_terminator
                .as_deref()
                .map(str_logical_bytes)
                .unwrap_or(0),
        ),
        Clause::Match { patterns, .. } => tokens_bytes(patterns),
        Clause::Catalog(_)
        | Clause::Create { .. }
        | Clause::Merge { .. }
        | Clause::Delete { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::ShowIndexes
        | Clause::Finish
        | Clause::CallSubquery { .. }
        | Clause::Conditional { .. }
        | Clause::Use { .. } => 0,
    }
}

/// Bytes of the tokens a pattern list carries beside its names (ADR-0541),
/// counted once per pattern from the authoritative view: the same
/// compact-versus-elements selection the IR's payload walk applies to names.
fn tokens_bytes(patterns: &[PathPattern]) -> u64 {
    let mut entries = 0u64;
    for path in patterns {
        walk_pattern_payloads(path, &mut |payload| match payload {
            PatternPayload::Node(node) => {
                entries += (node.labels.len() + node.prop_keys.len()) as u64
            }
            PatternPayload::Relationship(rel) => {
                entries += (rel.types.len() + rel.prop_keys.len()) as u64
            }
            PatternPayload::Quantified(_) => {}
        });
    }
    entries.saturating_mul(std::mem::size_of::<Token<PropKeyId>>() as u64)
}

fn expr_payload(expr: &Expr) -> u64 {
    match expr {
        Expr::String(text) | Expr::Parameter(text) => str_logical_bytes(text),
        Expr::RuntimeValue(value) => value.logical_bytes(),
        Expr::Property { key, .. } => {
            name_bytes(key).saturating_add(std::mem::size_of::<Token<PropKeyId>>() as u64)
        }
        Expr::Variable(name)
        | Expr::ListComp { ident: name, .. }
        | Expr::Quantifier { ident: name, .. } => name_bytes(name),
        Expr::Function { name, .. } => name.with_str(str_logical_bytes),
        Expr::MapComp {
            key_ident,
            value_ident,
            ..
        } => key_ident
            .as_ref()
            .map(name_bytes)
            .unwrap_or(0)
            .saturating_add(name_bytes(value_ident)),
        Expr::Reduce {
            accumulator, ident, ..
        }
        | Expr::AllReduce {
            accumulator, ident, ..
        } => name_bytes(accumulator).saturating_add(name_bytes(ident)),
        Expr::IsNormalized { form, .. } => form.as_deref().map(str_logical_bytes).unwrap_or(0),
        Expr::Map(entries) => entries.iter().fold(0u64, |total, (key, _)| {
            total.saturating_add(str_logical_bytes(key))
        }),
        Expr::MapProjection { items, .. } => items.iter().fold(0u64, |total, item| {
            let name = match item {
                MapProjectionItem::KeyValue { key, .. }
                | MapProjectionItem::Property { key }
                | MapProjectionItem::Variable { name: key } => Some(key),
                MapProjectionItem::AllProperties => None,
            };
            total.saturating_add(name.map(name_bytes).unwrap_or(0))
        }),
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Star
        | Expr::DynamicProperty { .. }
        | Expr::LabelPredicate { .. }
        | Expr::List(_)
        | Expr::PathConstruct { .. }
        | Expr::Unary { .. }
        | Expr::Binary { .. }
        | Expr::CountStar
        | Expr::CaseOperand
        | Expr::Case { .. }
        | Expr::Subscript { .. }
        | Expr::Slice { .. }
        | Expr::IsType { .. }
        | Expr::ChronoCompare { .. }
        | Expr::DistanceMetric(_)
        | Expr::PatternPred { .. }
        | Expr::ShortestPath { .. }
        | Expr::ExistsSubquery { .. }
        | Expr::CountSubquery { .. }
        | Expr::CollectSubquery { .. } => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns_of(cypher: &str) -> Vec<PathPattern> {
        let query = relate_front::parse_and_lower(cypher).unwrap();
        let Clause::Match { patterns, .. } = &query.parts[0].clauses[0] else {
            panic!("expected MATCH first");
        };
        patterns.clone()
    }

    /// Each pattern is charged once, from its authoritative view: the
    /// compact `nodes`/`rels` for a plain pattern, the `elements` for a
    /// quantified (GPM) one.
    #[test]
    fn tokens_are_counted_once_per_pattern_in_either_view() {
        let entry = std::mem::size_of::<Token<PropKeyId>>() as u64;
        let compact = patterns_of("MATCH (n:Person)-[:KNOWS]->(m:Person) RETURN m");
        assert!(!compact[0].needs_gpm());
        assert_eq!(tokens_bytes(&compact), 3 * entry);

        let gpm = patterns_of("MATCH (n:Person) ((a)-[:KNOWS]->(b:Person)){1,2} (m) RETURN m");
        assert!(gpm[0].needs_gpm());
        assert_eq!(tokens_bytes(&gpm), 3 * entry);
    }

    /// Property-key tokens of node and relationship patterns are charged
    /// beside the label and type tokens.
    #[test]
    fn pattern_prop_key_tokens_are_counted() {
        let entry = std::mem::size_of::<Token<PropKeyId>>() as u64;
        // Lowering mints no key tokens (planning resolves them), so the
        // entries are stamped here as resolution would leave them.
        let mut patterns =
            patterns_of("MATCH (n:Person {name: 'a', age: 1})-[:KNOWS {w: 1}]->(m) RETURN m");
        let keyed = |name: &str| (SmallName::from_name(name), Token::Unresolved);
        patterns[0].nodes[0].prop_keys = vec![keyed("name"), keyed("age")];
        patterns[0].rels[0].prop_keys = vec![keyed("w")];
        assert_eq!(tokens_bytes(&patterns), (1 + 2 + 1 + 1) * entry);
    }

    /// ADR-0687: an entry is charged for its plan's footprint — every
    /// counted label and relationship-type entry, every property-key id
    /// and every recorded seek cardinality — so the cache hold covers it.
    #[test]
    fn entry_bytes_charges_the_footprint() {
        let query = relate_front::parse_and_lower("RETURN 1 AS one").unwrap();
        let plan = relate_planner::plan(query.clone(), &mut |_| false).unwrap();
        let bare = entry_bytes(
            "t",
            &[],
            &query,
            &plan,
            None,
            "RETURN 1 AS one",
            &[],
            &PlanFootprint::default(),
        );
        let seek = |planned: u64, bound: i64| SeekRecord {
            label: SmallName::from_name("Person"),
            prop: SmallName::from_name("age"),
            op: relate_ir::BinaryOp::Eq,
            bound: Expr::Int(bound),
            planned,
        };
        let footprint = PlanFootprint {
            labels: vec![(relate_names::LabelId::from_raw(0), Some(3))],
            rel_types: vec![(relate_names::RelTypeId::from_raw(1), Some(8))],
            prop_keys: vec![PropKeyId::from_raw(2)],
            seeks: vec![seek(3, 1), seek(5, 2)],
            buckets: Vec::new(),
            absent: false,
        };
        let charged = entry_bytes(
            "t",
            &[],
            &query,
            &plan,
            None,
            "RETURN 1 AS one",
            &[],
            &footprint,
        );
        assert_eq!(
            charged - bare,
            std::mem::size_of::<(LabelId, Option<u64>)>() as u64
                + std::mem::size_of::<(RelTypeId, Option<u64>)>() as u64
                + std::mem::size_of::<PropKeyId>() as u64
                + 2 * (std::mem::size_of::<SeekRecord>() as u64 + NODE_BYTES)
        );
    }

    /// ADR-0914: an entry is charged for its physical execution plan when present.
    #[test]
    fn entry_bytes_charges_the_physical_plan() {
        let query = relate_front::parse_and_lower("RETURN 1 AS one").unwrap();
        let plan = relate_planner::plan(query.clone(), &mut |_| false).unwrap();
        let bare = entry_bytes(
            "t",
            &[],
            &query,
            &plan,
            None,
            "RETURN 1 AS one",
            &[],
            &PlanFootprint::default(),
        );
        let g = relate_executor::Graph::default();
        let schema = g.schema_snapshot();
        let physical =
            relate_executor::try_compile_physical(&plan, &g, &schema).expect("lowers to physical");
        let charged = entry_bytes(
            "t",
            &[],
            &query,
            &plan,
            Some(&physical),
            "RETURN 1 AS one",
            &[],
            &PlanFootprint::default(),
        );
        assert_eq!(charged - bare, physical.estimated_bytes() as u64);
    }

    #[test]
    fn property_expression_counts_its_key_token() {
        let entry = std::mem::size_of::<Token<PropKeyId>>() as u64;
        let expr = Expr::property(Expr::Variable("n".into()), "name".into());
        assert_eq!(
            expr_payload(&expr),
            name_bytes(&SmallName::from_name("name")) + entry
        );
    }

    #[test]
    fn plan_bytes_charges_query_and_part_value_defs() {
        let base_query = relate_front::parse_and_lower("RETURN 1 AS x").unwrap();
        let base_plan = relate_planner::plan(base_query, &mut |_| false).unwrap();
        let val_query = relate_front::parse_and_lower(
            "VALUE long_const_name = 'payload' RETURN long_const_name AS x",
        )
        .unwrap();
        let val_plan = relate_planner::plan(val_query, &mut |_| false).unwrap();
        assert!(plan_bytes(&val_plan) > plan_bytes(&base_plan));

        let union_query = relate_front::parse_and_lower(
            "{ VALUE a = 'one' RETURN a } UNION { VALUE b = 'two' RETURN b AS a }",
        )
        .unwrap();
        let union_plan = relate_planner::plan(union_query, &mut |_| false).unwrap();
        let plain_union_query =
            relate_front::parse_and_lower("RETURN 'one' AS a UNION RETURN 'two' AS a").unwrap();
        let plain_union_plan = relate_planner::plan(plain_union_query, &mut |_| false).unwrap();
        assert!(plan_bytes(&union_plan) > plan_bytes(&plain_union_plan));
    }
}
