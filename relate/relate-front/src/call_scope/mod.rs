//! The `CALL (...) { ... }` variable scope clause + `RETURN *`
//! exclusion, shared between `validate.rs` (compile-time reference
//! visibility, shadowing and star-exclusion checks) and `engine.rs`
//! (execution: scoped row seeding, always-referenceable import
//! reinjection, star-exclusion filtering).
//!
//! Core model: a scope-clause `CALL (...) { ... }` body is walked clause by
//! clause, threading two sets alongside the ordinary projected columns:
//!
//! - `imported`: the fixed set of variable names the scope clause pulled in
//!   (from `CallScope::Vars`/`Wildcard`), constant for the whole body.
//! - `excluded`: the subset of `imported` that star exclusion still hides
//!   from a `RETURN *`/`WITH *` star expansion -- initially all of
//!   `imported`, and removed from (i.e. "promoted" to star-visible) only
//!   when a `WITH` clause consists *solely* of bare pass-through references
//!   to already-excluded imported names (mirroring the reference
//!   `WITH a` example). A name bundled into a larger WITH item list
//!   alongside anything else (a computed expression, a fresh binding, or a
//!   `*`) is not promoted -- matching the observed (if not fully
//!   doc-justified) Neo4j behavior in the nested-scope-subquery case, where
//!   an inner CALL's imported variable resurfaces via a `WITH x, y, z`
//!   pass-through mixed with newly-computed names without tripping the
//!   export-collision check.
//!
//! `imported` is also *always* layered back on top of the ordinary
//! projected scope after every clause (a globally referenced import
//! cannot be delisted by a later WITH), independent of `excluded`.
//!
//! The module is one family split across two files (the LABS-311 size
//! gate): this root holds the shared policy vocabulary (the collision,
//! binding and item-reference checks every walker reads) and the one
//! lenient boundary, while `walk` holds the statement walkers, their arm
//! policies and the export walks that collect a body's output names —
//! the file boundary follows the call graph, the walkers drive
//! everything below them.

use relate_error::{EngineError, ErrorKind};
use relate_model::Spanned;
use relate_names::SmallName;

use relate_parser::{
    CallScope, CallSubqueryClause, Clause, ConditionalClause, Expr, PatternPath, ReturnClause,
    ReturnItem, Statement, WithClause,
};

use crate::ast::collect::{
    check_expr_vars_defined, clause_introduced_names, pattern_vars, projected_names, union_chain,
};
use crate::ast::naming::{item_needs_alias, item_variable};
use crate::ident_hash::{IdentBuildHasher, IdentHashSet};

mod walk;

pub use walk::validate_call_scope_clauses;
pub(crate) use walk::{bind_value_clauses, readd_carried, seeded_with_value_defs};

/// CIP-141 "legacy importing WITH": `CALL { WITH a, b ... }` (no scope-clause
/// parens) is the pre-CIP-141 idiom for correlating outer variables into a
/// subquery — a bare WITH of plain, unaliased variable references as the
/// subquery's very first clause. When the subquery's terminal projection
/// re-exposes one of those imported names, the CALL block's output column
/// collides with the already-bound outer variable on the join back
/// (per CIP-218: Neo4j rejects this with "already declared in outer scope").
/// `WITH *` alone is also a valid legacy importing form — it pulls in every
/// outer variable, same as naming them all explicitly (interaction [3]) —
/// and is the one predicate that picks both the import set and the seeded
/// output computation.
///
/// The legacy-importing form a subquery's leading WITH takes: a lone `*`
/// item imports every outer variable, a list of plain unaliased variable
/// references imports exactly those, and any other shape is not the
/// legacy form. Classified once, so the imported set and the seeded vs.
/// unseeded output computation follow one match — not a bool plus an
/// `Option` that silently degrades into "not the legacy form".
pub(crate) enum LegacyImportForm {
    Star,
    Named(IdentHashSet<SmallName>),
}

