//! Output-name computation: the column names each query stage exports.
//!
//! Used by semantic validation (UNION column agreement, subquery scope
//! exports) and by the planner to seed a `NEXT` stage's binding environment.

use std::collections::HashSet;

use relate_core::{Error, Result};
use relate_ir::{Clause, Expr, PathPattern, Projection, Query, SingleQuery};
use relate_model::name_list::same_name_multiset;
use relate_names::SmallName;

/// Output names of one stage chain, from a running scope seed.
///
/// `excluded_imports` is the scope-clause import exclusion set: the names a
/// scope-clause `CALL (…) { … }` body imports, which its export set must not
/// contain — neither through a `RETURN *`/`WITH *` star re-expansion nor as
/// an explicitly projected pass-through. An empty set means no exclusion —
/// the same spelling the validate layer uses, so the two layers agree on one
/// meaning. The exclusion has exactly one meaning, decided here at the name
/// computation: an excluded name is simply absent from the returned set.
/// Callers never re-filter the result.
pub(crate) fn query_output_names_with_seed(
    query: &Query,
    seed: Vec<String>,
    excluded_imports: &HashSet<String>,
) -> Result<Vec<String>> {
    let output = parts_output_names(&query.parts, seed, excluded_imports)?;
    if let Some(next) = query.next.as_deref() {
        query_output_names_with_seed(next, output, excluded_imports)
    } else {
        Ok(output)
    }
}

/// Push a synthetic bare-variable `Projection` for each imported name the
/// item list does not already project. Shared by
/// [`query_with_persistent_imports`]'s WITH-item and terminal-RETURN walks.
///
/// Only a *same-name pass-through* keeps an import visible: `WITH a AS b`
/// reads the import `a` but renames it, so `a` still needs the synthetic
/// item (otherwise the following clause sees `a` as undefined).
fn push_missing_imports(items: &mut Vec<Projection>, imported: &[String]) {
    for name in imported {
        // The import list is String (the output-name domain); the
        // synthetic projection's variable is classified into the IR's
        // name domain here, once per import.
        let name = SmallName::from_name(name.as_str());
        if !items.iter().any(|item| {
            matches!(&item.expr, Expr::Variable(variable) if variable == &name)
                && item.alias.as_ref().is_none_or(|alias| alias == &name)
        }) {
            items.push(Projection {
                expr: Expr::Variable(name),
                alias: None,
                source_text: None,
            });
        }
    }
}

/// Rewrite `query` so every imported name survives its `WITH`s: the name is
/// added as a bare-variable projection item where the item list does not
/// already carry it, and the terminal `RETURN` of a `NEXT` stage gets the
/// same treatment. Validation uses the rewrite to admit the imports; the
/// executor's expression subqueries (`EXISTS`/`COUNT`/`COLLECT`) use it so
/// an implicitly imported outer variable stays a grouping key of an
/// aggregating `WITH`. A query transformation, not a validation check: this
/// module already owns the import/export name computation.
pub fn query_with_persistent_imports(query: &Query, imported: &[String]) -> Query {
    let mut query = query.clone();
    push_imports_through_query(&mut query, imported, false);
    query
}

fn push_imports_through_query(query: &mut Query, imported: &[String], exports_tail: bool) {
    // The NEXT-stage rule is a property of the query, not of each part:
    // decide it once outside the part walk.
    let exports_stage = query.next.is_some() || exports_tail;
    for part in &mut query.parts {
        push_imports_through_stage(part, imported, exports_stage);
    }
    if let Some(next) = &mut query.next {
        push_imports_through_query(next, imported, exports_tail);
    }
}

