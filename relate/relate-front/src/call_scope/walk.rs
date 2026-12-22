//! The CALL-scope statement walkers: the one clause dispatch both walks
//! ride (its [`WalkMode`] parameter carrying the strict scope-clause
//! binding policy and the lenient top-level one), its arm helpers
//! (`apply_with_to_scope`, `return_exports`, `apply_call_to_scope`), the
//! NEXT-chain and conditional-body recursion, the export walks that
//! collect a body's output names, the naked-CALL arm, and the top-level
//! statement walk that threads the one scope lifecycle — split from the
//! module root (the LABS-311 size gate) so the shared policy vocabulary
//! and the walkers stay one concern per file, with the file boundary
//! following the call graph: this file drives every walk, the module
//! root holds the policy helpers the arms read and the one lenient
//! boundary.
//!
//! The walk is unconditionally strict — every check runs on every
//! query. The one lenient spelling is the module root's
//! [`call_subquery_exports`](super::call_subquery_exports) boundary,
//! which discards the errors of a walk whose query the strict
//! top-level pass has already rejected.

use relate_error::{EngineError, ErrorKind};
use relate_model::HasSpan;
use relate_names::SmallName;
use relate_parser::{
    CallScope, CallSubqueryClause, Clause, ConditionalClause, ReturnClause, Statement, ValueClause,
    WithClause,
};

use super::{
    advance_scope, bind_call_exports, bind_pattern_vars_checked, check_and_insert,
    check_and_insert_pattern_var, check_brace_return_items_aliased,
    check_call_return_items_aliased, check_return_references, check_with_references,
    conditional_bodies, pass_through_var, reject_export_collision, reject_naked_call_shape,
    shadow_error, AliasPolicy,
};
use crate::ast::collect::{
    bind_new_value_names, check_expr_vars_defined, check_names_allowed, clause_introduced_names,
    projected_names, search_score_vars, union_chain,
};
use crate::ast::naming::effective_name;
use crate::ident_hash::{IdentBuildHasher, IdentHashSet};
use crate::output_vars::compute_subquery_output_vars;

/// The CALL-scope walk's one scope carrier: the four name dimensions the
/// body walks thread, mutated through the clause lifecycle instead of
/// parallel ad-hoc sets — the executor's `ExecScope` shape. The imports
/// are the shadow-check and star-exclusion boundary (VALUE constants
/// merge into them where a branch walk treats them as boundary names);
/// the carried names are the VALUE constants that survive a `WITH` that
/// does not project them; the bound names are the body's own
/// always-referenceable scope; the excluded names are still hidden from
/// `*`. The NEXT-stage carry (`walk_branch_seeded`'s parameter) is the
/// branch seed's own input, not a carrier dimension: it folds into
/// `bound` at the branch seed.
#[derive(Clone, Default)]
struct WalkScope {
    imported: IdentHashSet<SmallName>,
    carried: IdentHashSet<SmallName>,
    bound: IdentHashSet<SmallName>,
    excluded: IdentHashSet<SmallName>,
}

impl WalkScope {
    /// The branch seed, the one spelling: a branch body's initial
    /// `bound` is `imported ∪ carry`, its `excluded` the imports.
    fn branch(imported: &IdentHashSet<SmallName>, carry: &IdentHashSet<SmallName>) -> WalkScope {
        WalkScope {
            bound: branch_seed(imported, carry),
            excluded: imported.clone(),
            imported: imported.clone(),
            carried: IdentHashSet::default(),
        }
    }

    /// The naked-CALL arm's seed, the one spelling — the whole seeding
    /// policy in one constructor, no two-frame split: the inheritance the
    /// leading-import probe owns ([`super::leading_import`]: the
    /// caller's whole scope for an arm whose leading clause is a `WITH`,
    /// evaluated against the outer row; a fresh empty scope otherwise),
    /// merged with the body's statement-level VALUE constants (bound
    /// here, into an isolated carrier — the definitions evaluate at
    /// statement entry, before every clause, so they bind against
    /// nothing) — the constants join the arm's bound set through
    /// [`readd_carried`] and ride its carry. No call site touches the
    /// fields directly.
    fn arm(
        caller: &WalkScope,
        arm_clauses: &[Clause],
        body: &Statement,
    ) -> Result<WalkScope, EngineError> {
        let mut arm = if super::leading_import(arm_clauses).has_leading_with() {
            caller.clone()
        } else {
            WalkScope::default()
        };
        let mut body_defs = WalkScope::default();
        body_defs.bind_value_defs(&body.value_defs)?;
        readd_carried(&mut arm.bound, &body_defs.carried);
        arm.carried = body_defs.carried.clone();
        Ok(arm)
    }