/// The alias policy a pass-through check runs under: star promotion
/// accepts bare pass-throughs only, while the redeclaration check and
/// legacy importing `WITH` also accept the redundant self-alias — the
/// module's subtlest invariant, named at the type level so each call site
/// states its own policy.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AliasPolicy {
    /// `WITH a` — no alias.
    BareOnly,
    /// `WITH a` or the redundant self-alias `WITH a AS a`.
    AllowSelfAlias,
}

/// One WITH item's pass-through variable under `policy`: the item's
/// variable under its own output name when the item is a pass-through
/// the policy accepts, `None` otherwise. The variable test reads
/// [`item_variable`] — paren-transparent (LABS-1615/1616): a `WITH (a)`
/// item is the bare variable `a`, exactly like its unparenthesized
/// spelling.
pub(super) fn pass_through_var(item: &ReturnItem, policy: AliasPolicy) -> Option<&SmallName> {
    let v = item_variable(item)?;
    match item.alias.as_ref() {
        None => Some(v),
        Some(a) if policy == AliasPolicy::AllowSelfAlias && a == v => Some(v),
        _ => None,
    }
}

/// Classify a leading WITH's items into the legacy-importing form above,
/// or `None` when it is not one (a renaming alias, a non-variable item,
/// or an empty list). Delegates to [`pass_through_var`] with
/// [`AliasPolicy::AllowSelfAlias`] — paren-transparent (LABS-1615/1616)
/// and accepting identity aliases (`WITH a AS a`) alongside bare variables
/// (`WITH a`). A star item is the `ExprKind::Star` marker and cannot match
/// the variable arm, so the AST invariant (`all` ⇒ `Star`) needs no
/// explicit guard here.
fn legacy_import_form(items: &[ReturnItem]) -> Option<LegacyImportForm> {
    if items.len() == 1 && items[0].all {
        return Some(LegacyImportForm::Star);
    }
    let mut named = IdentHashSet::default();
    for item in items {
        named.insert(pass_through_var(item, AliasPolicy::AllowSelfAlias)?.clone());
    }
    (!named.is_empty()).then_some(LegacyImportForm::Named(named))
}

/// The import form a subquery body's leading clause takes, USE-skipping:
/// the one home of "how does this body start" — the CALL-scope boundary
/// both the constraints walk's CALL seed and the CIP-218 collision check
/// (`validate::scope`) read. One three-state vocabulary, not an `Option`
/// over an enum with an inert arm: a body whose first non-`USE` clause
/// is not a `WITH` imports nothing; a `WITH` that is not the legacy
/// importing form is an ordinary leading projection, still evaluated
/// against the outer row, so the walk seeds the outer scope beneath it;
/// the legacy form (a lone `*` or a list of plain unaliased variables)
/// imports outer names, and a terminal re-exposure of one is the CIP-218
/// collision.
pub(crate) enum LeadingImport {
    /// The body's first non-`USE` clause is not a `WITH` (or the body is
    /// empty): nothing is imported.
    NoImport,
    /// An ordinary leading `WITH`: evaluated against the outer row, but
    /// not the legacy importing form.
    OrdinaryWith,
    /// The legacy importing form ([`LegacyImportForm`]).
    Legacy(LegacyImportForm),
}

impl LeadingImport {
    /// Whether the body's leading clause is a `WITH` at all (either
    /// form) — the fact the naked-CALL arm's inheritance probe reads:
    /// a leading `WITH` evaluates against the outer row, so the arm
    /// starts from the caller's scope beneath it.
    pub(crate) fn has_leading_with(&self) -> bool {
        !matches!(self, LeadingImport::NoImport)
    }
}