/// Push the imported names through one stage's projections: every `WITH`
/// keeps them (so a later clause still reads an import), and — when the
/// stage feeds a `NEXT` — its terminal projection exports them so the next
/// stage's seed carries them. A stage's terminal projection may be a
/// conditional part rather than a `RETURN`, so the walk always recurses
/// into each branch body's full `NEXT` chain (preserving imports across
/// internal `WITH`/`NEXT` stages while exporting them from the branch's
/// final stage only when the conditional itself feeds a following clause
/// or `NEXT`).
fn push_imports_through_stage(part: &mut SingleQuery, imported: &[String], exports: bool) {
    let last_idx = part.clauses.len().saturating_sub(1);
    for (idx, clause) in part.clauses.iter_mut().enumerate() {
        match clause {
            Clause::With { items, .. } => push_missing_imports(items, imported),
            Clause::Conditional {
                branches,
                else_query,
            } => {
                let exports_branch = idx < last_idx || exports;
                let bodies = branches
                    .iter_mut()
                    .map(|(_, body)| body)
                    .chain(else_query.iter_mut().map(|body| &mut **body));
                for body in bodies {
                    push_imports_through_query(body, imported, exports_branch);
                }
            }
            _ => {}
        }
    }
    if !exports {
        return;
    }
    if let Some(Clause::Return { items, .. }) = part.clauses.last_mut() {
        push_missing_imports(items, imported);
    }
}

/// The `excluded_imports` argument of a stage with no CIP-218 star
/// exclusion: a plain stage, a planned statement's output names, a
/// projection-shadowing probe. The one spelling of the empty set.
pub(crate) fn no_excluded_imports() -> &'static HashSet<String> {
    static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(HashSet::new)
}

/// Output names of a single query stage (its `parts`, ignoring `next`).
pub(crate) fn parts_output_names(
    parts: &[SingleQuery],
    seed: Vec<String>,
    excluded_imports: &HashSet<String>,
) -> Result<Vec<String>> {
    stage_output_names(
        parts.iter().map(|part| part.clauses.as_slice()),
        seed,
        excluded_imports,
    )
}

/// Output names of one stage given each UNION arm's clauses: the shared
/// body of [`parts_output_names`] and the planned-statement form
/// `plan::plan_output_names` (a `LogicalPlan` holds bare clause lists).
pub(crate) fn stage_output_names<'a>(
    parts: impl IntoIterator<Item = &'a [Clause]>,
    seed: Vec<String>,
    excluded_imports: &HashSet<String>,
) -> Result<Vec<String>> {
    let mut expected: Option<Vec<String>> = None;
    for part in parts {
        let names = part_output_names(part, seed.clone(), excluded_imports)?;
        if let Some(expected) = &expected {
            // UNION branches match by column *name*, not order: a branch
            // projecting the same names in a different order is the same
            // output shape (the executor reorders its rows onto the first
            // branch's columns). The first branch's order is what the
            // stage's output names are.
            if !same_name_multiset(expected, &names) {
                return Err(Error::semantic("UNION requires same columns"));
            }
        } else {
            expected = Some(names);
        }
    }
    Ok(expected.unwrap_or_default())
}

/// Whether a `*` over `names` with `excluded` in force expands to
/// nothing — the star-expansion relation's emptiness half, stated once
/// in this module beside [`part_output_names`], the fold that derives
/// the same relation over a part's accumulated scope. The two star
/// rules read the relation from this one home, never a second
/// hand-derivation at the rule site: the planner's
/// `RETURN *`-requires-variables-in-scope check through this predicate
/// over the live scope's names, and the CALL-scope body's arm rule
/// through [`part_output_names`]' export fold.
pub(crate) fn star_expands_nothing<'a>(
    names: impl IntoIterator<Item = &'a String>,
    excluded: &HashSet<String>,
) -> bool {
    names.into_iter().all(|name| excluded.contains(name))
}

