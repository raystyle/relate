//! Explicit `GROUP BY` grouping-element extraction and alias validation.
//!
//! Covers grouping-key resolution against projection items
//! ([`grouping_key_exprs`]), the non-aggregating projection partition
//! ([`non_aggregating_items`]), alias-matching/self-shadowing predicates
//! ([`is_aliased`], [`alias_shadows_its_own_base`]), and explicit `GROUP BY`
//! alias-reference validation ([`check_grouping_element_aliases`]).

use relate_error::{EngineError, ErrorKind};
use relate_names::SmallName;
use relate_parser::{Expr, ExprKind, GroupBySpec, ReturnItem};

use crate::agg::{contains_aggregation, contains_aggregation_anywhere};
use crate::ast::collect::collect_expr_variables;
use crate::ast::naming::{effective_expr, item_variable};
use crate::ast::tree::{unparen, var_property};
use crate::ident_hash::IdentHashSet;

/// The grouping-key expressions of a projection clause (`WITH`/`RETURN`).
///
/// With an explicit `<group by clause>` the keys are those written by the
/// user: `GROUP BY ALL` means every non-aggregating item, `GROUP BY ()` means
/// none, and `GROUP BY <expr>...` means exactly those expressions. An
/// explicit key that is a bare variable matching a projection alias resolves
/// to that item's expression (the same rule the lowering applies). A
/// property of a *self-shadowing* alias (`a.p AS a` + `GROUP BY a.p`) stays
/// pre-resolution here; only the lowering rewrites it to `(a.p).p`
/// ([`alias_shadows_its_own_base`], `lower::lower_group_by`), because the
/// rewrite builds a new expression and these keys are borrowed. Without a
/// `GROUP BY` subclause the keys are inferred from the non-aggregating items.
/// Borrowed, not owned: every caller immediately re-borrows the result
/// (round-3 review — the owned version deep-cloned each key expression).
pub(super) fn grouping_key_exprs<'a>(
    group_by: Option<&'a GroupBySpec>,
    items: &'a [ReturnItem],
) -> Vec<&'a Expr> {
    match group_by {
        None | Some(GroupBySpec::All) => non_aggregating_items(items).map(|i| &i.expr).collect(),
        Some(GroupBySpec::Empty) => Vec::new(),
        Some(GroupBySpec::Keys(keys)) => keys
            .iter()
            .map(|k| {
                // The key reads the paren-transparent form (LABS-1615):
                // `GROUP BY (a)` resolves through the alias exactly like
                // `GROUP BY a` — the same form the lowering's key
                // resolution (`lower_group_by`) and
                // `check_grouping_element_aliases` read, so both spellings
                // group identically.
                let k = unparen(k);
                match &k.kind {
                    ExprKind::Variable(name) => items
                        .iter()
                        .find(|i| is_aliased(i, name))
                        .map(|i| &i.expr)
                        .unwrap_or(k),
                    _ => k,
                }
            })
            .collect(),
    }
}

/// The projection items that do not aggregate — the one partition the
/// inferred grouping keys ([`grouping_key_exprs`]) and the alias
/// extension of the WITH ORDER BY check both derive from.
pub(crate) fn non_aggregating_items(items: &[ReturnItem]) -> impl Iterator<Item = &ReturnItem> {
    items.iter().filter(|i| !contains_aggregation(&i.expr))
}

/// The one alias-matching predicate the grouping-key resolutions share —
/// [`grouping_key_exprs`] here and `lower::lower_group_by` (the third
/// spelling this replaces): whether `item` is explicitly aliased `name`.
/// [`projection_item_expr`] below is the wider name→expression rule (it
/// also resolves a bare-variable item's own name) and spells that extra
/// condition once, on top of this predicate.
pub(crate) fn is_aliased(item: &ReturnItem, name: &SmallName) -> bool {
    item.alias.as_ref() == Some(name)
}

/// GBN1.5: the one grouping-element shape that resolves *through* a
/// projection-item alias — the alias names a property of the variable it
/// shadows (`a.p AS a`, so `GROUP BY a.p` means `(a.p).p`). Every other
/// element that references an alias with a property access is an invalid
/// grouping element.
pub(crate) fn alias_shadows_its_own_base(alias: &SmallName, item_expr: &Expr) -> bool {
    // The item side reads the paren-transparent form (LABS-1615): the
    // validation battery and the lowering's GBN shadow filter call this
    // one predicate and agree by construction — `RETURN (a.p) AS a` and
    // the base-parenthesized `RETURN (a).p AS a` shadow exactly like
    // `RETURN a.p AS a`. The shape is the one shared recognizer's
    // (`tree::var_property`, static key, paren-transparent base), so the
    // variable-base-and-static-key match lives nowhere else.
    var_property(item_expr).is_some_and(|(root, _)| root == alias)
}