/// Classify a subquery body's leading import, USE-skipping, through the
/// one [`LeadingImport`] vocabulary above — the shared probe of the
/// constraints walk's CALL seed and the CIP-218 collision check.
pub(crate) fn leading_import(clauses: &[Clause]) -> LeadingImport {
    let Some(first) = clauses
        .iter()
        .find(|clause| !matches!(clause, Clause::Use(_)))
    else {
        return LeadingImport::NoImport;
    };
    let Clause::With(first) = first else {
        return LeadingImport::NoImport;
    };
    match legacy_import_form(&first.items) {
        Some(form) => LeadingImport::Legacy(form),
        None => LeadingImport::OrdinaryWith,
    }
}

/// A `CALL { … }` body arm's starting scope, one value: the names the
/// arm starts from and how they survive a body `WITH` — the mode as a
/// type, so no call site can invent a third interpretation of it.
pub(crate) struct ArmSeed {
    /// The names the arm's first clause sees.
    pub(crate) names: IdentHashSet<SmallName>,
    /// The arm's visibility mode.
    pub(crate) boundary: ArmBoundary,
}

/// How an arm's starting names survive a body `WITH` (see [`ArmSeed`]).
pub(crate) enum ArmBoundary {
    /// The names stay visible for the whole body — a scope clause's
    /// imports (REL8-2023 issue 51); a later `WITH` dropping one is not
    /// a leak, and the planner's binder owns unimported names there.
    Sticky,
    /// The names end at the next `WITH` — a naked arm's leading
    /// importing `WITH` is an ordinary projection, and an outer name
    /// read past that boundary is the leak the carrier's boundary rule
    /// rejects.
    ImportingWith,
}

/// The CALL-scope import model's per-arm classification, one home beside
/// [`leading_import`]: the [`ArmSeed`] a `CALL { … }` body's arm starts
/// from, over the caller's names.
pub(crate) fn arm_seed(
    scope: &CallScope,
    arm_clauses: &[Clause],
    caller_names: &IdentHashSet<SmallName>,
) -> ArmSeed {
    match scope {
        // A scope clause's imports stay visible for the whole body,
        // so a later WITH dropping one is not a leak; the planner's
        // binder owns unimported names there.
        CallScope::Vars(vars) => ArmSeed {
            names: vars.iter().cloned().collect(),
            boundary: ArmBoundary::Sticky,
        },
        CallScope::Wildcard => ArmSeed {
            names: caller_names.clone(),
            boundary: ArmBoundary::Sticky,
        },
        // The importing WITH is evaluated against the outer row and
        // then replaces the scope; an arm without one imports nothing,
        // and an outer name read past either boundary is the leak the
        // carrier's boundary rule rejects. The leading import is the
        // one USE-skipping probe ([`leading_import`]), the same value
        // the CIP-218 collision check reads.
        CallScope::None => ArmSeed {
            names: if leading_import(arm_clauses).has_leading_with() {
                caller_names.clone()
            } else {
                IdentHashSet::default()
            },
            boundary: ArmBoundary::ImportingWith,
        },
    }
}

/// The `REPORT STATUS AS <var>` binding a CALL subquery's trailing `IN
/// TRANSACTIONS` production adds to the enclosing scope (CIP-30): the
/// one extraction every reader of the binding shares — this module's
/// [`bind_call_exports`] arms and the two `validate` walkers that bind
/// it into their own carriers. Newness of the name is
/// `validate_variable_types`'s check; this is only the visibility.
pub(crate) fn status_binding(csq: &CallSubqueryClause) -> Option<&SmallName> {
    csq.in_transactions
        .as_ref()
        .and_then(|cit| cit.report_status.as_ref())
}

/// What a CALL subquery clause adds to the enclosing scope: its body's
/// exports plus the `REPORT STATUS AS` binding — the one spelling for
/// every CallSubquery arm in this module, so the walkers thread one
/// rule instead of an extend plus a per-arm status patch.
pub(crate) fn bind_call_exports(
    scope: &mut IdentHashSet<SmallName>,
    csq: &CallSubqueryClause,
    exports: IdentHashSet<SmallName>,
) {
    scope.extend(exports);
    if let Some(var) = status_binding(csq) {
        scope.insert(var.clone());
    }
}