    /// Bind a VALUE-definition list: the one admission fold over `bound`,
    /// the admitted names joining `carried` (the names a later `WITH`
    /// re-adds through [`readd_carried`]).
    fn bind_value_defs(&mut self, value_defs: &[ValueClause]) -> Result<(), EngineError> {
        bind_value_clauses(value_defs, &mut self.bound, &mut self.carried)
    }
}

pub(crate) fn bind_value_clauses(
    value_defs: &[ValueClause],
    scope: &mut IdentHashSet<SmallName>,
    sticky: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    let consts = bind_new_value_names(value_defs, scope)?;
    sticky.extend(consts);
    Ok(())
}

/// The seed for one branch level, including the VALUE constants that
/// level declares — the branch walk's central rule, one spelling for
/// every seed derivation in this file: the constants reference-check
/// against the level's incoming names (`base` plus `carry` — exactly the
/// names the branch body first sees), then layer onto `base`, so the
/// check seed and the walk seed cannot drift.
pub(crate) fn seeded_with_value_defs(
    value_defs: &[ValueClause],
    base: &IdentHashSet<SmallName>,
    carry: &IdentHashSet<SmallName>,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    let mut check = branch_seed(base, carry);
    let consts = bind_new_value_names(value_defs, &mut check)?;
    Ok(branch_seed(base, &consts))
}

/// The sticky-carry of the plain-set walkers, one spelling: after the
/// shared scope-lifecycle fold ([`advance_scope`]) rebuilds the scope,
/// the carried VALUE names ride back on top of it — a `WITH` that does
/// not project one never delists it.
pub(crate) fn readd_carried(
    scope: &mut IdentHashSet<SmallName>,
    carried: &IdentHashSet<SmallName>,
) {
    scope.extend(carried.iter().cloned());
}

/// The branch-seeding policy, the one spelling: a branch body's initial
/// scope is `imported ∪ carry` — the names an earlier NEXT stage declared
/// ride along as reference-visibility on top of the imported set (see
/// [`walk_branch_seeded`]'s doc for the CIP-213 semantics of `carry`) —
/// the one pre-sized union ([`super::union_name_sets`]).
fn branch_seed(
    imported: &IdentHashSet<SmallName>,
    carry: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    super::union_name_sets(imported, carry)
}

/// The CallSubquery arm's policy, one sibling helper beside
/// [`apply_with_to_scope`] so the walker stays a clause dispatch: the
/// nested call's exports plus its `REPORT STATUS AS` binding join the
/// body's scope, and a scoped body that *concludes* with a projecting
/// CALL exports the names in scope at that point, minus the still-hidden
/// imports (`CALL () { OPTIONAL CALL () { RETURN 1 AS data } }` exports
/// `data`). The clause's own refusals (the alias rule, the 42N3C shape)
/// run in the shared dispatch arm before this.
fn apply_call_to_scope(
    inner: &CallSubqueryClause,
    walk: &mut WalkScope,
    last: bool,
    sink: &mut dyn FnMut(IdentHashSet<SmallName>) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let exports = resolve_and_bind_call(inner, &mut walk.bound)?;
    if last && !exports.is_empty() {
        sink(star_visible(&walk.bound, &walk.excluded))?;
    }
    Ok(())
}

/// Which walk the one clause dispatch below runs under — the binding
/// policy it is parameterized by. One arm list ([`walk_clauses_dispatch`])
/// serves both, so the strict and the lenient walk can no longer
/// disagree about which checks a clause owes: a check the clause itself
/// is due lands once in the shared arm, and the refusals one of the two
/// hand-maintained ladders used to miss follow from the shared list.
enum WalkMode<'a> {
    /// A scope-clause body's strict walk: bindings go through the
    /// shadow-checked insert against the imports, the star exclusion is
    /// honored, a `RETURN`/`FINISH` exports through `sink`, a nested
    /// `CALL { … }` resolves through the shared binding core, and
    /// `carry` seeds the reference-visible names an earlier NEXT stage
    /// of the same body declared (see [`walk_branch_seeded`]'s doc).
    Scoped {
        carry: &'a IdentHashSet<SmallName>,
        sink: &'a mut dyn FnMut(IdentHashSet<SmallName>) -> Result<(), EngineError>,
    },
    /// A top-level or naked-CALL body's lenient walk: no imports exist
    /// for the shadow check to fire on and nothing is star-excluded, so
    /// bindings ride the lenient [`advance_scope`] fold and a `RETURN`
    /// checks its references without exporting; a naked `CALL { … }`
    /// gets its own full recursion here (its body sees the outer row).
    TopLevel,
}