/// Validate the grouping elements of an explicit `GROUP BY` key list that
/// reference a projection-item alias:
/// - a bare variable naming an alias resolves to the aliased item's
///   expression — rejected when that item aggregates, or references a
///   variable shadowed by an aggregating projection alias;
/// - a compound grouping element `alias.<property>` is only valid when the
///   alias shadows the variable it is a property of (GBN1.5); any other
///   alias reference in a compound grouping element must be a simple
///   variable reference.
pub(super) fn check_grouping_element_aliases(
    group_by: Option<&GroupBySpec>,
    items: &[ReturnItem],
) -> Result<(), EngineError> {
    let Some(GroupBySpec::Keys(keys)) = group_by else {
        return Ok(());
    };
    for key in keys {
        // The key side reads the paren-transparent form (LABS-1615), the
        // same form the item side (projection_item_expr) resolves through:
        // `GROUP BY (a)` is the key `a`, judged like its unparenthesized
        // spelling — no paren spelling of a key loses the alias exemption.
        let key = unparen(key);
        // A bare variable naming a projection alias resolves to that item's
        // expression — legal unless the aliased item itself aggregates or
        // reaches a variable shadowed by an aggregating alias.
        if let ExprKind::Variable(name) = &key.kind {
            if let Some(item_expr) = projection_item_expr(items, name) {
                if let Some(agg_alias) = referenced_aggregation_alias(name, item_expr, items) {
                    return Err(EngineError::semantic(
                        ErrorKind::InvalidAggregation,
                        format!(
                            "invalid grouping element. The grouping element '{name}' is not a \
                             valid grouping key. A grouping element cannot reference the \
                             aggregation `{agg_alias}`"
                        ),
                    )
                    .located(key.span));
                }
            }
            continue;
        }
        let key_vars = sorted_expr_variables(key);
        // The key's static-property shape does not vary with the base: it
        // is decided once above the base loop, and only `root == base`
        // varies per candidate.
        let key_property = var_property(key);
        for base in &key_vars {
            let Some(item_expr) = projection_item_expr(items, base) else {
                continue;
            };
            // GBN1.5: `a.p AS a` + `GROUP BY a.p` resolves through the
            // shadowing alias to `(a.p).p`; every other alias reference in a
            // grouping element is invalid (GBN1.6). The key's shape is the
            // one shared recognizer's (`tree::var_property`, static key,
            // paren-transparent base) — `GROUP BY (a).p` is the key `a.p`
            // (LABS-1615's base-paren spellings).
            if key_property.is_some_and(|(root, _)| root == base)
                && alias_shadows_its_own_base(base, item_expr)
            {
                continue;
            }
            return Err(EngineError::semantic(
                ErrorKind::InvalidAggregation,
                format!(
                    "invalid grouping element. The grouping element '{}' is not a valid \
                     grouping key. A grouping element that references the projection item \
                     alias `{base}` must be a simple variable reference",
                    // The one structural renderer, with this rejection's
                    // placeholder for a shape outside the grouping
                    // vocabulary.
                    crate::ast::structural_expr_text(key, "<grouping element>")
                ),
            )
            .located(key.span));
        }
    }
    Ok(())
}

/// Collect every variable referenced by `expr` in deterministic name order
/// (ADR-0505 §4; `SmallName`'s `Ord` is name-text order, never process-seeded
/// hash order).
fn sorted_expr_variables(expr: &Expr) -> Vec<SmallName> {
    let mut vars = IdentHashSet::default();
    collect_expr_variables(expr, &mut vars);
    let mut vars: Vec<SmallName> = vars.into_iter().collect();
    vars.sort_unstable();
    vars
}

/// Whether a bare grouping element `key_name` resolved to `item_expr`
/// reaches an aggregating projection item — either directly (`item_expr`
/// aggregates, e.g. `count(c) AS cnt GROUP BY cnt`) or through a variable
/// in `item_expr` that another projection item shadows with an aggregate
/// (e.g. `c3.released AS c0, count(*) AS c3 GROUP BY c0`). Returns the
/// offending aggregation alias in deterministic name order.
fn referenced_aggregation_alias(
    key_name: &SmallName,
    item_expr: &Expr,
    items: &[ReturnItem],
) -> Option<SmallName> {
    if contains_aggregation_anywhere(item_expr) {
        return Some(key_name.clone());
    }
    sorted_expr_variables(item_expr)
        .into_iter()
        .find(|var| projection_item_expr(items, var).is_some_and(contains_aggregation_anywhere))
}

/// The expression a projected name stands for: an explicit alias, or a
/// bare-variable item's own name (`RETURN a` projects the name `a` with the
/// expression `a`). Neo4j's 42I80 speaks of the "projection item alias",
/// which covers both spellings. The item side reads [`effective_expr`] —
/// paren-transparent (LABS-1615/1616), `RETURN (n)` projects the name `n`
/// with the expression `n` — and the returned expression is that same
/// normalized form, so a consumer never re-derives the unwrap: the GBN1.5
/// shadow check (`RETURN (a.p) AS a GROUP BY a.p`) sees the property
/// access through the parens like every other site.
fn projection_item_expr<'a>(items: &'a [ReturnItem], name: &SmallName) -> Option<&'a Expr> {
    items
        .iter()
        .find(|item| {
            is_aliased(item, name) || (item.alias.is_none() && item_variable(item) == Some(name))
        })
        .map(effective_expr)
}
