//! The hit veto's pin-model fold (the parent [`hit_veto`](super::)'s
//! classifiers are its only readers): the statically-known kinds one call
//! argument or projection item carries under the pin model
//! ([`pinned_arg_kinds`]) — the cold-compile twin's argument resolver
//! mirrored over IR expressions as a candidate set — and the operator
//! lattice over the same model ([`pinned_fold_kinds`]), both deduped
//! through the one DoS cap ([`deduped`]) and bounded by the one
//! comprehension-fold budget ([`CompFoldBudget`]) — each comprehension
//! folds its projection exactly once, whatever its domain's candidate
//! count — and delegating every
//! kind decision to relate-core's one operator table so the cold
//! compile and the veto's re-derivation can never disagree. The map
//! literal payload folds ([`map_literal_entries`], [`map_entry_kinds`],
//! [`map_key_read_kinds`]) mirror the front's `MapEntries` payload; the
//! pins the fold resolves against are the [`walk`](super::walk)
//! sibling's.

use std::collections::BTreeMap;

use relate_core::{LiteralValueKind, StaticArgKind, Value};
use relate_ir::{AggregateKind, BinaryOp, Expr, UnaryOp};
use relate_names::SmallName;

use crate::binding::Binding;

use super::walk::{PinSource, ValuePin};

