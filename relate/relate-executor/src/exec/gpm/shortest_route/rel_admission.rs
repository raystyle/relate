//! The route's per-relationship admission (ADR-0776): the pattern's own
//! rel property map and inline `WHERE`, plus the function spellings'
//! clause conjuncts that lower as universal per-relationship folds,
//! compiled once per route behind one memo — the predicate the shared
//! search's hop reader consults, so every search applies it during the
//! search instead of enumerating trails to decide it at completion.
//! Split out at the trail_walk precedent so route.rs stays under the
//! repo's 1k-line ceiling.

use std::collections::HashSet;

use relate_core::{RelId, Result};
use relate_ir::{Expr, PathPattern, QuantifierKind, RelPattern};

use crate::ctx::ExecCtx;
use crate::eval::{expr_vars, predicate_holds};
use crate::pattern_walk::{rel_inline_where_ok, rel_predicate_row, rel_props_ok};
use crate::row::Row;
use crate::shortest::RelAdmission;

use super::filters::PathFilter;
use super::guard::Shape;
use super::predicate_scope::{predicates_row_invariant, vars_read_only_own_or_bound};
use super::{memoised_verdicts, RouteCaches};

/// Which universal fold a lowered conjunct is (ADR-0776): the
/// per-relationship verdict it admits — `all` an exactly-true body,
/// `none` an exactly-false one. A null body admits nothing: the fold's
/// own verdict is null there, which drops the row, so the edge may not
/// open a trail the search could ride.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Universal {
    All,
    None,
}

/// One lowered clause conjunct (ADR-0776): a universal per-relationship
/// fold — `none`/`all` over the path's relationship list — with the
/// fold variable and the body it reads beside it. The admission answers
/// the body per relationship through the quantifier's own three-valued
/// policy, which the fold's universal makes exactly the fold's own
/// verdict over a trail.
struct LoweredFold<'a> {
    /// The fold's iteration variable, bound to each relationship's stub
    /// in turn — the same per-member rebinding the completion check's
    /// quantified-rel arm applies.
    ident: relate_names::SmallName,
    /// The fold's body, read over that binding.
    body: &'a Expr,
    /// Which universal the conjunct spells.
    kind: Universal,
}

/// What the route compiled from its pattern and its clause: the
/// admission (when either source contributed) and the path filter with
/// the lowered clause conjuncts taken out (`None` when the filter
/// emptied or was absent) — the filter is re-formed at its one reader,
/// never threaded through positional indices the caller must keep
/// aligned.
pub(super) struct Prepared<'a> {
    pub(super) admission: Option<RelAdmission<'a>>,
    pub(super) filter: Option<PathFilter<'a>>,
}

/// Compile the route's per-relationship admission: the pattern's own
/// property map and inline `WHERE` (guard-admitted — decidable per
/// relationship, [`super::guard`]'s one home for that decision), plus
/// the clause conjuncts that lower as universal per-relationship folds.
/// `None` when neither source contributed: the search admits every
/// relationship, as before ADR-0776.
///
/// Which conjuncts may lower is the filter's own clause partition, not a
/// spelling re-ask here: [`super::filters`] classified the conjuncts
/// once, and the pattern's own inline predicates are the other
/// partition — per-arrival, never lowered.
pub(super) fn prepare<'a>(
    ctx: ExecCtx<'a>,
    path: &'a PathPattern,
    shape: &Shape<'a>,
    row: &Row,
    caches: &RouteCaches,
    filter: Option<PathFilter<'a>>,
) -> Prepared<'a> {
    let rel = shape.rel;
    let has_pattern_part = rel.properties.is_some() || rel.where_clause.is_some();
    let mut folds = Vec::new();
    let mut filter = filter;
    if let Some(filter) = &mut filter {
        filter
            .clause
            .retain(|conjunct| match lower_fold(conjunct, path, rel, row) {
                Some(fold) => {
                    folds.push(fold);
                    false
                }
                None => true,
            });
    }
    // The one re-formation rule: the survivors through the filter's own
    // constructor, so a lowered-out filter's absence is the type's
    // decision, never a re-derived one.
    filter = filter.and_then(|kept| PathFilter::new(kept.clause, kept.inline, kept.scope));
    let admission = if !has_pattern_part && folds.is_empty() {
        None
    } else {
        Some(build(ctx, rel, row, caches.next_admission_id(), folds))
    };
    Prepared { admission, filter }
}

/// Compile the check and its memo.
fn build<'a>(
    ctx: ExecCtx<'a>,
    rel: &'a RelPattern,
    row: &Row,
    id: u64,
    folds: Vec<LoweredFold<'a>>,
) -> RelAdmission<'a> {
    // Row-invariance — the reach cache's `Shared` key (ADR-0776) —
    // holds when every contributed predicate reads only its own
    // variable: parameters need no row, a row-bound name does.
    let row_invariant = own_vars_only(rel, &folds);
    let row = row.clone();
    let check = memoised_verdicts(move |rid: RelId| {
        Ok(rel_props_ok(ctx.graph, rid, rel, &row, ctx.params)?
            && rel_where_holds(ctx, &row, rel, rid)?
            && folds_hold(ctx, &row, &folds, rid)?)
    });
    RelAdmission::new(check, row_invariant, id)
}

