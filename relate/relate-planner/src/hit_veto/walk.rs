//! The hit veto's pinned-scope walk (the parent [`hit_veto`](super::)'s
//! classifiers are its only readers): one pass over the plan's VALUE
//! definitions and clauses collecting every alias whose kind the
//! statement's values decide —
//! each pin ([`ValuePin`]) carrying the payload derivations the
//! classifiers read and the binding event's provenance
//! ([`PinSource`]), the collection ([`Pins`]) adding the pattern-bound
//! list names the var-length reuse gate reads. The UNWIND/FOR source's
//! payloads ([`unwind_payloads`]), the per-item resolution
//! ([`item_pins`], [`last_pin`]'s scope rule) and the value-decision
//! ladder ([`resolved_payloads`]) are the walk's own arms; an operator
//! expression over the collected pins resolves through the
//! [`fold`](super::fold) sibling's candidate set.

use std::collections::BTreeMap;

use relate_core::{StaticArgKind, Value};
use relate_ir::{Clause, Expr, Projection};
use relate_names::SmallName;

use crate::binding::Binding;
use crate::plan::{walk_plan_clauses, walk_plan_value_defs, LogicalPlan};

use super::fold::{map_literal_entries, parameter_kind, pinned_arg_kinds, CompFoldBudget};

/// One name whose kind the statement's values decide — the one
/// pinned-scope walk's entry, carrying the payload derivations the
/// value-dependent classifiers read and the binding event's provenance.
#[derive(Clone, Debug)]
pub(super) struct ValuePin {
    pub(super) name: SmallName,
    /// The binding's statically-resolved VALUE, where the value-decision
    /// ladder decided one — a placeholder's replaced literal, a literal's
    /// own value. `None` for every undecided or non-literal shape. The
    /// map-key read's variable rung reads it: a shared-const use site
    /// carries the binding's NAME, and the key's value is the pin's own.
    pub(super) value: Option<Value>,
    /// The property-access and rejected-kinds rules' derivation
    /// ([`Binding::of_list_elements`] for a resolved list's elements,
    /// `Binding::Value` where that rule constrains nothing).
    pub(super) binding: Binding,
    /// The typed-builtin-argument rule's derivation: the alias's
    /// statically-known argument kind (`None`: undecided, the runtime's).
    pub(super) arg_kind: Option<StaticArgKind>,
    /// A map literal's per-entry candidate kinds — the front's
    /// `MapEntries` payload on the scope-payload seam, mirrored, so a
    /// constant-key read on the alias resolves to the named entry's
    /// kinds in both spellings
    /// ([`super::fold::map_key_read_kinds`]). `None` for
    /// every other binding: a whole map reads as the key-less `Map`
    /// kind everywhere else, and an UNWIND/FOR element never carries
    /// it — the element kind collapses a map literal to the plain kind,
    /// the front's own `unwind_payload` rule.
    pub(super) entries: Option<Vec<(String, Vec<StaticArgKind>)>>,
    /// The binding event's provenance — an UNWIND/FOR source's resolved
    /// list (the var-length reuse gate's only input: a projected
    /// parameter never trips it, keeping the common parameterized
    /// statements' hits) or a WITH/LET projection. A pass-through item
    /// hands the incoming pin's provenance on, so the gate reads a
    /// projected alias exactly as it reads the alias itself.
    pub(super) source: PinSource,
}

/// A pin's provenance — which binding event produced it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PinSource {
    /// An UNWIND/FOR source's resolved list — carried on by a WITH/LET
    /// item that passes the alias through unchanged.
    UnwindSource,
    /// A WITH/LET item resolved from a value — a placeholder, a
    /// parameter, a literal; never a bare pass-through.
    Projection,
}

/// One binding list's pins under the incoming-scope snapshot rule: every
/// entry resolved against the pins incoming to its list (the outputs are
/// deferred to `out` and appended only after the whole list resolves —
/// an item or binding never reads an earlier one of the same list), the
/// outputs appended after the whole list resolves. The shared body of a
/// `WITH`/`LET`/`RETURN` projection's items and a VALUE clause's
/// bindings, whose value-decided bindings are the same pins.
fn snapshot_pins<'a>(
    entries: impl Iterator<Item = (&'a Expr, SmallName)>,
    pins: &mut Vec<ValuePin>,
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) {
    let mut out = Vec::new();
    for (expr, name) in entries {
        out.extend(item_pins(expr, &name, pins, params, budget));
    }
    pins.extend(out);
}

/// One projection's pins: every item resolved against the incoming
/// snapshot and the outputs appended — [`snapshot_pins`] over the
/// items' output names.
fn projection_pins(
    items: &[Projection],
    pins: &mut Vec<ValuePin>,
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) {
    snapshot_pins(
        items
            .iter()
            .enumerate()
            .map(|(index, item)| (&item.expr, SmallName::from_name(&item.output_name(index)))),
        pins,
        params,
        budget,
    );
}