/// The one clause dispatch both walks ride — the scope-clause body walk
/// ([`walk_branch_seeded`]) and the top-level walk ([`walk_top_level`])
/// share this arm list, parameterized by [`WalkMode`]'s binding policy,
/// instead of two hand-maintained ladders drifting apart. The checks a
/// clause owes in both policies — a row source's read check, the CALL
/// refusals, the one WITH policy ([`apply_with_to_scope`]) — land once
/// here; each arm's per-policy halves sit side by side, so a missing
/// one is visible on the page.
fn walk_clauses_dispatch(
    clauses: &[Clause],
    walk: &mut WalkScope,
    mut mode: WalkMode<'_>,
) -> Result<(), EngineError> {
    for (index, clause) in clauses.iter().enumerate() {
        let last = index + 1 == clauses.len();
        // An unlocated rejection from the clause's walk is located at the
        // clause (ADR-0867); a finer site inside has already claimed it.
        walk_one_clause(clause, last, walk, &mut mode)
            .map_err(|error| error.located(clause.span()))?;
    }
    Ok(())
}

/// The one place the walk's binding policy is chosen for a clause that
/// binds names: the strict (scope-clause) policy runs `strict`, which
/// shadow-checks and inserts; the lenient top-level policy advances the
/// scope by what the clause introduces ([`advance_scope`]).
fn bind_by_mode(
    mode: &WalkMode<'_>,
    walk: &mut WalkScope,
    clause: &Clause,
    strict: impl FnOnce(&mut WalkScope) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    match mode {
        WalkMode::Scoped { .. } => strict(walk),
        WalkMode::TopLevel => {
            advance_scope(&mut walk.bound, clause);
            Ok(())
        }
    }
}

