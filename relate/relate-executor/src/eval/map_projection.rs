//! The map projection `n { .k, v: expr, name, .* }`, evaluated as one
//! unit: the dispatcher's `Expr::MapProjection` arm delegates here.

use std::collections::BTreeMap;

use relate_core::{Error, Result, Value};
use relate_ir::{Expr, MapProjectionItem};

use super::entity_access::reject_deleted_access;
use super::eval;
use super::expr::prop;
use super::map_source::MapOperand;
use crate::ctx::EvalCtx;

/// Evaluate the target, then build the output map item by item. A null
/// target is null (CIP-284), a target that is not a map, node or
/// relationship is the type mismatch, a deleted entity is rejected once for
/// the whole projection, and an `.*` reads a bound entity's properties from
/// its store entry (CIP-257) — the same policies the per-item reads apply,
/// stated here once so the projection answers as one unit.
pub(super) fn evaluate(
    ctx: EvalCtx<'_>,
    expr: &Expr,
    items: &[MapProjectionItem],
) -> Result<Value> {
    let EvalCtx { graph, row, params } = ctx;
    let target = eval(graph, row, expr, params)?;
    // The target is admitted once, by the map-entity operand rule `keys()`
    // shares: a map projection over a null entity is null (CIP-284) — the
    // projection has no properties to project, and returning the
    // `meta`-only map instead made `collect(n {.*, meta: …})` over an
    // `OPTIONAL MATCH` miss collect a row instead of nothing; any value
    // other than a map or an entity is the type mismatch, never an empty
    // map.
    let Some(operand) = MapOperand::admit(&target)? else {
        return Ok(Value::Null);
    };
    // The whole-projection admission: `n{.*}` and a `{k: v}`-only
    // projection read no property off the target, so without this call they
    // would silently project `{}` while `n.p` raises DeletedEntityAccess
    // (one projection, two answers). The `Property` arm's read goes through
    // `prop`, which applies the same policy idempotently.
    reject_deleted_access(graph, &target)?;
    // The projection's output is a runtime value map: its keys are
    // the value domain (String), rendered once per entry here.
    let mut map: BTreeMap<String, Value> = BTreeMap::new();
    for item in items {
        match item {
            MapProjectionItem::KeyValue { key, value } => {
                map.insert(key.to_string(), eval(graph, row, value, params)?);
            }
            MapProjectionItem::Property { key } => {
                let value = prop(graph, &target, &relate_names::unresolved(key.clone()))?;
                map.insert(key.to_string(), value);
            }
            MapProjectionItem::Variable { name } => {
                // ADR-0335: same policy as `Expr::Variable` — an
                // unbound name is a typed error, never `null`.
                let value = row
                    .get_name(name)
                    .cloned()
                    .ok_or_else(|| name.with_str(Error::undefined_variable))?;
                map.insert(name.to_string(), value);
            }
            // A bound entity carries its labels but not its properties:
            // the store entry is the read's source (CIP-257), read only
            // here — `n{.k}` pays no store read.
            MapProjectionItem::AllProperties => {
                let backing = operand.read(graph, "`{.*}` map projection")?;
                map.extend(
                    backing
                        .entries()
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
        }
    }
    Value::checked_map(map)
}
