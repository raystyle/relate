//! The scope-ordered boolean-position pass: the boolean positions whose
//! operand a *binding* decides — a variable projected from a
//! statically-known expression (`WITH 1 AS x WHERE x`, live 2026.10.2 a
//! compile-time `Type mismatch: expected Boolean but was Integer`),
//! an `UNWIND`/`FOR` element from a homogeneous list, a pattern-bound
//! entity (`MATCH (n) … WHERE n` names `Node`), a subquery export, and
//! every expression over any of them (`NOT x`, `x AND true`, `x + 1`).
//! The front battery's env-less pass
//! ([`super::static_types::validate_static_operator_types`]) already
//! answered every operand its own text decides; this pass adds the
//! verdicts only the clause-ordered scope can reach, and its rejections
//! carry the same sentences the battery's do (one policy,
//! [`super::boolean_position`], two walks).
//!
//! The same walk also carries the arithmetic operand rule at every
//! expression node, boolean position or not (ADR-0788,
//! [`super::static_arithmetic::reject_arithmetic_node`]): the reference
//! types `-`, `*`, `/`, `%` and `^` operands wherever they are written,
//! and the binding environment this walk holds is what decides
//! `WITH 'a' AS s RETURN s * 2`, so the rule rides it rather than a
//! second scope-ordered walk.
//!
//! The scope model is not this module's: [`BooleanScopeVisit`] supplies
//! the derived-type payload ([`super::static_result::DerivedType`]) to
//! the one scope-ordered clause walk ([`super::scope::ordered`]), the
//! pattern positions' kinds come from the canonical pattern walk's
//! argument-kind fold, and the payload derivations resolve through the
//! derived-type model's own environment. Deliberate
//! under-approximation,
//! answered per row instead of at compile time (live types both): a
//! caller's *bound parameter* operand (`WHERE $p` with `p = 1` answers
//! `Type mismatch for parameter 'p': …` on the reference server) — the
//! pass reads only the statement text and its plan-cache placeholders,
//! which one cached plan fixes, so no plan-cache hit can flip a verdict
//! it made; and every quantifier/comprehension bound element (the
//! binder-shadow gap the sibling passes record too). A projection
//! item's aggregating boolean and arithmetic operands are the pass's one
//! typed aggregate position (live 2026.10.2, probed 2026-12-05;
//! ADR-0789): everywhere else an aggregate keeps the
//! aggregation-placement rules' own answer.
//!
//! A literal *spelling* keeps the planner's own pinned root rejection,
//! exactly as the battery's predicate roots do (`WHERE 1` answers the
//! planner's sentence, `WHERE x` over a typed binding answers this
//! pass's).

use relate_core::{PreviewFeatures, StaticArgKind};
use relate_error::EngineError;
use relate_names::SmallName;
use relate_parser::{Clause, Expr, LoadCSVClause, Statement};

use crate::ast::boolean_slot::{for_each_boolean_slot, BooleanSlot};
use crate::ast::collect::binder_names;
use crate::ast::tree::walk_expr;
use crate::ident_hash::{IdentHashMap, IdentHashSet};

use super::aggregation::AggregateOperands;
use super::boolean_position::{reject_operand_at, reject_predicate_at};
use super::scope::pattern_usage::bind_clause_arg_kinds;
use super::scope::{shadowed_scope_kind, walk_scope_ordered, ScopeOrderedVisit};
use super::static_arithmetic::reject_arithmetic_node;
use super::static_result::{derived_type_in, element_type, DerivedType};

/// The scope-ordered boolean-position pass's payload visitor: the
/// derived type each binding shape carries, and the boolean-position
/// checks every expression and predicate slot runs against the scope
/// the walk holds there.
struct BooleanScopeVisit {
    preview: PreviewFeatures,
}

/// The clause-scope environment of one check: the bindings the walk
/// holds, with the expression-local binder names shadowed through the
/// one shared scope lookup ([`shadowed_scope_kind`]) — a reference to
/// one reads the bound element (the recorded gap), never the
/// clause-scope twin it shadows.
struct ShadowedEnv<'a> {
    bindings: &'a IdentHashMap<SmallName, DerivedType>,
    shadowed: &'a IdentHashSet<SmallName>,
}

impl ShadowedEnv<'_> {
    fn resolve(&self, name: &SmallName) -> Option<DerivedType> {
        shadowed_scope_kind(self.bindings, self.shadowed, name).cloned()
    }
}

impl ScopeOrderedVisit<DerivedType> for BooleanScopeVisit {
    fn item_payload(
        &self,
        expr: &Expr,
        incoming: &IdentHashMap<SmallName, DerivedType>,
    ) -> Option<DerivedType> {
        derived_type_in(crate::ast::tree::unparen(expr), &|name| {
            incoming.get(name).cloned()
        })
    }

    fn unwind_payload(
        &self,
        source: &Expr,
        bindings: &IdentHashMap<SmallName, DerivedType>,
    ) -> Option<DerivedType> {
        // An UNWIND/FOR source's element type: a list whose elements are
        // uniformly one decided kind binds the alias to that kind (live:
        // `UNWIND [1, 2] AS x` makes `x` an Integer) — the one
        // uniform-element fold, the same resolution `head()`'s return
        // reads.
        element_type(source, &|name| bindings.get(name).cloned())
            .map(|kind| DerivedType::Kind(*kind))
    }