/// One clause of [`walk_clauses_dispatch`]: the arm list itself.
fn walk_one_clause(
    clause: &Clause,
    last: bool,
    walk: &mut WalkScope,
    mode: &mut WalkMode<'_>,
) -> Result<(), EngineError> {
    match clause {
        Clause::Match(mc) => bind_by_mode(mode, walk, clause, |w| {
            bind_pattern_vars_checked(&mc.pattern, &w.imported, &mut w.bound)?;
            for sv in search_score_vars(mc) {
                check_and_insert_pattern_var(sv, &w.imported, &mut w.bound)?;
            }
            Ok(())
        })?,
        Clause::Merge(mc) => bind_by_mode(mode, walk, clause, |w| {
            bind_pattern_vars_checked(std::slice::from_ref(&mc.pattern), &w.imported, &mut w.bound)
        })?,
        Clause::Create(cc) => bind_by_mode(mode, walk, clause, |w| {
            bind_pattern_vars_checked(&cc.pattern, &w.imported, &mut w.bound)
        })?,
        Clause::Unwind(uw) => {
            // The row source reads only names already in scope
            // (both policies), then binds its alias under the
            // policy's own rule.
            check_expr_vars_defined(&uw.expr, &walk.bound)?;
            bind_by_mode(mode, walk, clause, |w| {
                check_and_insert(&uw.alias, &w.imported, &mut w.bound)
            })?;
        }
        // A `LOAD CSV` row variable is a body binding like an
        // `UNWIND` alias: its source expression reads only names
        // already in scope, then its alias is bound like any other
        // body binding — a later clause of the same scope-clause
        // body reads it.
        Clause::LoadCSV(lc) => {
            check_expr_vars_defined(&lc.source, &walk.bound)?;
            bind_by_mode(mode, walk, clause, |w| {
                check_and_insert(&lc.alias, &w.imported, &mut w.bound)
            })?;
        }
        // A static `USE` name (`neo4j`, `composite.constituent`) names a
        // graph, never a variable: the namespace resolution owns the name
        // (a database name is a 42N00 question, never a variable-
        // definedness one — ADR-0116 §3, and a live server accepts the
        // name under both `CALL { }` and `CALL () { }`), so no walk reads
        // it as a variable read. A *computed* graph expression
        // (`graph.byName(x)`) reads the body's names in the strict walk
        // only; at top level the lenient policy binds nothing and checks
        // nothing here.
        Clause::Use(uc) => bind_by_mode(mode, walk, clause, |w| {
            if uc.static_graph_name().is_none() {
                check_expr_vars_defined(&uc.graph_expr, &w.bound)?;
            }
            Ok(())
        })?,
        // The row-producing catalog commands (e.g. a SHOW clause, a
        // fresh row source like MATCH with no prior clauses) put
        // their effective output columns — YIELD'd, or the full
        // catalog's under a bare `YIELD *` — into scope for a later
        // clause in this same scope-clause body to reference, e.g.
        // `CALL () { SHOW FUNCTIONS YIELD name ...
        // RETURN collect(name) }`: one guard, the same catalog
        // classification the other scope walkers use.
        c if crate::show_columns::is_catalog_clause(c) => {
            // The ordered column `Vec` (not the set-typed
            // `clause_introduced_names` fold) fixes the shadow-error
            // order; `catalog_output_names` is the one point the
            // engine-generated column text is classified.
            bind_by_mode(mode, walk, clause, |w| {
                for v in crate::show_columns::catalog_output_names(c) {
                    check_and_insert(&v, &w.imported, &mut w.bound)?;
                }
                Ok(())
            })?;
        }
        Clause::With(wc) => {
            // The one WITH policy of this file ([`apply_with_to_scope`]),
            // shared by both walks: the reference pre-check, then the
            // scope rebuild with the carried VALUE constants re-added —
            // no imports and no star exclusion exist at top level, so
            // the policy's other gates stay inert there by construction.
            apply_with_to_scope(wc, walk)?;
        }
        Clause::CallSubquery(csq) => {
            if matches!(csq.origin, relate_parser::CallOrigin::BracedBlock) {
                check_brace_return_items_aliased(&csq.statement)?;
                match &mut *mode {
                    WalkMode::Scoped { .. } => {
                        let body_imported = seeded_with_value_defs(
                            &csq.statement.value_defs,
                            &IdentHashSet::default(),
                            &walk.bound,
                        )?;
                        let mut exported = IdentHashSet::default();
                        walk_scoped_stage_chain(
                            &csq.statement,
                            &body_imported,
                            &walk.bound,
                            None,
                            &mut |stage_export| {
                                exported.extend(stage_export);
                                Ok(())
                            },
                        )?;
                        walk.bound = exported;
                        walk.bound.extend(walk.imported.iter().cloned());
                    }
                    WalkMode::TopLevel => {
                        walk_union_chain(&csq.statement, walk.clone())?;
                        walk.bound = crate::output_vars::compute_subquery_output_vars_seeded(
                            &csq.statement,
                            &walk.bound,
                        )
                        .unwrap_or_default();
                    }
                }
            } else {
                // The refusals every CALL clause owes under both
                // policies — the alias rule and the 42N3C shape rule
                // alike; the branch ladder this dispatch replaced ran
                // only the first.
                check_call_return_items_aliased(&csq.statement)?;
                reject_naked_call_shape(csq)?;
                match &mut *mode {
                    WalkMode::Scoped { sink, .. } => {
                        apply_call_to_scope(csq, walk, last, &mut **sink)?;
                    }
                    WalkMode::TopLevel => match &csq.scope {
                        CallScope::None => walk_naked_call(csq, walk)?,
                        _ => {
                            resolve_and_bind_call(csq, &mut walk.bound)?;
                        }
                    },
                }
            }
        }
        Clause::Return(rc) => match &mut *mode {
            WalkMode::Scoped { sink, .. } => {
                let exported =
                    return_exports(rc, walk).map_err(|error| error.located(clause.span()))?;
                (sink)(exported)?;
            }
            WalkMode::TopLevel => check_return_references(rc, &walk.bound)?,
        },
        // The top-level `RETURN *` empty-scope rejection stays with
        // its own pass (its top-level wording), so the lenient
        // RETURN arm checks the non-star items only; a FINISH binds
        // nothing in either policy — the strict half's unit export
        // is the sink's to receive.
        Clause::Finish(_) => match &mut *mode {
            WalkMode::Scoped { sink, .. } => (sink)(IdentHashSet::default())?,
            WalkMode::TopLevel => {}
        },
        // CIP-135: [`walk_conditional_bodies`] owns the strict
        // walk's arm policy (including the sole-element invariant
        // the grammar gives it); the lenient walk recurses each
        // body as its own top-level chain.
        Clause::Conditional(cc) => match &mut *mode {
            WalkMode::Scoped { carry, sink } => {
                walk_conditional_bodies(cc, &walk.imported, carry, &mut **sink)?;
            }
            WalkMode::TopLevel => {
                for body in conditional_bodies(cc) {
                    walk_union_chain(body, walk.clone())?;
                }
            }
        },
        Clause::CallProcedure(cp) => {
            // Arguments evaluate against the clause's input, yields bind
            // through the shadow-checked insert (`walk.imported` is empty
            // at top level, so the shadow gate stays inert there by
            // construction — the same invariant `Clause::With` relies on),
            // and the trailing `WHERE` reads the post-yield scope.
            crate::ast::tree::walk_call_procedure_scoped(
                cp,
                &mut walk.bound,
                |bound, arg| check_expr_vars_defined(arg, bound),
                |bound, yields| {
                    for name in yields.effective_names() {
                        check_and_insert(&name, &walk.imported, bound)?;
                    }
                    Ok(())
                },
                |bound, expr| check_expr_vars_defined(expr, bound),
            )?;
        }
        // Every other clause kind's introduced names ride the one
        // accumulation policy (`clause_introduced_names`) through
        // the shadow-checked insert — every future binding kind —
        // so this dispatch never re-splits the canonical
        // introduction fold (a row source with an expression to
        // check gets its own arm above).
        other => bind_by_mode(mode, walk, other, |w| {
            for name in clause_introduced_names(other) {
                check_and_insert(&name, &w.imported, &mut w.bound)?;
            }
            Ok(())
        })?,
    }
    Ok(())
}