/// Output names of one UNION arm, given the scope it starts from: the
/// per-clause scan [`stage_output_names`] folds over the arms. A `RETURN *`
/// expands the running scope, so the result is the arm's *exported* names —
/// which is also what a CALL-scope body's star rule compares against its
/// imports.
///
/// The excluded imports stay in the running scope (a later clause may
/// reference them) but never appear in the returned export set — neither
/// through a star nor as an explicitly projected name.
pub(crate) fn part_output_names(
    clauses: &[Clause],
    mut names: Vec<String>,
    excluded_imports: &HashSet<String>,
) -> Result<Vec<String>> {
    // The names a trailing CALL subquery adds to the scope, captured by the
    // scan below. A stage that concludes with a projecting CALL exports
    // exactly these: the body's own columns (`CALL () { OPTIONAL CALL () {
    // RETURN 1 AS data } }` exports `data`). Exporting the whole accumulated
    // scope instead would re-export a CALL body's imports and trip the
    // outer-scope collision check.
    let mut trailing_call_added: Vec<String> = Vec::new();
    for clause in clauses {
        match clause {
            Clause::With { items, .. } => names = projected_scope(items, names),
            Clause::Return { items, .. } => {
                let mut out = Vec::new();
                for (index, item) in items.iter().enumerate() {
                    if matches!(item.expr, Expr::Star) {
                        for name in names
                            .iter()
                            .filter(|name| !excluded_imports.contains(*name))
                        {
                            push_name(&mut out, name.clone());
                        }
                    } else {
                        let name = item.output_name(index);
                        if !excluded_imports.contains(&name) {
                            push_name(&mut out, name);
                        }
                    }
                }
                return Ok(out);
            }
            Clause::Conditional { branches, .. } => {
                names = conditional_output_names(branches, names, excluded_imports)?;
            }
            Clause::CallSubquery {
                query,
                scope,
                origin,
                ..
            } if matches!(origin, relate_ir::CallOrigin::BracedBlock) => {
                names = call_subquery_export_columns(query, scope, origin, &names)?;
                trailing_call_added = names.clone();
            }
            Clause::Finish => return Ok(Vec::new()),
            other => {
                // `names` is append-only and duplicate-free (`push_name` is
                // the one mutator `extend_scope` uses), so the names this
                // clause added are exactly the tail `names[start..]` — a
                // CALL subquery's export diff needs no whole-scope
                // snapshot. The value is read only when the stage's *last*
                // clause is a projecting CALL, which overwrites it last.
                let start = names.len();
                extend_scope(other, &mut names)?;
                trailing_call_added = names[start..].to_vec();
            }
        }
    }
    match clauses.last() {
        // A stage that ends in a projecting CALL subquery exports the body's
        // own columns. A unit subquery call with no RETURN leaves the stage
        // columnless, like any other write-only tail.
        Some(Clause::CallSubquery { query, .. }) if query.projects_columns() => {
            Ok(trailing_call_added)
        }
        Some(Clause::Catalog(_)) | Some(Clause::Conditional { .. }) => Ok(names),
        _ => Ok(Vec::new()),
    }
}

/// The names a `WHEN` clause exports: every branch body carries the same
/// shape (validated separately), so the first one stands in for the whole
/// clause — the first `WHEN` branch's body, through the IR kit's one
/// stand-in (the grammar pushes a first branch, so the `ELSE` body is
/// never the stand-in). A branch list that lowered to nothing is the
/// empty-part refusal, never an empty export: this is a pub-adjacent
/// fallible surface, so the empty shape is answered with the error
/// rather than the panic the arm view's invariant surfaces internally.
///
/// The seeded form is for the planner's own scope fold
/// ([`part_output_names`]); the executor's declared-columns read uses
/// [`conditional_declared_columns`].
pub(crate) fn conditional_output_names(
    branches: &[(Expr, Query)],
    seed: Vec<String>,
    excluded_imports: &HashSet<String>,
) -> Result<Vec<String>> {
    // The kit's fallible stand-in: the branchless conditional is
    // answered with the empty-part error here, never the arm view's
    // branch-count expect.
    let query = relate_ir::try_conditional_representative_body(branches)?;
    query_output_names_with_seed(query, seed, excluded_imports)
}