/// The one pinned-scope walk: every alias whose kind the statement's
/// values decide, collected by one pass over the plan's VALUE
/// definitions ([`walk_plan_value_defs`], the same traversal coverage
/// the clause half below rides — every stage, part and nested body) and
/// one over its clauses — a VALUE binding, an UNWIND/FOR source's
/// elements, a WITH/LET or RETURN item projected from a parameter, a
/// placeholder or a pinned alias (the incoming-scope snapshot rule:
/// items and bindings read the INCOMING pins, never an earlier item of
/// the same projection or binding of the same VALUE clause; a RETURN's
/// items are the same value-decided bindings a WITH's are — a nested
/// body's terminal RETURN exports them, a top-level terminal one's pins
/// are inert) — plus every name a pattern binds as a list (the
/// var-length reuse gate's input). Pins are appended, never removed —
/// and a re-bind with no decided fact (every payload undecided) pins
/// nothing, so the earlier decided pin stays the name's last: undecided
/// never masks decided, the push-only dialect of the front's
/// clear-on-undecided rule. The reads follow the same safety direction —
/// the pass-through and the property/kind gates read the LAST or ANY
/// decided entry by name, the typed-builtin-argument rule every
/// decided kind the name carries — a collision over-vetoes into one
/// uncached compile (a wasted compile, the safe direction); a mask
/// would serve a plan the cold compile rejects, which is the bug this
/// gate exists to prevent.
pub(super) fn collect_value_pins(
    plan: &LogicalPlan,
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Pins {
    let mut pins: Vec<ValuePin> = Vec::new();
    let mut varlen_reused: Vec<SmallName> = Vec::new();
    walk_plan_value_defs(plan, &mut |value_clause| {
        snapshot_pins(
            value_clause
                .bindings
                .iter()
                .map(|binding| (&binding.expr, binding.name.clone())),
            &mut pins,
            params,
            budget,
        );
    });
    walk_plan_clauses(plan, &mut |clause| match clause {
        Clause::Unwind { expression, alias } => {
            let payloads = unwind_payloads(expression, &pins, params, budget);
            pins.extend(payloads.into_iter().map(|(binding, arg_kind)| ValuePin {
                name: alias.clone(),
                binding,
                arg_kind,
                entries: None,
                value: None,
                source: PinSource::UnwindSource,
            }));
        }
        Clause::With { items, .. } | Clause::Return { items, .. } => {
            // The projection's scope rule: every item reads the INCOMING
            // pins, never an earlier item of the same projection —
            // resolve against the snapshot, extend the pins with the
            // outputs. A RETURN's items are the same value-decided
            // bindings a WITH's are — a nested body's (a CALL
            // subquery's, a WHEN arm's) are the exported names a later
            // stage or the enclosing statement reads, while the
            // top-level terminal one's pins are inert (nothing follows
            // the statement); the walk's push-only, name-scoped rule
            // keeps a body-local collision on the over-veto side.
            projection_pins(items, &mut pins, params, budget);
        }
        Clause::Match { patterns, .. } => {
            // The reuse gate's own classification: every name a pattern
            // binds as a list (a var-length rel, a QPP group variable)
            // is a name whose outer pre-binding the `plain_kind` gate
            // consults.
            for pattern in patterns {
                for (name, binding) in crate::binding::pattern_local_bindings(pattern) {
                    if binding.is_list_like() {
                        varlen_reused.push(name.clone());
                    }
                }
            }
        }
        _ => {}
    });
    Pins {
        pins,
        varlen_reused,
    }
}

/// The one pinned-scope walk's collected state.
pub(super) struct Pins {
    pub(super) pins: Vec<ValuePin>,
    pub(super) varlen_reused: Vec<SmallName>,
}

/// The UNWIND/FOR source's payload derivations — the walk's UNWIND arm,
/// beside its siblings ([`item_pins`], [`resolved_payloads`]): a
/// statically-resolved list pins its element classification (the
/// `Binding` the property rule reads, the uniform element kind the
/// typed-argument rule reads) exactly as the twin's `unwind_payload`
/// does — a caller parameter never resolves as an auto literal, so the
/// common parameterized UNWIND keeps its hits — and any other source
/// the twin resolves to a decorated list (a list literal whose items
/// are the caller's parameters, a pinned alias carrying a decorated
/// list, a call's declared list return) pins each candidate element
/// kind with an inert `Binding`: the cold compile keeps the property
/// rules the runtime's for a value-driven source, so the pinned kind
/// is the typed-argument rule's alone.
fn unwind_payloads(
    expression: &Expr,
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<(Binding, Option<StaticArgKind>)> {
    if let Some(Value::List(items)) = crate::literal::static_arg_value(expression) {
        let arg_kind = StaticArgKind::of_list_items(&items).element().cloned();
        return vec![(Binding::of_list_elements(&items), arg_kind)];
    }
    pinned_arg_kinds(expression, pins, params, budget)
        .into_iter()
        .filter_map(|kind| {
            kind.element()
                .cloned()
                .map(|element| (Binding::Value, Some(element)))
        })
        .collect()
}

/// One WITH/LET item's pins: a bare variable passes its incoming pin
/// through whole — every payload, the provenance with it, so a
/// var-length binding a projection re-sources still reads as the
/// UNWIND/FOR source the var-length reuse gate guards — while a
/// plan-cache placeholder, a caller's parameter or a statically
/// resolved literal pins from its resolved value (the Binding through
/// the one static classifier, a caller parameter never resolving as an
/// auto literal so it stays `Binding::Value`, inert for the property
/// and rejected-kinds rules; the argument kind through the value's
/// typing — the parameter typing for a caller's own: no static kind for
/// a byte array, so it pins nothing, elements dropped for a list, a map
/// the reference's union). A map literal also pins its per-entry
/// candidate kinds ([`map_literal_entries`], the front's `MapEntries`
/// payload mirrored) so both read spellings resolve on the alias. An
/// operator expression over either folds
/// through [`super::fold::pinned_fold_kinds`] — the cold-compile twin's
/// fold over the pin model — pinning one pin per candidate kind: a
/// disagreement adds a candidate (the list's any-decided reads judge
/// each, the over-veto-safe direction), and an empty fold pins nothing.
pub(super) fn item_pins(
    expr: &Expr,
    output: &SmallName,
    incoming: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<ValuePin> {
    if let Expr::Variable(name) = expr {
        return last_pin(incoming, name)
            .map(|pin| ValuePin {
                name: output.clone(),
                ..pin.clone()
            })
            .into_iter()
            .collect();
    }
    let entries = match expr {
        Expr::Map(pairs) => map_literal_entries(pairs, incoming, params, budget),
        _ => None,
    };
    if let Some((binding, kind)) = resolved_payloads(expr, params) {
        return vec![ValuePin {
            name: output.clone(),
            binding,
            arg_kind: Some(kind),
            entries,
            value: crate::literal::static_arg_value(expr),
            source: PinSource::Projection,
        }];
    }
    pinned_arg_kinds(expr, incoming, params, budget)
        .into_iter()
        .map(|kind| ValuePin {
            name: output.clone(),
            binding: Binding::Value,
            arg_kind: Some(kind),
            entries: entries.clone(),
            value: None,
            source: PinSource::Projection,
        })
        .collect()
}

/// The value-decision ladder stated once — the two payload derivations an
/// expression resolved under the installed auto-literal guard and the
/// caller's parameter values carries: a plan-cache placeholder (its
/// replaced literal's value: the [`Binding`] through the one static
/// classifier, the [`StaticArgKind`] through the value's kind), a
/// caller's parameter (the kind through [`parameter_kind`], the one
/// parameter rung the pin-model fold reads too, and
/// `Binding::Value`, which keeps it inert for the property and
/// rejected-kinds rules: a caller parameter never resolves as an auto
/// literal, so the parameterized statements keep their hits), or a
/// statically-resolved literal. A bare variable is not this ladder's —
/// its payloads are the pinned aliases' ([`last_pin`]) — and an
/// operator expression, a parameter-itemed list or a call's declared
/// return over either is [`pinned_arg_kinds`]'.
/// `None`: not value-decided.
fn resolved_payloads(
    expr: &Expr,
    params: &BTreeMap<String, Value>,
) -> Option<(Binding, StaticArgKind)> {
    // The rung's kind is the one branch that differs — the parameter
    // rung's own typing for a parameter (the one helper the pin-model
    // fold reads too), the value's kind for a placeholder or literal.
    // The binding is the rung's own either way — the auto literal's
    // static classification, a caller's own parameter (which resolves
    // no auto literal) the inert `Binding::Value`.
    let kind = match expr {
        Expr::Parameter(name) => parameter_kind(name, params)?,
        _ => StaticArgKind::of_literal_value(&crate::literal::static_arg_value(expr)?),
    };
    Some((
        Binding::of_static_expr(expr).unwrap_or(Binding::Value),
        kind,
    ))
}

/// The LAST pin for `name` — the scope rule a later projection rebinding
/// follows (F-1-4's one lookup: every payload reader consults it).
pub(super) fn last_pin<'a>(pins: &'a [ValuePin], name: &SmallName) -> Option<&'a ValuePin> {
    pins.iter().rev().find(|pin| pin.name == *name)
}