/// Walks one branch (`clauses`; callers handle `.union` chains themselves)
/// of a scope-clause CALL subquery body, seeding `local_scope` from
/// `imported` (plus `carry` when the caller has one). Invokes `sink` for
/// every `Clause::Return`/`Clause::Finish` encountered with the exported
/// name set that clause produces, enforcing the undefined-variable
/// checks, shadowing, and the star-exclusion `NoVariablesInScope`
/// rejection throughout.
///
/// `carry` seeds extra reference-visible names beyond `imported` -- used
/// by CIP-213's NEXT-chain handling, where a later stage's clauses must
/// see whatever an earlier stage in the *same* body declared (its own
/// bound/projected names), without those carried names being treated as
/// "imported from the outer scope" for shadow-checking or
/// star-exclusion purposes -- only genuine `imported`
/// names get that treatment; `carry` is purely reference-visibility.
fn walk_branch_seeded(
    clauses: &[Clause],
    walk: &mut WalkScope,
    carry: &IdentHashSet<SmallName>,
    sink: &mut dyn FnMut(IdentHashSet<SmallName>) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    walk_clauses_dispatch(clauses, walk, WalkMode::Scoped { carry, sink })
}

/// The exportable scope: the body's scope minus the still-star-excluded
/// imported names — the one projection `return_exports`'s star bound and
/// a concluding CALL's trailing export share. Pre-sized (ADR-0505 §4):
/// the filter can only shrink the set, so the source length is an upper
/// bound.
fn star_visible(
    scope: &IdentHashSet<SmallName>,
    excluded: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    let mut visible = IdentHashSet::with_capacity_and_hasher(scope.len(), IdentBuildHasher);
    visible.extend(
        scope
            .iter()
            .filter(|name| !excluded.contains(*name))
            .cloned(),
    );
    visible
}

/// The Return arm's export computation: the exported names (star
/// expansion minus the still-excluded names, plus every item's
/// effective name) and the strict star-with-empty-scope rejection.
fn return_exports(
    rc: &ReturnClause,
    walk: &WalkScope,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    check_return_references(rc, &walk.bound)?;
    // The star-visible bound is the incoming scope minus the still-
    // excluded names; the exported set is then the canonical
    // [`projected_names`] projection over that bound (a `*` passes the
    // bound through, every other item contributes its effective name).
    // The bound matters only for a `*` item, so a star-less RETURN
    // passes an empty bound and skips the filtered clone.
    let has_star = rc.items.iter().any(|i| i.all);
    let bound = if has_star {
        star_visible(&walk.bound, &walk.excluded)
    } else {
        IdentHashSet::default()
    };
    let exported = projected_names(&rc.items, &bound);
    if has_star && exported.is_empty() {
        return Err(EngineError::semantic(
            ErrorKind::NoVariablesInScope,
            "RETURN * is not allowed when there are no variables in scope",
        ));
    }
    Ok(exported)
}