/// The one dedup — the DoS cap: every fold level's candidates are
/// deduplicated against the fixed kind vocabulary, so a binary node's
/// cross product is bounded by the vocabulary before its own dedup and
/// the fold stays linear in expression size — a deep operator chain
/// over a multi-pinned alias (the push-only, name-scoped pin list can
/// carry several kinds for one name) cannot multiply candidates. The
/// contains check is the mechanism: the vocabulary is small and the
/// candidate vectors stay tiny.
fn deduped<T: PartialEq>(kinds: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for kind in kinds {
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    out
}

/// The comprehension fold's work budget — the one bound on a veto
/// pass's fold over list comprehensions: each comprehension folds its
/// projection at most once ([`comp_element_kinds`]'s layered hoist),
/// and this budget caps how many such folds one pass may run, so no
/// statement shape — however deeply its comprehensions nest, however
/// many decorated-list pins a domain alias accumulates — can make hit
/// vetting superlinear. A fold that would exceed the cap stops there
/// and every later fold of the pass declines fast; the pass's verdict
/// then takes the SAFE direction, never the under-veto direction: the
/// exhausted site is treated as value-dependent and the hit falls to
/// an uncached compile — one wasted compile, never a cached plan the
/// cold compile would reject. [`super::COMP_FOLD_LIMIT`] sizes the cap
/// two orders above any realistic statement's comprehension count;
/// past it, the safe direction is the policy.
pub(super) enum CompFoldBudget {
    /// The folds the pass may still charge.
    Remaining(u32),
    /// The cap spent — every later fold of the pass declines fast.
    Spent,
}

impl CompFoldBudget {
    pub(super) fn new(limit: u32) -> Self {
        Self::Remaining(limit)
    }

    /// Whether the cap is spent — the veto pass reads it after the
    /// classifiers and vetoes on it.
    pub(super) fn is_exhausted(&self) -> bool {
        matches!(self, Self::Spent)
    }

    /// One comprehension fold's charge — `false`, marking the pass
    /// exhausted, when the cap is already spent.
    fn charge(&mut self) -> bool {
        match self {
            Self::Spent => false,
            Self::Remaining(0) => {
                *self = Self::Spent;
                false
            }
            Self::Remaining(n) => {
                *self = Self::Remaining(*n - 1);
                true
            }
        }
    }
}

/// The operator lattice over the pin model — the cold-compile twin's
/// operand resolver (relate-front's `static_type_in`) mirrored over IR
/// expressions, every kind-fold delegated to relate-core's one operator
/// table so the cold compile and the veto's re-derivation can never
/// disagree. Operands resolve through the pins (every decided kind a
/// name carries is a candidate — the flat name-scoped model cannot
/// attribute the expression to one binding, and a mask would
/// under-veto) and the value-decision ladder's placeholder/literal
/// resolution; a caller's parameter declines as an operand exactly as
/// the twin declines it (a parameter reaches this fold as a projected
/// pin, never as itself). The parser's `Comparison` arrives as typed
/// comparison operators — [`DecidedShape::Comparison`], the one shape
/// home — while `IN` and `IS NULL`, distinct parser variants the twin's
/// fold declines, decline here too, and the concatenation is spelled
/// directly: its [`BinaryOp::as_str`] token is not the variant's
/// arithmetic spelling. Every node's result is deduplicated —
/// [`deduped`], the DoS cap — so the fold is linear in expression
/// size. An empty result is an undecided fold.
pub(super) fn pinned_fold_kinds(expr: &Expr, pins: &[ValuePin]) -> Vec<LiteralValueKind> {
    // The ladder's own scalar resolutions — a literal, a folded
    // constant — through the one scalar-literal shape set
    // (`crate::literal::scalar_value`).
    if let Some(value) = crate::literal::scalar_value(expr) {
        return LiteralValueKind::of_value(&value).into_iter().collect();
    }
    deduped(match expr {
        // A variable's candidates: every decided kind its pins carry.
        Expr::Variable(name) => pins
            .iter()
            .filter(|pin| pin.name == *name)
            .filter_map(|pin| pin.arg_kind.as_ref().and_then(StaticArgKind::literal_kind))
            .collect::<Vec<_>>(),
        // The parameter rung — the one owner of the parameter's own
        // resolution: a placeholder resolves its replaced literal's
        // kind, while a caller's own parameter never resolves as an
        // auto literal and declines as an operand exactly as the twin
        // declines it.
        Expr::Parameter(_) => crate::literal::static_arg_value(expr)
            .and_then(|value| LiteralValueKind::of_value(&value))
            .into_iter()
            .collect::<Vec<_>>(),
        // The shape-decided kinds — relate-core's one shape home.
        Expr::List(_) => vec![relate_core::shape_kind(relate_core::DecidedShape::List)],
        Expr::Map(_) => vec![relate_core::shape_kind(relate_core::DecidedShape::Map)],
        Expr::Unary {
            op: unary_op,
            expr: operand,
        } => match unary_op {
            // `NOT` is Boolean by shape — the core table's own
            // unconditional arm, read before the operand fold so an
            // unpinned operand never empties it.
            UnaryOp::Not => relate_core::unary_operator_kind(unary_op.as_str(), None)
                .into_iter()
                .collect::<Vec<_>>(),
            // The sign pair folds the operand's kinds through the one
            // core table, by the token spelling (`UnaryOp::as_str`,
            // the one spelling home).
            UnaryOp::Plus | UnaryOp::Minus => pinned_fold_kinds(operand, pins)
                .iter()
                .filter_map(|kind| relate_core::unary_operator_kind(unary_op.as_str(), Some(*kind)))
                .collect::<Vec<_>>(),
            // The parser's distinct `IsNull` variants, which the twin's
            // own fold declines.
            UnaryOp::IsNull | UnaryOp::IsNotNull => Vec::new(),
        },
        Expr::Binary {
            op: binary_op,
            left,
            right,
        } => match binary_op {
            // The comparison spellings the parser models as its
            // `Comparison` — Boolean by shape, the one shape home.
            BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Gt
            | BinaryOp::Lte
            | BinaryOp::Gte => vec![relate_core::shape_kind(
                relate_core::DecidedShape::Comparison,
            )],
            // The boolean spellings — the core table's own
            // operand-independent arm, read before the operand fold so
            // an unpinned operand never empties them.
            BinaryOp::And | BinaryOp::Or | BinaryOp::Xor => {
                relate_core::binary_operator_kind(binary_op.as_str(), None, None)
                    .into_iter()
                    .collect::<Vec<_>>()
            }
            // The parser's distinct `In`, which the twin's own fold
            // declines.
            BinaryOp::In => Vec::new(),
            // Everything else — the arithmetic family, the `||`
            // concatenation, and the string predicates the core table
            // declines — folds through the one core table by the token
            // spelling, over the operands' deduplicated candidate cross
            // product (bounded by the vocabulary before this node's own
            // dedup). The concatenation is spelled `||` here: the IR's
            // `as_str` answers the arithmetic `+` token for the variant.
            _ => {
                let op = match binary_op {
                    BinaryOp::Concat => "||",
                    other => other.as_str(),
                };
                let lefts = pinned_fold_kinds(left, pins);
                let rights = pinned_fold_kinds(right, pins);
                lefts
                    .iter()
                    .flat_map(|left| {
                        rights.iter().filter_map(|right| {
                            relate_core::binary_operator_kind(op, Some(*left), Some(*right))
                        })
                    })
                    .collect::<Vec<_>>()
            }
        },
        // Every other shape — a property read, a call, a CASE, a
        // subscript — is the runtime's, the twin's own catch-all.
        _ => Vec::new(),
    })
}

/// The statically-known kinds one call argument or projection item
/// carries under the pin model — the cold-compile twin's argument
/// resolver (relate-front's `resolve_arg`) mirrored over IR expressions
/// as a candidate set: a variable names every decided kind its pins
/// carry; a placeholder, a caller's parameter or a literal answers its
/// value's kind (the parameter rung through [`parameter_kind`], the one
/// value-decision ladder); a map, `count(*)` and a call's declared
/// return answer by shape or name; and the reads the front's
/// derived-type fold types — `tail()`'s element-preserving return, a
/// map-literal constant-key read in both spellings, and a list
/// comprehension's elements (live 2026.10.2) — resolve here too, so
/// every classifier reads them as bases. An operator expression folds
/// through [`pinned_fold_kinds`]. The shape policies are the named
/// siblings — [`list_item_kinds`], [`call_arg_kinds`],
/// [`comp_element_kinds`] — leaving one arm per `relate_ir::Expr`
/// variant here plus the operator-fold fallback. Deduplicated against
/// the fixed vocabulary — the DoS cap. An empty result is an undecided
/// argument; a pass whose comprehension budget has spent itself
/// ([`CompFoldBudget`]) declines every remaining fold the same way,
/// its verdict taking the safe direction.
pub(super) fn pinned_arg_kinds(
    expr: &Expr,
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<StaticArgKind> {
    if budget.is_exhausted() {
        return Vec::new();
    }
    // The ladder's own scalar resolutions — a literal, a folded
    // constant — through the one scalar-literal shape set
    // (`crate::literal::scalar_value`); a placeholder resolves through
    // the parameter rung below.
    if let Some(value) = crate::literal::scalar_value(expr) {
        return vec![StaticArgKind::of_literal_value(&value)];
    }
    deduped(match expr {
        Expr::Variable(name) => pins
            .iter()
            .filter(|pin| pin.name == *name)
            .filter_map(|pin| pin.arg_kind.clone())
            .collect::<Vec<_>>(),
        Expr::Parameter(name) => parameter_kind(name, params).into_iter().collect::<Vec<_>>(),
        Expr::List(items) => list_item_kinds(items, pins, params, budget),
        Expr::Map(_) => vec![StaticArgKind::from(relate_core::shape_kind(
            relate_core::DecidedShape::Map,
        ))],
        Expr::CountStar => vec![StaticArgKind::Integer],
        Expr::Function { name, args, .. } => call_arg_kinds(
            &name.with_str(str::to_ascii_lowercase),
            args,
            pins,
            params,
            budget,
        ),
        // A constant-key read of a map literal, the `['k']` spelling: a
        // statically-known string key — a literal, or the type-tagged
        // placeholder ADR-0503's rewrite stands for it — over a map
        // literal base reads the named entry's kinds. Every other
        // subscript (a list read, a variable or non-string key, a
        // non-map base) declines — the per-row path the reference
        // keeps.
        Expr::Subscript { expr: base, index } => {
            let Some(key) = subscript_key(index, pins) else {
                return Vec::new();
            };
            map_key_read_kinds(base, &key, pins, params, budget)
        }
        // The `.k` spelling of the same read: the property key is
        // constant by construction, so the one entry resolution
        // answers it; a property read on every other base stays the
        // runtime's.
        Expr::Property {
            expr: base, key, ..
        } => key.with_str(|key| map_key_read_kinds(base, key, pins, params, budget)),
        Expr::ListComp {
            ident,
            list,
            projection,
            ..
        } => comp_element_kinds(ident, list, projection, pins, params, budget),
        // The operator family folds through the operand twin — and
        // every shape the twin's argument resolver defers (a CASE, a
        // property read or subscript over a non-literal base, a
        // non-constant-key subscript) defers here too, its own
        // catch-all.
        _ => pinned_fold_kinds(expr, pins)
            .into_iter()
            .map(StaticArgKind::from)
            .collect::<Vec<_>>(),
    })
}

/// The value-decision ladder's parameter rung, stated once — the kind a
/// parameter name carries under the installed auto-literal guard and
/// the caller's parameter values: an auto literal's replaced value, a
/// caller's own parameter its parameter typing (no kind for a byte
/// array, elements dropped for a list). `None`: not value-decided. Both
/// the pin-model resolver ([`pinned_arg_kinds`]) and the walk's payload
/// ladder ([`super::walk::resolved_payloads`]) read it, so the rung can
/// never drift between them.
pub(super) fn parameter_kind(
    name: &str,
    params: &BTreeMap<String, Value>,
) -> Option<StaticArgKind> {
    match relate_core::auto_literal(name) {
        Some(value) => Some(StaticArgKind::of_literal_value(&value)),
        None => params.get(name).and_then(StaticArgKind::of_param_value),
    }
}

/// A list literal's own kinds under the pin model — the element
/// decoration: the kinds every item can carry, the running intersection
/// of the items' candidate sets — the candidate-set mirror of
/// `uniform_element`, the twin's one-kind-per-item fold generalized to
/// the flat pin model's candidate sets. An undecided item, or items
/// sharing no kind, defers the decoration — exactly the shapes the
/// twin's uniform fold defers: one undecorated `List` candidate; each
/// surviving kind decorates one candidate.
fn list_item_kinds(
    items: &[Expr],
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<StaticArgKind> {
    // Every item's candidate kinds first — ANY undecided item defers
    // the decoration (the twin's `uniform_element` sees a `None` item
    // and answers none, wherever it sits: `[1, n.x]` is element-less,
    // not the earlier items' intersection) — then the running
    // intersection; items sharing no kind, or an empty list, stay
    // undecorated; each surviving kind decorates one candidate.
    let all: Vec<_> = items
        .iter()
        .map(|item| pinned_arg_kinds(item, pins, params, budget))
        .collect();
    if all.iter().any(Vec::is_empty) {
        return vec![StaticArgKind::List(None)];
    }
    all.into_iter()
        .reduce(|mut running, kinds| {
            running.retain(|kind| kinds.contains(kind));
            running
        })
        .filter(|shared| !shared.is_empty())
        .map(|shared| shared.into_iter().map(StaticArgKind::decorated).collect())
        .unwrap_or_else(|| vec![StaticArgKind::List(None)])
}

/// A call's kinds under the pin model — the argument-decided returns
/// and the name-declared one: the `collect` aggregate's decorated list
/// over each of its argument's decided kinds (relate-core's one return
/// rule, the front's `aggregate_return` twin); the one list-argument
/// returns through the one core classifier (`relate_core::declared_return`)
/// — the return the rule spells for the argument's element kind
/// through `ListReturn::decorate`: `head`/`last`'s element, and
/// `tail()`'s element-preserving return (the argument's own decorated
/// list survives the call; the front's `tail` row, live 2026.10.2:
/// `tail(['a'])` is a `List<String>`; an undecided, element-less or
/// non-list argument declines, the front's own decline); and every
/// other call its name-declared return.
fn call_arg_kinds(
    name: &str,
    args: &[Expr],
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<StaticArgKind> {
    match (args, relate_core::declared_return(name)) {
        ([arg], _) if relate_ir::classify_aggregate(name) == Some(AggregateKind::Collect) => {
            pinned_arg_kinds(arg, pins, params, budget)
                .into_iter()
                .map(|kind| StaticArgKind::collect_of(Some(kind)))
                .collect::<Vec<_>>()
        }
        ([list], Some(relate_core::DeclaredReturn::OfList(rule))) => {
            pinned_arg_kinds(list, pins, params, budget)
                .into_iter()
                .filter_map(|kind| {
                    kind.element()
                        .cloned()
                        .map(|element| rule.decorate(element))
                })
                .collect::<Vec<_>>()
        }
        (_, Some(relate_core::DeclaredReturn::Fixed(kind))) => vec![kind],
        _ => Vec::new(),
    }
}

/// A list comprehension's element kinds: the domain's decided element
/// kinds, each decorating one candidate. The filter-only and `| x`
/// spellings lower to the same projection (the elements are the
/// iterated elements themselves); every other projection folds ONCE
/// under a one-shot layer that shadows the bound name with every
/// domain element kind at once — the flat pin model's own
/// candidate-set reading (a name carrying several decided kinds is a
/// candidate set, never one attribution), the same over-veto-safe
/// direction a same-spelled pin collision outside a comprehension
/// already takes, so an outer same-spelled pin never leaks into the
/// fold (the identity projection included: it resolves through the
/// same layer, the shadow answering the bound name). Nesting depth
/// therefore multiplies nothing: each comprehension folds its
/// projection exactly once, whatever the per-name candidate count of
/// its domain alias — the per-domain-candidate re-fold this hoist
/// replaced made one nested-comprehension statement cost
/// candidates^depth folds on a plan-cache hit. The fold charges the
/// pass's [`CompFoldBudget`]; a domain without a decided element
/// declines, uncharged.
fn comp_element_kinds(
    ident: &SmallName,
    list: &Expr,
    projection: &Expr,
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<StaticArgKind> {
    let outer = pins
        .iter()
        .filter(|pin| pin.name != *ident)
        .cloned()
        .collect::<Vec<_>>();
    let elements = pinned_arg_kinds(list, pins, params, budget)
        .into_iter()
        .filter_map(|kind| kind.element().cloned())
        .collect::<Vec<_>>();
    if elements.is_empty() || !budget.charge() {
        return Vec::new();
    }
    let layered = outer
        .into_iter()
        .chain(elements.into_iter().map(|element| ValuePin {
            name: ident.clone(),
            binding: Binding::Value,
            arg_kind: Some(element),
            entries: None,
            value: None,
            source: PinSource::Projection,
        }))
        .collect::<Vec<_>>();
    pinned_arg_kinds(projection, &layered, params, budget)
        .into_iter()
        .map(StaticArgKind::decorated)
        .collect()
}

/// The subscript key's value, through the one ladder: a literal or a
/// placeholder's replaced value directly, or — main's shared-const use
/// sites — the binding's NAME, whose statically-resolved VALUE the pin
/// model carries (the walk's value-decision ladder decided it when the
/// pin was built). `None` for every other index shape: a computed key
/// stays the runtime's.
fn subscript_key(index: &Expr, pins: &[ValuePin]) -> Option<String> {
    match index {
        Expr::Variable(name) => {
            let value = super::walk::last_pin(pins, name).and_then(|pin| pin.value.as_ref());
            match value {
                Some(Value::String(key)) => Some(key.to_string()),
                _ => None,
            }
        }
        other => match crate::literal::static_arg_value(other)? {
            Value::String(key) => Some(key.to_string()),
            _ => None,
        },
    }
}

/// A map-literal constant-key read's entry kinds, the one resolution
/// both read spellings share: an inline literal's entries resolved
/// under the pin model, or a pinned alias's carried entries — the
/// front's `MapEntries` payload and its one by-key resolution
/// mirrored. Every other base — a list, a call, a property read —
/// declines: the per-row path the reference keeps.
pub(super) fn map_key_read_kinds(
    base: &Expr,
    key: &str,
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Vec<StaticArgKind> {
    match base {
        Expr::Map(pairs) => match map_literal_entries(pairs, pins, params, budget) {
            Some(entries) => map_entry_kinds(&entries, key),
            None => Vec::new(),
        },
        Expr::Variable(name) => pins
            .iter()
            .filter(|pin| pin.name == *name)
            .filter_map(|pin| pin.entries.as_ref())
            .flat_map(|entries| map_entry_kinds(entries, key))
            .collect(),
        _ => Vec::new(),
    }
}

/// A map literal's per-entry candidate kinds — the front's
/// `MapEntries` payload fold mirrored: every value expression's
/// candidates under the pin model's one resolver, keyed by its literal
/// key. `Some` only when every entry decides — the front's own
/// all-or-nothing rule (one undecided value leaves the literal the
/// plain `Map` kind, its reads per-row). The one fold the inline read
/// spellings and the alias payload ([`super::walk::item_pins`]) share.
pub(super) fn map_literal_entries(
    pairs: &[(String, Expr)],
    pins: &[ValuePin],
    params: &BTreeMap<String, Value>,
    budget: &mut CompFoldBudget,
) -> Option<Vec<(String, Vec<StaticArgKind>)>> {
    pairs
        .iter()
        .map(|(key, value)| {
            let kinds = pinned_arg_kinds(value, pins, params, budget);
            (!kinds.is_empty()).then(|| (key.clone(), kinds))
        })
        .collect()
}

/// The kinds a constant key reads off a map literal's entries — the
/// later duplicate wins, as the runtime's own map construction does
/// (the front's `map_entry_type` mirrored); an absent key answers
/// none, the per-row null the reference keeps.
fn map_entry_kinds(entries: &[(String, Vec<StaticArgKind>)], key: &str) -> Vec<StaticArgKind> {
    entries
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map_or(Vec::new(), |(_, kinds)| kinds.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn concat(left: Expr, right: Expr) -> Expr {
        Expr::Binary {
            op: BinaryOp::Concat,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// The `||` concatenation folds through the one core operator table
    /// (the cold compile's own rule): two strings make a STRING, two
    /// lists a LIST, any other pair is undecided — never the arithmetic
    /// `+` spelling's answer for the variant.
    #[test]
    fn a_concat_folds_through_the_core_operator_table() {
        let string = || Expr::String("a".into());
        let list = || Expr::List(vec![Expr::Int(1)]);
        for (expr, want) in [
            (concat(string(), string()), vec![LiteralValueKind::String]),
            (concat(list(), list()), vec![LiteralValueKind::List]),
            (concat(string(), list()), vec![]),
            (concat(string(), Expr::Null), vec![]),
            (concat(string(), Expr::Int(1)), vec![]),
            // Nested: the inner pair decides the outer.
            (
                concat(concat(string(), string()), string()),
                vec![LiteralValueKind::String],
            ),
        ] {
            assert_eq!(pinned_fold_kinds(&expr, &[]), want, "{expr:?}");
        }
    }
}