/// Whether every contributed predicate reads only its own variable —
/// the pattern's over its rel variable, each fold's over its iteration
/// variable, both through the guard's own-name rule — and every one is
/// row-stable. The admission then reads only parameters and behaves
/// identically on every row, so one route's reach sets are valid for
/// every row of the clause. (The guard's own-or-**bound** rule is the
/// decidability question; this is the narrower invariance one, so the
/// tails differ.)
///
/// Each source is checked against **its own** binder, never a pooled
/// union: a fold's iteration variable may shadow a row-bound name the
/// pattern's predicate reads, and the union would excuse that read,
/// marking a row-varying admission row-invariant and letting one row's
/// reach set answer another row's pairs. (Today's grammar keeps the two
/// sources on disjoint spellings — the function forms admit no
/// quantified pattern predicate — so the pooled excuse has no reachable
/// spelling; the per-binder check holds regardless, for the day a
/// spelling admits both.) A nondeterministic call or scope-bearing form
/// ([`crate::eval::row_stable`]) is likewise row-varying: its verdicts
/// differ per row, so its reach sets cannot be shared.
fn own_vars_only(rel: &RelPattern, folds: &[LoweredFold<'_>]) -> bool {
    let rel_binders = rel.variable.as_ref().map(|v| [v]);
    let pattern_ok = predicates_row_invariant(
        [rel.properties.as_ref(), rel.where_clause.as_ref()]
            .into_iter()
            .flatten(),
        rel_binders.as_ref().map_or(&[], <[_; 1]>::as_slice),
    );
    pattern_ok
        && folds
            .iter()
            .all(|fold| predicates_row_invariant(std::iter::once(fold.body), &[&fold.ident]))
}

/// The pattern's inline rel `WHERE` over one relationship — the strict
/// read: the guard admitted the predicate as decidable per relationship
/// (its free variables are the rel's own and row-bound names), so an
/// unbound name cannot arise and no readiness deferral is needed. The
/// absent gate and the stub row are the shared per-edge spelling
/// (`rel_inline_where_ok`); the GPM walk's deferring read of the same
/// gate is its own completion-check seam.
fn rel_where_holds(ctx: ExecCtx<'_>, row: &Row, rel: &RelPattern, rid: RelId) -> Result<bool> {
    rel_inline_where_ok(ctx.graph, row, rel, rid, |predicate_row, predicate| {
        predicate_holds(ctx.graph, predicate_row, predicate, ctx.params)
    })
}

/// One relationship against every lowered fold: the fold variable bound
/// to the relationship's stub in a clone of the input row — the
/// per-member iteration semantics — with the body answered through the
/// quantifier's own three-valued policy: `all` admits an exactly-true
/// body, `none` an exactly-false one, and a null body admits nothing
/// (the fold's verdict is null there, which drops the row).
fn folds_hold(ctx: ExecCtx<'_>, row: &Row, folds: &[LoweredFold<'_>], rid: RelId) -> Result<bool> {
    for fold in folds {
        let iteration = rel_predicate_row(ctx.graph, row, Some(&fold.ident), rid);
        let body = crate::eval::eval(ctx.graph, &iteration, fold.body, ctx.params)?;
        let verdict = crate::eval::bool_or_null(&body, "quantifier WHERE")?;
        let admitted = match fold.kind {
            Universal::All => verdict == Some(true),
            Universal::None => verdict == Some(false),
        };
        if !admitted {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether one path-filter conjunct is a universal per-relationship
/// fold the admission can answer (ADR-0776): `none`/`all` over exactly
/// the pattern's relationships — `relationships(<path name>)` or the
/// pattern's relationship-list variable — with a body reading only the
/// fold variable and names already bound in the row. `Some` carries the
/// fold; `None` keeps the conjunct in the path filter, which decides it
/// per completed trail.
fn lower_fold<'a>(
    conjunct: &'a Expr,
    path: &PathPattern,
    rel: &RelPattern,
    row: &Row,
) -> Option<LoweredFold<'a>> {
    let Expr::Quantifier {
        kind,
        ident,
        list,
        predicate,
    } = conjunct
    else {
        return None;
    };
    let kind = match kind {
        QuantifierKind::All => Universal::All,
        QuantifierKind::None => Universal::None,
        // Existential and exactly-one folds are not edge admission:
        // lowering them would answer a different question.
        QuantifierKind::Any | QuantifierKind::Single => return None,
    };
    // The list must be exactly the pattern's relationships: the path
    // function over one of the pattern's own path names, or the
    // pattern's relationship-list variable (which the trail binds as
    // that same list).
    let over_pattern_rels = match list.as_ref() {
        Expr::Function { name, args, .. } if name == "relationships" && args.len() == 1 => {
            matches!(&args[0], Expr::Variable(p) if path.path_names().any(|n| n == p))
        }
        Expr::Variable(r) => rel.variable.as_ref() == Some(r),
        _ => false,
    };
    if !over_pattern_rels {
        return None;
    }
    let mut vars = HashSet::new();
    expr_vars(predicate, &mut vars);
    if !vars_read_only_own_or_bound(&vars, Some(ident), row) {
        return None;
    }
    Some(LoweredFold {
        ident: ident.clone(),
        body: predicate,
        kind,
    })
}