/// The WITH arm's named policies, one sibling helper so the walker stays
/// a clause dispatch (LABS-518): the reference pre-check (every
/// referenced name visible), the imported-name-redeclaration check, the
/// star-exclusion promotion, and the always-referenceable scope rebuild
/// over [`projected_names`] — the one WITH scope rebuild of this file:
/// the scope-clause bodies' dispatch arm and the top-level walk's arm
/// both route through it (a top-level body has no imports and nothing
/// star-excluded, so only the projection and the VALUE-const carry
/// apply), so the two walks' rebuilds cannot drift.
fn apply_with_to_scope(wc: &WithClause, walk: &mut WalkScope) -> Result<(), EngineError> {
    // The WITH's own output names over the incoming scope: computed once,
    // read by the reference pre-check and the scope rebuild below.
    let projected = projected_names(&wc.items, &walk.bound);
    check_with_references(wc, &walk.bound, &projected)?;

    // A non-pass-through item whose output name equals an imported name
    // is a forbidden redeclaration — a bare `WITH a` or a redundant
    // self-alias `WITH a AS a` of an imported name is not one.
    for item in wc.items.iter().filter(|i| !i.all) {
        if let Some(name) = effective_name(item) {
            if walk.imported.contains(&name)
                && pass_through_var(item, AliasPolicy::AllowSelfAlias).is_none()
            {
                return Err(name.with_str(shadow_error));
            }
        }
    }

    // Star promotion: only when this WITH consists *solely* of bare
    // pass-throughs of currently-excluded names do those names become
    // star-visible. The `Option<Vec>` collect is the totality test —
    // `None` already means some item is not a bare pass-through (a `*`
    // item classifies to `None`), so bundling with a `*`, a computed
    // expression or a fresh binding disqualifies promotion exactly as
    // the CIP-218 `WITH * , x` example requires.
    let promotions: Option<Vec<&SmallName>> = wc
        .items
        .iter()
        .map(|i| pass_through_var(i, AliasPolicy::BareOnly))
        .collect();
    if let Some(promotions) = promotions {
        if promotions.iter().all(|v| walk.excluded.contains(v)) {
            for v in promotions {
                walk.excluded.remove(v);
            }
        }
    }

    // The star projection is [`projected_names`] (a `*` item passes the
    // incoming local scope through, every other item contributes its
    // effective name) plus the two stickiness rules: the imported names
    // stay referenceable, and so do the carried VALUE constants (a `WITH`
    // that does not project one never delists it).
    let mut new_scope = projected;
    new_scope.extend(walk.imported.iter().cloned()); // import stickiness
    readd_carried(&mut new_scope, &walk.carried); // VALUE-const carry
    walk.bound = new_scope;
    Ok(())
}

/// The one CALL-clause binding core both CallSubquery walks share: the
/// clause's exports (strictly resolved) plus its `REPORT STATUS AS`
/// binding join the enclosing scope, and the exports are handed back for
/// the caller's own policy (a concluding CALL's projection).
fn resolve_and_bind_call(
    csq: &CallSubqueryClause,
    scope: &mut IdentHashSet<SmallName>,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    let exports = resolve_nested_call(csq, scope)?;
    bind_call_exports(scope, csq, exports.clone());
    Ok(exports)
}

/// Resolves and validates a (possibly nested) `CALL (...) { ... }`
/// clause, returning the set of names it exports back into the
/// enclosing scope. For a naked (`CallScope::None`) nested call, falls
/// back to the lenient `compute_subquery_output_vars` — a naked call
/// nested inside a scope-clause body adds no import semantics of its
/// own, and the top-level walk gives naked bodies their own full
/// recursion.
pub(super) fn resolve_nested_call(
    csq: &CallSubqueryClause,
    outer_scope: &IdentHashSet<SmallName>,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    let imported = resolve_import_set(&csq.scope, outer_scope)?;
    match imported {
        None => Ok(compute_subquery_output_vars(&csq.statement).unwrap_or_default()),
        Some(imported) => branch_exports_with_union(&csq.statement, &imported, outer_scope),
    }
}