/// The declared column list of a `WHEN` clause: the same derivation
/// [`part_output_names`] runs, with no enclosing seed and no CALL-scope
/// import exclusion.
///
/// The empty seed is the conditional's own plan-time fact, not a runtime
/// approximation: `validate::check_conditional_clause` derives the clause's
/// exported environment from exactly this derivation, so
/// the executor's result materialization and the plan agree by construction.
pub fn conditional_declared_columns(branches: &[(Expr, Query)]) -> Result<Vec<String>> {
    conditional_output_names(branches, Vec::new(), &HashSet::new())
}

/// The one terminal-`RETURN` enumeration over a clause list: the last
/// clause's `RETURN` items — the positions that are only output, never
/// an operand of anything further — or, a part whose last clause is a
/// conditional being a tail of arm bodies, every arm body's final
/// stage's terminal `RETURN`s, recursively (the same arm-body descent
/// [`conditional_output_names`] stands in for the output-name fold).
/// The recursion set is the policy itself, never a listed variant arm:
/// an arm body's own earlier `NEXT` boundaries are its body's own
/// validation's, so only the arm's final stage projects into the
/// enclosing stage's successor; a `CALL { … }` body, an expression
/// subquery and a `FOREACH` body export through their own rules, never
/// a terminal `RETURN` of the enclosing part. Shared by the validate
/// layer's tail rules (the `NEXT` tail's alias and VALUE-rebind rules,
/// [`terminal_query_return_items`]) and the planner's terminal-item
/// derivation (`plan::plan_terminal_return_exprs`), so the one notion
/// of "the statement's terminal `RETURN`" has one enumeration.
pub(crate) fn terminal_clauses_return_items<'a>(
    clauses: &'a [Clause],
) -> Box<dyn Iterator<Item = (usize, &'a Projection)> + 'a> {
    match clauses.last() {
        Some(Clause::Return { items, .. }) => Box::new(items.iter().enumerate()),
        Some(Clause::Conditional {
            branches,
            else_query,
        }) => Box::new(
            relate_ir::conditional_arm_queries(branches, else_query.as_deref())
                .flat_map(|body| terminal_query_return_items(body.final_stage())),
        ),
        _ => Box::new(std::iter::empty()),
    }
}

/// [`terminal_clauses_return_items`] over every part of `query`'s one
/// stage — the validate layer's tail rules read this form.
pub(crate) fn terminal_query_return_items<'a>(
    query: &'a Query,
) -> impl Iterator<Item = (usize, &'a Projection)> + 'a {
    query
        .parts
        .iter()
        .flat_map(|part| terminal_clauses_return_items(&part.clauses))
}

/// The declared output names of one UNION arm of a `WHEN` branch body: the
/// same empty-seed derivation [`conditional_declared_columns`] runs for the
/// whole clause, so a `RETURN *` expands only what the arm itself
/// introduces, never the enclosing scope the branch shares.
pub fn branch_arm_declared_columns(clauses: &[Clause]) -> Result<Vec<String>> {
    part_output_names(clauses, Vec::new(), no_excluded_imports())
}

/// Running scope names at the end of `clauses` (stopping before any
/// terminal `RETURN`), starting from `seed` (a `NEXT` stage's carried
/// columns, or empty for a stage with no predecessor). Shares
/// [`projected_scope`] and [`extend_scope`] with [`part_output_names`], so
/// empty-table `RETURN *`/`WITH *` expansion and void `OPTIONAL CALL`
/// null-padding see every clause kind validation sees — including nested
/// `CALL { … }` exports, `REPORT STATUS AS`, and `SHOW … YIELD` columns.
pub fn scope_names_before_return(
    clauses: &[Clause],
    mut names: Vec<String>,
) -> Result<Vec<String>> {
    for clause in clauses {
        match clause {
            Clause::With { items, .. } => names = projected_scope(items, names),
            Clause::Return { .. } => break,
            other => extend_scope(other, &mut names)?,
        }
    }
    Ok(names)
}

/// Exported column names of a `CALL { … }` subquery body given the
/// enclosing scope's visible names (the per-scope incoming derivation
/// runs here, once, for every caller): the same derivation [`clause_bindings`]
/// runs during validation ([`call_import_exclusions`] +
/// [`query_output_names_with_seed`]), so `OPTIONAL CALL` null-padding,
/// concluding-`CALL` result columns, and semantic validation agree on one
/// rule across `RETURN *`, `NEXT` chains, `WHEN`/`ELSE`, nested `CALL`,
/// `SHOW … YIELD`, and `REPORT STATUS`.
pub fn call_subquery_export_columns(
    query: &Query,
    scope: &relate_ir::CallScope,
    origin: &relate_ir::CallOrigin,
    visible: &[String],
) -> Result<Vec<String>> {
    if matches!(origin, relate_ir::CallOrigin::BracedBlock) {
        return query_output_names_with_seed(query, visible.to_vec(), no_excluded_imports());
    }
    let incoming = scope.body_incoming_names(&query.parts, visible);
    let excluded_imports: HashSet<String> = call_import_exclusions(scope, &incoming)
        .into_iter()
        .collect();
    query_output_names_with_seed(query, incoming, &excluded_imports)
}

/// Apply a `WITH` projection to the running scope: a `*` item keeps the
/// incoming names and the explicit items add to them, otherwise the item
/// list replaces the scope.
pub(crate) fn projected_scope(items: &[Projection], names: Vec<String>) -> Vec<String> {
    let mut next = if items.iter().any(|item| matches!(item.expr, Expr::Star)) {
        names
    } else {
        Vec::new()
    };
    for (index, item) in items.iter().enumerate() {
        if !matches!(item.expr, Expr::Star) {
            push_name(&mut next, item.output_name(index));
        }
    }
    next
}

/// The import exclusion of a `CALL { … }` body, the one home of its
/// invariant. The body's seed is its caller-derived incoming names
/// ([`relate_ir::CallScope::body_incoming_names`]: a naked body's
/// leading-import names, `CALL (*)`'s whole row, `CALL (a, b)`'s declared
/// variables), so it is what a body-level `RETURN *` expands. The
/// exclusion is the same names under a scope clause (its imports
/// round-trip without re-exporting) and empty for a naked body — its
/// leading-import pass-through is exactly what the post-CALL collision
/// check rejects. The list keeps the seed's order; the set consumers
/// collect it once.
pub(crate) fn call_import_exclusions(
    scope: &relate_ir::CallScope,
    incoming: &[String],
) -> Vec<String> {
    if scope.has_scope_clause() {
        incoming.to_vec()
    } else {
        Vec::new()
    }
}

/// Shallow non-projecting bindings introduced directly by one clause — the
/// one exhaustive walk over `Clause` shared by [`clause_bindings`] (which
/// adds a `CALL { … }` subquery's recursive body exports) and
/// [`clause_declared_names`] (which adds `WITH`/`RETURN` explicit output
/// names; `walk_plan` visits subquery bodies separately). Raw pushes (a
/// pattern name may repeat) — dedup is the caller's own policy.
fn shallow_clause_bindings(clause: &Clause, push: &mut impl FnMut(String)) {
    match clause {
        Clause::Match {
            patterns, search, ..
        } => {
            for path in patterns {
                pattern_names(path, push);
            }
            // A `<search clause>`'s `SCORE AS` variable is bound by
            // this MATCH like its pattern variables are (the same binding
            // `validate/clause.rs` and `rewrite.rs` record).
            for score_var in search.iter().flat_map(|search| search.score_vars()) {
                push(score_var.to_string());
            }
        }
        Clause::Create { patterns, .. } => {
            for path in patterns {
                pattern_names(path, push);
            }
        }
        Clause::Merge { pattern, .. } => pattern_names(pattern, push),
        Clause::Unwind { alias, .. }
        | Clause::LoadCsv {
            variable: alias, ..
        } => push(alias.to_string()),
        Clause::Call { yield_items, .. } => {
            for name in yield_items.effective_names() {
                push(name.to_string());
            }
        }
        Clause::CallSubquery {
            in_transactions, ..
        } => {
            if let Some(status) = in_transactions
                .as_ref()
                .and_then(|transaction| transaction.report_status.as_ref())
            {
                push(status.to_string());
            }
        }
        Clause::Catalog(command) => {
            for name in catalog_output_names(command) {
                push(name);
            }
        }
        // Projections replace the scope (handled by their drivers); the
        // rest introduce no variable directly.
        Clause::With { .. }
        | Clause::Return { .. }
        | Clause::Conditional { .. }
        | Clause::Finish
        | Clause::Foreach { .. }
        | Clause::Use { .. }
        | Clause::Delete { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes => {}
    }
}

/// One clause's variable introductions — the single spelling of "what a
/// clause binds" (`names.rs` owns it; every other consumer collects this
/// enumerator instead of re-matching the `Clause` vocabulary): pattern
/// variables and the `SEARCH` score var, `UNWIND`/`LOAD CSV` aliases,
/// `CALL … YIELD` names, subquery exports and reporting status, catalog
/// output columns. Projections (`WITH`/`RETURN`) replace the scope
/// instead of extending it — their drivers own that policy — so they
/// introduce nothing here. The introduced names come back in enumeration
/// order and a name may appear more than once (the pattern walk's
/// path-names prefix and payload walk can both yield it) — dedup is the
/// caller's own policy. `incoming` is the running scope as an ordered
/// name list (a `CALL (*)` body's seed consumes it in declaration order
/// — its `RETURN *` expands to exactly it; a naked body's seed is
/// whatever its arms' leading importing `WITH`s pull in, the caller's
/// own derivation of that fact), supplied lazily and
/// materialized inside the subquery arm alone — no other clause pays for
/// a snapshot.
pub(crate) fn clause_bindings(
    clause: &Clause,
    incoming: impl FnOnce() -> Vec<String>,
) -> Result<Vec<String>> {
    let mut introduced = Vec::new();
    if let Clause::CallSubquery {
        query,
        scope,
        origin,
        ..
    } = clause
    {
        introduced.extend(call_subquery_export_columns(
            query,
            scope,
            origin,
            &incoming(),
        )?);
    }
    shallow_clause_bindings(clause, &mut |name| introduced.push(name));
    Ok(introduced)
}

/// The names one clause directly declares, in declaration order (deduped):
/// every shallow binding ([`shallow_clause_bindings`]) plus the non-`*`
/// output names of `WITH`/`RETURN`. A `CALL { … }` subquery's nested
/// clauses are not descended into here — statement-wide callers
/// (`declare_plan_names`) walk the plan with [`crate::walk_plan`], which
/// visits nested bodies separately.
pub fn clause_declared_names(clause: &Clause) -> Vec<String> {
    let mut names = Vec::new();
    shallow_clause_bindings(clause, &mut |name| push_name(&mut names, name));
    if let Clause::With { items, .. } | Clause::Return { items, .. } = clause {
        for name in projected_scope(items, Vec::new()) {
            push_name(&mut names, name);
        }
    }
    names
}

/// Extend the running scope with the names one non-projecting clause
/// introduces: pattern variables, `UNWIND`/`LOAD CSV` aliases, `CALL … YIELD`
/// names, `CALL { … }` exports (and a reporting status), and catalog rows.
/// The projecting clauses (`WITH`, `RETURN`, `WHEN`, `FINISH`) are handled by
/// the two scope drivers above, which *replace* the scope.
///
/// Exhaustive over the IR clause enum: a new clause kind cannot be added
/// without deciding what it introduces into a scope.
fn extend_scope(clause: &Clause, names: &mut Vec<String>) -> Result<()> {
    // The lazy scope is materialized inside the subquery arm alone — the
    // immutable borrow ends at the call, so the fold needs no snapshot.
    for name in clause_bindings(clause, || names.clone())? {
        push_name(names, name);
    }
    Ok(())
}

/// Non-star `RETURN` output names of a query's final stage.
pub(crate) fn explicit_return_names(query: &Query) -> Vec<String> {
    query
        .final_stage()
        .parts
        .iter()
        .filter_map(|part| part.clauses.last())
        .filter_map(|clause| match clause {
            Clause::Return { items, .. } => Some(items),
            _ => None,
        })
        .flat_map(|items| {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| !matches!(item.expr, Expr::Star))
                .map(|(index, item)| item.output_name(index))
        })
        .collect()
}

fn push_name(names: &mut Vec<String>, name: String) {
    relate_ir::push_unique(names, name);
}

/// Names a catalog (`SHOW …`/`TERMINATE …`) clause introduces into scope.
/// The column tables themselves are owned by `relate-front`
/// (`show_columns`), the single source of truth shared with front
/// validation and executor materialization.
pub(crate) fn catalog_output_names(command: &relate_parser::Clause) -> Vec<String> {
    relate_front::show_columns::catalog_output_columns(command)
}

/// The names a path pattern introduces, in the order it spells them —
/// the IR walk owns the enumeration and its promised declaration order
/// (path names first, then payload variables, quantified subpath before
/// its group); this is the String-rendering seam only. Raw pushes (a
/// name may repeat) — dedup is the caller's own policy.
fn pattern_names(path: &PathPattern, push: &mut impl FnMut(String)) {
    for name in relate_ir::pattern_anchor_variables(path) {
        push(name.to_string());
    }
}

/// Ordered scope and live [`relate_ir::BindingKinds`] walked together across a
/// clause sequence. Always advances `live_kinds` before updating `scope` so
/// `OPTIONAL MATCH` distinguishes freshly introduced bindings from pre-bound
/// ones.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopeWalk {
    scope: Vec<String>,
    live_kinds: relate_ir::BindingKinds,
}