/// The one construction site for an outer-scope collision: a subquery
/// output (or CALL export) re-declares a name the enclosing scope already
/// binds. Neo4j's verbatim text names the offender (CIP-218 interactions
/// [1]-[3]); every outer-scope guard routes through here so the diagnostic
/// cannot drift into unnamed variants. Lives at the crate root (its
/// consumers are this module and `validate::scope`, which imports
/// downward from here).
pub(crate) fn duplicate_outer_variable(name: &str) -> EngineError {
    EngineError::semantic(
        ErrorKind::VariableAlreadyBound,
        format!("Variable `{name}` already declared in outer scope"),
    )
}

/// The colliding export reported when an outer-scope collision check
/// fires: the
/// lexicographically smallest colliding name, not whichever a hash
/// iteration yields first — the rejection set is unchanged, the error
/// text is run-to-run deterministic.
fn smallest_collision<'a>(
    exports: &'a IdentHashSet<SmallName>,
    outer: &IdentHashSet<SmallName>,
) -> Option<&'a SmallName> {
    exports.iter().filter(|n| outer.contains(*n)).min()
}

/// The per-stage export collision check, the one spelling for both a NEXT
/// chain's mid-stage (against the imported names) and final-stage (against
/// the enclosing scope) export: a colliding export name is the
/// duplicate-outer-variable rejection.
fn reject_export_collision(
    site: &Statement,
    exports: &IdentHashSet<SmallName>,
    against: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    if let Some(n) = smallest_collision(exports, against) {
        return Err(n
            .with_str(duplicate_outer_variable)
            .located(export_site(site, n)));
    }
    Ok(())
}

/// The last stage of a body's `NEXT` chain (the body itself when it has none).
pub(crate) fn terminal_stage(body: &Statement) -> &Statement {
    let mut stage = body;
    while let Some(next) = stage.next.as_deref() {
        stage = next;
    }
    stage
}

/// Where `stage` writes the export `name` (ADR-0867): the alias (or,
/// unaliased, the expression) of the item its concluding `RETURN` projects it
/// from.
pub(crate) fn export_site(stage: &Statement, name: &SmallName) -> Option<relate_model::Span> {
    let Some(Clause::Return(rc)) = stage.clauses.last() else {
        return None;
    };
    rc.items
        .iter()
        .find(|item| item.output_name().as_ref() == Some(name))
        .and_then(|item| item.alias_span.0.or(item.expr.span))
}

/// Inserts a freshly-bound variable name (MATCH/MERGE pattern var, UNWIND
/// alias, CALL procedure yield) into `local_scope`, raising the
/// shadowing error if it collides with an imported name --
/// these binding forms can never be a legitimate pass-through the way a
/// `WITH` item can.
fn check_and_insert(
    name: &SmallName,
    imported: &IdentHashSet<SmallName>,
    local_scope: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    if imported.contains(name) {
        return Err(name.with_str(shadow_error));
    }
    local_scope.insert(name.clone());
    Ok(())
}

pub(super) fn shadow_error(name: &str) -> EngineError {
    EngineError::semantic(
        ErrorKind::VariableShadowing,
        format!(
            "the variable `{name}` is shadowing a variable with the same name from the outer scope and needs to be renamed"
        ),
    )
}

/// Like `check_and_insert`, but for a MATCH/MERGE/CREATE pattern-element
/// variable specifically: reusing a variable that's already bound (whether
/// imported or bound earlier in this same body) in a pattern position is a
/// *reference* -- constraining the pattern to that already-known node/
/// relationship, or attaching a new relationship to it -- never a fresh
/// declaration, so it's never import shadowing (the same "pattern reuse
/// isn't shadowing" carve-out the planner applies to EXISTS/COUNT/COLLECT
/// bodies on the lowered IR). Only a name genuinely new to this pattern
/// goes through the real shadow check.
fn check_and_insert_pattern_var(
    name: &SmallName,
    imported: &IdentHashSet<SmallName>,
    local_scope: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    if local_scope.contains(name) {
        return Ok(());
    }
    check_and_insert(name, imported, local_scope)
}