/// Resolves the import set a scope clause declares (`CALL (a, b) { … }`,
/// `CALL (*) { … }`): `Some` holds the names (which must all be
/// variables bound in the enclosing query immediately before this CALL),
/// `None` for a naked `CALL { ... }` (no new restrictions -- the legacy
/// importing-WITH behavior is unaffected by this module).
fn resolve_import_set(
    scope: &CallScope,
    outer_scope: &IdentHashSet<SmallName>,
) -> Result<Option<IdentHashSet<SmallName>>, EngineError> {
    match scope {
        CallScope::None => Ok(None),
        CallScope::Wildcard => Ok(Some(outer_scope.clone())),
        // Every imported name must exist in the outer scope (the canonical
        // fold; the reported offender is sorted-first, like every leaf).
        CallScope::Vars(names) => {
            // Pre-sized (ADR-0505 §4): the import list's length is the
            // exact final size.
            let mut imported: IdentHashSet<SmallName> =
                IdentHashSet::with_capacity_and_hasher(names.len(), IdentBuildHasher);
            imported.extend(names.iter().cloned());
            check_names_allowed(&imported, |n| outer_scope.contains(n))?;
            Ok(Some(imported))
        }
    }
}

/// Computes the union of every branch's (this statement plus its `UNION`
/// chain) exported names for a scope-clause body, enforcing that no
/// exported name may collide with `outer_scope`.
///
/// Each stage of a `NEXT` chain is a `UNION` chain of arms; [`walk_scoped_stage_chain`]
/// walks all arms of a stage before advancing to `stage.next`, mirroring
/// the runtime handoff.
fn branch_exports_with_union(
    stmt: &Statement,
    imported: &IdentHashSet<SmallName>,
    outer_scope: &IdentHashSet<SmallName>,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    // The statement-level VALUE definitions fold into the seed every arm
    // of the chain starts from (they scope over all of them); each arm's
    // own arm definitions are the callee's fold.
    let body_imported =
        seeded_with_value_defs(&stmt.value_defs, imported, &IdentHashSet::default())?;
    let mut exported = IdentHashSet::default();
    walk_scoped_stage_chain(
        stmt,
        &body_imported,
        &IdentHashSet::default(),
        Some(outer_scope),
        &mut |stage_export| {
            exported.extend(stage_export);
            Ok(())
        },
    )?;
    Ok(exported)
}

/// One scoped `NEXT` chain's walk, stage by stage: for each stage, walks
/// every arm in `union_chain(stage)` (folding each arm's `arm_value_defs`
/// into its walk seed), collects the stage's exports across its arms, and
/// then either hands its projection to the following `stage.next` as
/// `carry` — an earlier stage's export is consumed by the next stage, not
/// exposed to the enclosing scope — or, for the final stage, checks export
/// collision against `outer_scope` (when present) and forwards the final
/// stage's exports to `sink`. Shared by [`branch_exports_with_union`],
/// [`walk_conditional_bodies`], and braced composite arms.
fn walk_scoped_stage_chain(
    stage: &Statement,
    imported: &IdentHashSet<SmallName>,
    carry: &IdentHashSet<SmallName>,
    outer_scope: Option<&IdentHashSet<SmallName>>,
    sink: &mut dyn FnMut(IdentHashSet<SmallName>) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let mut stage_export: IdentHashSet<SmallName> = IdentHashSet::default();
    for arm in union_chain(stage) {
        let arm_imported = seeded_with_value_defs(&arm.arm_value_defs, imported, carry)?;
        let mut arm_walk = WalkScope::branch(&arm_imported, carry);
        walk_branch_seeded(&arm.clauses, &mut arm_walk, carry, &mut |exports| {
            stage_export.extend(exports);
            Ok(())
        })?;
    }
    match &stage.next {
        Some(next) => {
            if outer_scope.is_some() {
                reject_export_collision(stage, &stage_export, imported)?;
            }
            let next_imported = seeded_with_value_defs(&next.value_defs, imported, &stage_export)?;
            walk_scoped_stage_chain(next, &next_imported, &stage_export, outer_scope, sink)
        }
        None => {
            if let Some(outer) = outer_scope {
                reject_export_collision(stage, &stage_export, outer)?;
            }
            sink(stage_export)
        }
    }
}