impl ScopeWalk {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    pub(crate) fn new(outer_scope: &[String]) -> Self {
        Self {
            scope: outer_scope.to_vec(),
            live_kinds: relate_ir::BindingKinds::new(),
        }
    }

    pub(crate) fn advance(&mut self, clause: &Clause) -> Vec<String> {
        let names = bindings_of(clause, &self.scope);
        self.live_kinds
            .advance_clause(clause, |name| self.scope.iter().any(|s| s == name));
        match clause {
            Clause::With { items, .. } => {
                self.scope = projected_scope(items, std::mem::take(&mut self.scope));
            }
            _ => {
                for name in &names {
                    push_name(&mut self.scope, name.clone());
                }
            }
        }
        names
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.scope.iter().any(|s| s == name)
    }

    pub(crate) fn live_kinds(&self) -> &relate_ir::BindingKinds {
        &self.live_kinds
    }
}

/// One clause's introductions, read through the canonical enumerator —
/// bind already validated the query, so its error is an invariant here.
/// The lazy scope is the pass's ordered running scope: the subquery arm
/// seeds on it in declaration order.
pub(crate) fn bindings_of(clause: &Clause, scope: &[String]) -> Vec<String> {
    clause_bindings(clause, || scope.to_vec()).expect("bind validated the query")
}

/// Advance a `(scope, bound)` pair past one clause from its recorded
/// introductions — the one fold shared by passes that maintain an explicit
/// `HashSet<String>` index alongside declaration order. `WITH` replaces both
/// through the canonical projection fold.
pub(crate) fn advance_scope(
    scope: &mut Vec<String>,
    bound: &mut HashSet<String>,
    clause: &Clause,
    introduced: &[String],
) {
    match clause {
        Clause::With { items, .. } => {
            *scope = projected_scope(items, std::mem::take(scope));
            *bound = scope.iter().cloned().collect();
        }
        _ => {
            for name in introduced {
                if bound.insert(name.clone()) {
                    scope.push(name.clone());
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