    fn load_csv_payload(&self, load: &LoadCSVClause) -> Option<DerivedType> {
        // Every field of a LOAD CSV row is a String: `WITH HEADERS` makes
        // the row a map of them, the headerless form a list of them.
        Some(if load.with_headers {
            DerivedType::CsvRow
        } else {
            DerivedType::Kind(StaticArgKind::List(Some(Box::new(StaticArgKind::String))))
        })
    }

    fn pattern_payloads(
        &self,
        clause: &Clause,
    ) -> Result<Vec<(SmallName, DerivedType)>, EngineError> {
        // The canonical pattern walk's argument-kind fold — the same one
        // walk the sibling scoped passes read — projected onto this
        // pass's payload type. The fold's one error is the
        // nested-quantified-path structural rejection a hand-built AST
        // can carry; it propagates as the typed error the scope pass
        // raises for the same shape, never a panic.
        let mut kinds = IdentHashMap::default();
        bind_clause_arg_kinds(clause, &mut kinds)?;
        Ok(kinds
            .into_iter()
            .map(|(name, kind)| (name, DerivedType::Kind(kind)))
            .collect())
    }

    fn check_expr(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, DerivedType>,
    ) -> Result<(), EngineError> {
        // A non-projection expression's aggregate keeps the
        // aggregation-placement rules' own answer (live 2026.10.2:
        // `SET n.x = count(*) OR true` is the aggregation error), so
        // every expression this arm sees defers.
        self.positions_in(expr, bindings, AggregateOperands::PlacementsOwn)
    }

    /// A projection item is the one position whose aggregates the
    /// reference engine types (live 2026.10.2, probed 2026-12-05:
    /// `RETURN count(*) OR true` is the compile-time mismatch naming the
    /// kind's return), so its boolean operands carry the typed verdicts.
    fn check_projection_item(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, DerivedType>,
    ) -> Result<(), EngineError> {
        self.positions_in(expr, bindings, AggregateOperands::Typed)
    }

    fn check_predicate(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, DerivedType>,
    ) -> Result<(), EngineError> {
        // The WITH's tail `WHERE` is the one predicate slot the
        // clause-root enumeration does not also hand to `check_expr`;
        // a predicate's aggregate keeps the aggregation-placement rules'
        // own answer (live 2026.10.2: `WHERE count(*) OR true` is the
        // aggregation error), so the whole root defers.
        let shadowed = binder_names(expr)?;
        let env = ShadowedEnv {
            bindings,
            shadowed: &shadowed,
        };
        let resolve = |name: &SmallName| env.resolve(name);
        reject_predicate_at(
            AggregateOperands::PlacementsOwn,
            expr,
            self.preview,
            &resolve,
        )?;
        // The environment this root just built is the one its nested
        // positions walk under — the same reuse `positions_in` would
        // rebuild.
        check_positions(expr, &env, self.preview, AggregateOperands::PlacementsOwn)
    }
}

impl BooleanScopeVisit {
    /// One expression's boolean positions under one aggregate policy:
    /// the binder-shadow environment built once, then the slot walk —
    /// the three trait methods' shared body, each stating only its own
    /// position.
    fn positions_in(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, DerivedType>,
        position: AggregateOperands,
    ) -> Result<(), EngineError> {
        let shadowed = binder_names(expr)?;
        let env = ShadowedEnv {
            bindings,
            shadowed: &shadowed,
        };
        check_positions(expr, &env, self.preview, position)
    }
}

/// Every expression node of one root: the one boolean-slot enumeration
/// ([`for_each_boolean_slot`]) answers each node's structural boolean
/// positions — the boolean operators' operands, every `CASE WHEN`
/// condition, a quantifier's or comprehension's inner `WHERE`, the
/// `allReduce()` predicate — against the already-built shadowed
/// environment; `position` is the calling position's own aggregate
/// policy ([`AggregateOperands`]). Each node then answers the
/// arithmetic operand rule ([`reject_arithmetic_node`]), whatever
/// position it sits in, under the same aggregate policy.
fn check_positions(
    expr: &Expr,
    env: &ShadowedEnv<'_>,
    preview: PreviewFeatures,
    position: AggregateOperands,
) -> Result<(), EngineError> {
    walk_expr(expr, &mut |expr| {
        let resolve = |name: &SmallName| env.resolve(name);
        for_each_boolean_slot(expr, &mut |operand, slot| match slot {
            BooleanSlot::Operand => reject_operand_at(position, operand, preview, &resolve),
            BooleanSlot::Predicate => reject_predicate_at(position, operand, preview, &resolve),
        })?;
        reject_arithmetic_node(expr, &resolve, position)
    })
}

/// The scope-ordered pass: the boolean positions over the bindings the
/// one scope-ordered clause walk holds at each clause. Scope-sensitive,
/// so it runs per top-level statement body — the sibling scoped passes'
/// entry shape — and its own walk covers the nested bodies.
pub(super) fn validate_scoped_boolean_positions(
    stmt: &Statement,
    preview: PreviewFeatures,
) -> Result<(), EngineError> {
    let visit = BooleanScopeVisit { preview };
    let bindings = IdentHashMap::default();
    walk_scope_ordered(stmt, &bindings, &visit)?;
    Ok(())
}

#[cfg(test)]
mod tests;