/// The MATCH/CREATE/MERGE arms' one pattern-binding loop: every variable of
/// every path — the path variable first, then its elements' — is checked
/// against the imported set and inserted into the scope. MERGE passes its
/// single pattern as a one-element slice, so the three arms state the same
/// policy once.
fn bind_pattern_vars_checked(
    paths: &[Spanned<PatternPath>],
    imported: &IdentHashSet<SmallName>,
    local_scope: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    for name in pattern_vars(paths) {
        check_and_insert_pattern_var(name, imported, local_scope)?;
    }
    Ok(())
}

/// The CIP-135 Conditional arm's policy, one sibling helper beside
/// [`apply_with_to_scope`]/[`return_exports`] so the walker stays a
/// clause dispatch: a `WHEN/ELSE` clause is always the sole element of
/// the clause list it appears in (see `ConditionalClause`'s doc
/// comment), so nothing beyond the seeded `imported ∪ carry` could have
/// been bound where it stands — the seed is derived here, once, and the
/// predicates are checked against exactly the visibility each branch
/// body is then walked with (`imported` for the shadowing and
/// star-exclusion policy sets, `carry` for reference-visibility). Every
/// branch reports the same exported names (enforced on the
/// lowered IR by the planner's `validate_conditional_returns`),
/// so the resulting union-of-exports is exactly that one shared set.
/// The one "every branch body, then the ELSE body" enumeration the
/// conditional walks share — the check_return recursion, the scope walk
/// and the nested-call walk all read it instead of re-spelling the
/// branches-then-else chain.
pub(crate) fn conditional_bodies(cc: &ConditionalClause) -> impl Iterator<Item = &Statement> {
    cc.branches
        .iter()
        .map(|b| &b.body)
        .chain(cc.else_body.iter())
}

/// The strict reference-visibility pre-check over a projection item
/// list, the one spelling both projection arms share: every non-star
/// item's expression must reference only visible names.
fn check_non_star_items_defined(
    items: &[ReturnItem],
    scope: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    for item in items {
        if !item.all {
            check_expr_vars_defined(&item.expr, scope)?;
        }
    }
    Ok(())
}

/// The ORDER BY / SKIP / LIMIT expressions a projection trails: each
/// resolves against the clause's trailing view — the input plus the
/// projection's own output names (a WITH's aliases, a RETURN's). One
/// spelling for both projection clauses and both walkers.
fn check_order_and_page(
    order_by: &[relate_parser::OrderByItem],
    skip: &Option<Expr>,
    limit: &Option<Expr>,
    view: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    for item in order_by {
        check_expr_vars_defined(&item.expr, view)?;
    }
    if let Some(expr) = skip {
        check_expr_vars_defined(expr, view)?;
    }
    if let Some(expr) = limit {
        check_expr_vars_defined(expr, view)?;
    }
    Ok(())
}

/// The one pre-sized union of two name sets (ADR-0505 §4: the sum of
/// the two lengths is an exact upper bound): the "trailing view =
/// incoming scope ∪ projection output names" policy — the trailing
/// expressions of both projection checks below, the branch seed
/// (`walk::branch_seed`: a body's starting names) and every other
/// two-set union this family spells, so the pre-sizing and the union
/// rule are stated once.
pub(crate) fn union_name_sets(
    a: &IdentHashSet<SmallName>,
    b: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    let mut out = IdentHashSet::with_capacity_and_hasher(a.len() + b.len(), IdentBuildHasher);
    out.extend(a.iter().cloned());
    out.extend(b.iter().cloned());
    out
}