fn walk_conditional_bodies(
    cc: &ConditionalClause,
    imported: &IdentHashSet<SmallName>,
    carry: &IdentHashSet<SmallName>,
    sink: &mut dyn FnMut(IdentHashSet<SmallName>) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let seed = branch_seed(imported, carry);
    for branch in &cc.branches {
        check_expr_vars_defined(&branch.predicate, &seed)?;
    }
    for body in conditional_bodies(cc) {
        let body_imported = seeded_with_value_defs(&body.value_defs, imported, carry)?;
        walk_scoped_stage_chain(body, &body_imported, carry, None, sink)?;
    }
    Ok(())
}

/// Strict, top-level entry point: recursively validates every
/// `CALL (...) { ... }` clause anywhere in `stmt` (including inside naked
/// `CALL { ... }` bodies and UNION chains, at arbitrary nesting depth).
pub fn validate_call_scope_clauses(stmt: &Statement) -> Result<(), EngineError> {
    walk_union_chain(stmt, WalkScope::default())
}

/// Walk one statement plus its whole `UNION` chain at top level: the one
/// spelling of the chain cursor the naked-CALL arm and both Conditional
/// bodies consult.
fn walk_union_chain(stmt: &Statement, mut base: WalkScope) -> Result<(), EngineError> {
    base.bind_value_defs(&stmt.value_defs)?;
    for s in union_chain(stmt) {
        walk_top_level(s, base.clone())?;
    }
    Ok(())
}

/// The naked `CALL { … }` arm of the top-level walk: recurse into the body
/// (to catch a nested scope-clause CALL; a naked call adds no whole-row
/// visibility restriction, the body still sees the outer row), then
/// reject an *export* that collides with the outer scope, and bind the
/// exports into the caller's scope.
///
/// 3.3(f): a naked `CALL { ... }` whose terminal projection exports a name
/// already bound in the outer scope collides when its row is joined back
/// into the outer row -- a compile-time error, verbatim from live Neo4j
/// Cypher 25: `WITH 5 AS x CALL { RETURN 1 AS x }` raises "Variable `x`
/// already declared in outer scope" (SyntaxError / VariableAlreadyBound).
///
/// Each arm's seed is the one [`WalkScope::arm`] constructor: the
/// inheritance the leading-import probe decides, merged with the body's
/// statement-level VALUE constants (which scope over every arm of the
/// chain, bound against nothing at their statement-entry position).
fn walk_naked_call(csq: &CallSubqueryClause, walk: &mut WalkScope) -> Result<(), EngineError> {
    for arm in union_chain(&csq.statement) {
        let arm_walk = WalkScope::arm(walk, &arm.clauses, &csq.statement)?;
        walk_top_level(arm, arm_walk)?;
    }
    let exports = super::call_subquery_exports(csq, &walk.bound);
    reject_export_collision(super::terminal_stage(&csq.statement), &exports, &walk.bound)?;
    bind_call_exports(&mut walk.bound, csq, exports);
    Ok(())
}

/// Walk one statement's own clauses (no `UNION` chain — [`walk_union_chain`]
/// owns the cursor over the chain, so no statement is walked twice), at
/// the lenient policy of the one clause dispatch
/// ([`walk_clauses_dispatch`]'s [`WalkMode::TopLevel`]): bindings ride
/// the one sound name-scope lifecycle ([`advance_scope`]'s accumulation
/// policy), and its `WITH` and `RETURN` arms add the strict reference
/// checks the scope-clause bodies run ([`check_with_references`]' item
/// and `WHERE` resolution, [`check_non_star_items_defined`]'s item
/// resolution): an unbound name in a projection item — including one
/// inside the operand a boolean constant fold later discards, which the
/// planner's post-lowering binder can no longer see — is the
/// compile-time `UndefinedVariable` here. Top-level and naked-CALL
/// bodies have no scope-clause imports, so no redeclaration can fire
/// and no name is ever star-excluded; the checks are read-only, the
/// rebuild stays [`advance_scope`]'s one spelling. The top-level
/// `RETURN *` empty-scope rejection stays with its own pass (its
/// top-level wording), so the lenient `RETURN` arm checks the non-star
/// items only. A naked `CALL` gets the full walk recursion in the
/// dispatch's own arm (its body sees the outer row), while a
/// scope-clause CALL resolves through the shared [`resolve_and_bind_call`]
/// binding core.
fn walk_top_level(stmt: &Statement, mut walk: WalkScope) -> Result<(), EngineError> {
    walk.bind_value_defs(&stmt.arm_value_defs)?;
    check_brace_return_items_aliased(stmt)?;
    walk_clauses_dispatch(&stmt.clauses, &mut walk, WalkMode::TopLevel)
}
