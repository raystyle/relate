//! The map-form SET source rule: the right-hand side of `SET n = <expr>`
//! / `SET n += <expr>` (MERGE's `ON CREATE`/`ON MATCH SET` items
//! included) must be able to be a map. Live Neo4j (2026.10) rejects a
//! statically non-map source at plan time — `Type mismatch: expected to
//! be MAP, NODE or RELATIONSHIP but was 'INTEGER'` (42001, cause 22NB1)
//! — regardless of rows or target nullity, so the outcome never depends
//! on matched data (the null-target skip of the item's whole right-hand
//! side would otherwise turn a statically invalid statement into a
//! silent no-op).
//!
//! A source is statically non-map when either
//! - its literal-derived type ([`static_type_outside`]) is decided and is
//!   neither a map nor null — `1/0`, `'s'`, `[1]`, a comparison; or
//! - it reads a property off a variable the body's own patterns classify
//!   as an entity (`h.lbl`, `h['lbl']`): a stored property value is never
//!   a map — live reports it as `'ANY'`.
//!
//! The rule rides the per-statement battery, so it reaches every body the
//! battery visits (FOREACH, CALL, UNION arms, NEXT stages, subquery
//! bodies) with both halves alike. The classification is the body's own
//! ([`ExprScope`], bound clause by clause and projected through `WITH`):
//! a name bound only by an enclosing scope is unclassified inside a
//! nested body, so its property reads stay the runtime's — the rule only
//! ever under-rejects, never rejects a source that can be a map.
//!
//! Every other source — a parameter, a map-typed or unclassified
//! variable, a call such as `properties(m)` or `coalesce(...)`, a map's
//! own property — stays the runtime's to admit, exactly as before.

use relate_core::LiteralValueKind;
use relate_error::{EngineError, ErrorKind};
use relate_names::SmallName;
use relate_parser::{Clause, Expr, ExprKind};

use super::scope::{ExprScope, VarType};
use super::static_literal::{at_node, static_literal_type, static_type_outside, MAP_OR_NULL};
use crate::ast::tree::{unparen, var_property};

/// The type name live renders for a stored property value read off an
/// entity: its static type is the unconstrained `ANY`, minus the map.
const ENTITY_PROPERTY_TYPE: &str = "ANY";

/// The one rejection, live's 22NB1 sentence.
fn non_map_source(type_name: &str) -> EngineError {
    EngineError::semantic(
        ErrorKind::InvalidArgumentType,
        format!("Type mismatch: expected to be MAP, NODE or RELATIONSHIP but was '{type_name}'"),
    )
}

/// Every map-form SET source in one body's clause list, judged against
/// the body's own entity classification ([`ExprScope::classify_body`]).
pub(super) fn validate_set_map_sources(clauses: &[Clause]) -> Result<(), EngineError> {
    ExprScope::classify_body(clauses, |clause, scope| {
        map_form_set_values(clause).try_for_each(|value| at_node(value, check_source(value, scope)))
    })
}

/// The right-hand sides of a clause's map-form SET items — `SET n = …` /
/// `SET n += …` among the clause's SET items ([`Clause::set_items`]). A
/// map-form item is the one item shape carrying both a variable target
/// and a value (`SetItemKind::Variable`): a property assignment
/// and the `SET labels(n) = …` form carry no variable target, a label
/// item no value.
fn map_form_set_values(clause: &Clause) -> impl Iterator<Item = &Expr> {
    clause.set_items().filter_map(|item| match &item.kind {
        relate_parser::SetItemKind::Variable { value, .. } => Some(value),
        _ => None,
    })
}

/// One source's verdict: a decided non-map literal type, or a property
/// read off a classified entity, is the rejection.
fn check_source(value: &Expr, scope: &ExprScope) -> Result<(), EngineError> {
    if let Some(ty) = static_type_outside(value, MAP_OR_NULL) {
        return Err(non_map_source(ty.name()));
    }
    let is_entity = |name: &SmallName| scope.kind_of(name).is_some_and(VarType::is_entity);
    if entity_property_base(value).is_some_and(is_entity) {
        return Err(non_map_source(ENTITY_PROPERTY_TYPE));
    }
    Ok(())
}

/// The variable a property read is taken off: the static `v.key`, through
/// the canonical recognizer ([`var_property`]), widened by this rule's
/// one extra spelling — a single-index subscript by a statically-known
/// STRING key (`v['k']`, which on an entity is the same stored-value
/// read). A subscript by any other index (an integer reads an element of
/// a list such as a var-length relationship variable, `r[0]`, an entity;
/// an undecided key is the runtime's), a range subscript, or any base
/// other than a bare variable is `None`.
fn entity_property_base(expr: &Expr) -> Option<&SmallName> {
    if let Some((name, _)) = var_property(expr) {
        return Some(name);
    }
    let ExprKind::Subscript(s) = &unparen(expr).kind else {
        return None;
    };
    let index = s.kind.index()?;
    let string_key = static_literal_type(index) == Some(LiteralValueKind::String);
    match &unparen(&s.expr).kind {
        ExprKind::Variable(name) if string_key => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