/// The strict reference checks a `WITH` projection owes, read-only over
/// the clause's input scope: every non-star item's expression resolves
/// against the input, and so do the trailing expressions — the `WHERE`,
/// which reads the input plus this projection's own output names
/// (`WITH p AS z WHERE z < 2`), and the `ORDER BY` / `SKIP` / `LIMIT`,
/// which read that same union. One spelling, shared by the strict
/// scope-clause bodies ([`apply_with_to_scope`]) and the top-level walk.
pub(crate) fn check_with_references(
    wc: &WithClause,
    local_scope: &IdentHashSet<SmallName>,
    projected: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    check_non_star_items_defined(&wc.items, local_scope)?;
    let trailing = union_name_sets(local_scope, projected);
    if let Some(w) = &wc.where_expr {
        check_expr_vars_defined(w, &trailing)?;
    }
    check_order_and_page(&wc.order_by, &wc.skip, &wc.limit, &trailing)
}

/// The RETURN arm's reference checks: every non-star item resolves
/// against the clause's input, and the trailing `ORDER BY` / `SKIP` /
/// `LIMIT` expressions against the input plus the RETURN's own output
/// names (an alias is orderable: `RETURN 1 AS a ORDER BY a`). One
/// spelling, shared by the strict bodies' `return_exports` (walk.rs)
/// and the top-level walk.
pub(crate) fn check_return_references(
    rc: &ReturnClause,
    scope: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    check_non_star_items_defined(&rc.items, scope)?;
    let projected = projected_names(&rc.items, &IdentHashSet::default());
    let trailing = union_name_sets(scope, &projected);
    check_order_and_page(&rc.order_by, &rc.skip, &rc.limit, &trailing)
}

/// Neo4j 42N21: every `RETURN` item a `CALL { … }` body projects must be
/// aliased, unless it is a bare variable or a map projection over one (both
/// carry an implicit name). `RETURN *` and `RETURN 1 AS x` pass; `RETURN 5`
/// and `RETURN 1 + 1` are rejected. The rule is CALL-subquery-only — a
/// `COUNT { RETURN 5 }` body keeps its unaliased item.
fn check_call_return_items_aliased(stmt: &Statement) -> Result<(), EngineError> {
    check_return_items_aliased(
        stmt,
        "Expression in CALL { RETURN ... } must be aliased (use AS).",
    )
}

/// 42N21 in the CIP-146 brace form: a brace-wrapped statement
/// (`{ MATCH (n) RETURN n.age }`) projects its columns the same way a CALL
/// body does, under the brace wording live 2026.10 reports.
fn check_brace_return_items_aliased(stmt: &Statement) -> Result<(), EngineError> {
    if !stmt.brace_wrapped {
        return Ok(());
    }
    check_return_items_aliased(
        stmt,
        "Expression in { RETURN ... } must be aliased (use AS).",
    )
}

