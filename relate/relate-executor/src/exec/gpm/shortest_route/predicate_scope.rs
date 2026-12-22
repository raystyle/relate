//! ADR-0776 predicate-scope and row-invariance helpers shared by
//! `shortest_route`'s guard, relationship admission, and 1-hop QPP edge
//! admission.

use std::collections::HashSet;

use relate_ir::{all_vars_satisfy, Expr, NodePattern, RelPattern};
use relate_names::SmallName;

use crate::eval::label_expr_vars;
use crate::row::{row_bound, Row};

/// One allowed-variable predicate for an element pattern: its own optional
/// variable plus any name already bound in `row`.
struct Allowed<'a> {
    own: Option<&'a SmallName>,
    row: &'a Row,
}

impl<'a> Allowed<'a> {
    fn allows(&self, name: &str) -> bool {
        self.own.is_some_and(|v| v == name) || row_bound(self.row)(name)
    }

    fn all_exprs(&self, exprs: [Option<&Expr>; 2]) -> bool {
        exprs
            .into_iter()
            .flatten()
            .all(|expr| all_vars_satisfy(expr, |name| self.allows(name)))
    }
}

/// Whether an inner node pattern's expressions (properties, inline WHERE,
/// and label expression) read only its own variable or variables already bound in `row`.
pub(super) fn reads_only_own_or_bound(np: &NodePattern, row: &Row) -> bool {
    let allowed = Allowed {
        own: np.variable.as_ref(),
        row,
    };
    if !allowed.all_exprs([np.properties.as_ref(), np.where_clause.as_ref()]) {
        return false;
    }
    let Some(le) = &np.label_expr else {
        return true;
    };
    let mut le_vars = HashSet::new();
    label_expr_vars(le, &mut le_vars);
    le_vars.iter().all(|name| allowed.allows(name.as_str()))
}

/// Whether every predicate in `exprs` is row-invariant over `binders`: each
/// expression is [`crate::eval::row_stable`] and its free variables are drawn
/// exclusively from `binders`. Shared by both [`super::rel_admission`] and
/// [`super::qpp_filter`] so the reach-cache invariance rule has one home.
pub(super) fn predicates_row_invariant<'a>(
    exprs: impl IntoIterator<Item = &'a Expr>,
    binders: &[&SmallName],
) -> bool {
    exprs.into_iter().all(|expr| {
        crate::eval::row_stable(expr)
            && all_vars_satisfy(expr, |name| binders.iter().any(|v| *v == name))
    })
}

/// Whether every collected name is `own` (when the element carries one)
/// or already bound in `row`.
pub(super) fn vars_read_only_own_or_bound(
    vars: &HashSet<String>,
    own: Option<&SmallName>,
    row: &Row,
) -> bool {
    let allowed = Allowed { own, row };
    vars.iter().all(|name| allowed.allows(name.as_str()))
}

/// Whether a relationship pattern's own inline predicates — its property
/// map and inline `WHERE` — read only the rel's own variable or names
/// already bound in `row` (ADR-0776).
pub(super) fn rel_predicates_admissible(rel: &RelPattern, row: &Row) -> bool {
    let allowed = Allowed {
        own: rel.variable.as_ref(),
        row,
    };
    allowed.all_exprs([rel.properties.as_ref(), rel.where_clause.as_ref()])
}