/// The one item rule behind both 42N21 wordings: every RETURN item must
/// carry a name — one that needs no `AS` ([`item_needs_alias`]: an
/// alias, or an implicit name — a bare variable or a map projection
/// over one — paren-transparent, LABS-1615/1616, so `RETURN (n)` and
/// `RETURN (n {.p})` carry their names exactly like the unparenthesized
/// spellings, matching the top-level alias rule instead of diverging
/// from it). A `v.key` property access is deliberately not a member of
/// that vocabulary: it names a column top-level yet stays an expression
/// here — `CALL { MATCH (n) RETURN (n.p1) }` is the rejection its
/// unparenthesized twin gets.
fn check_return_items_aliased(stmt: &Statement, message: &str) -> Result<(), EngineError> {
    fn check_return(rc: &ReturnClause, message: &str) -> Result<(), EngineError> {
        for item in &rc.items {
            if item.all {
                continue;
            }
            if item_needs_alias(item) {
                return Err(EngineError::semantic(
                    ErrorKind::NoExpressionAlias,
                    message.to_string(),
                )
                .located(item.expr.span));
            }
        }
        Ok(())
    }
    for arm in union_chain(stmt) {
        for clause in &arm.clauses {
            match clause {
                Clause::Return(rc) => check_return(rc, message)?,
                Clause::Conditional(cc) => {
                    for body in conditional_bodies(cc) {
                        check_return_items_aliased(body, message)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// 42N3C: a naked `CALL { … }` (no scope clause) cannot directly enclose a
/// brace-wrapped SingleQuery or a `WHEN`/`ELSE` conditional query — live
/// 2026.10 reports "Not possible to enclose { ... } in 'CALL { ... }'. Use
/// 'CALL () { ... }' instead." for both; the scope-clause form accepts them.
fn reject_naked_call_shape(csq: &CallSubqueryClause) -> Result<(), EngineError> {
    if csq.scope.has_scope_clause() {
        return Ok(());
    }
    let conditional = union_chain(&csq.statement).any(|arm| {
        arm.clauses
            .iter()
            .any(|c| matches!(c, Clause::Conditional(_)))
    });
    // A composite brace arm (`CALL { { … UNION … } UNION { … } }`) arrives
    // through the parser's synthetic arm wrapper
    // (`CALL (*) { <braced arm> } RETURN *`), which resets the wrapper's own
    // `brace_wrapped`; the braced statement is the nested CALL's body.
    let braced = union_chain(&csq.statement).any(|arm| {
        arm.brace_wrapped
            || relate_parser::composite_union_arm_inner(arm)
                .is_some_and(|inner| inner.brace_wrapped)
    });
    if conditional {
        return Err(EngineError::semantic(
            ErrorKind::InvalidClauseComposition,
            "InvalidClauseComposition: 42N3C Not possible to enclose WHEN ... THEN ... in 'CALL { ... }'. Use 'CALL () { ... }' instead.".to_string(),
        ));
    }
    if braced {
        return Err(EngineError::semantic(
            ErrorKind::InvalidClauseComposition,
            "InvalidClauseComposition: 42N3C Not possible to enclose { ... } in 'CALL { ... }'. Use 'CALL () { ... }' instead.".to_string(),
        ));
    }
    Ok(())
}

/// Advances a linear body's visible-variable `scope` past one clause: a
/// WITH replaces the scope (a projection — names it drops stop being
/// referenceable, under the one canonical [`projected_names`] star rule
/// every scope walk applies), a `CALL { }` extends it by its body's
/// exports (which depend on the scope so far), and every other clause
/// extends it by its introduced names (a RETURN introduces none, so
/// advancing past one is a no-op). The one scope-lifecycle fold the
/// validators that walk clauses in order share.
pub(crate) fn advance_scope(scope: &mut IdentHashSet<SmallName>, clause: &Clause) {
    match clause {
        Clause::With(wc) => *scope = projected_names(&wc.items, scope),
        Clause::CallSubquery(csq) => {
            // Lenient by design (see `call_subquery_exports`): the strict
            // scope pass runs first.
            let exports = call_subquery_exports(csq, scope);
            bind_call_exports(scope, csq, exports);
        }
        other => scope.extend(clause_introduced_names(other)),
    }
}

/// Lenient (never errors) computation of the variable names a `CALL
/// (...) { ... }` clause exports into the outer row, given the outer scope
/// at that point. The one lenient boundary of the module: the walk itself
/// is unconditionally strict, and the `unwrap_or_default` here discards
/// only errors of a query the strict top-level pass
/// ([`validate_call_scope_clauses`]) has already reported — every caller
/// of this runs after that pass in the validation battery, so an `Err`
/// can only mean "nothing to export". Used by scope-accumulation passes
/// elsewhere in `validate.rs` that need to know what a CALL clause makes
/// available afterward.
pub(crate) fn call_subquery_exports(
    csq: &CallSubqueryClause,
    outer_scope: &IdentHashSet<SmallName>,
) -> IdentHashSet<SmallName> {
    walk::resolve_nested_call(csq, outer_scope).unwrap_or_default()
}

#[cfg(test)]
mod tests;
