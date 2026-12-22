//! Clause-tree walkers over the planner IR.
//!
//! [`walk_query`] is the clause-tree counterpart of the expression walkers
//! in [`crate::walk`]: it descends into nested queries (`CALL { … }`,
//! `WHEN` branches, `FOREACH` bodies, `NEXT` stages and the
//! pattern/subquery variants [`Expr::children`] skips) with exhaustive
//! matches, so a new clause or expression variant fails compilation here
//! instead of silently skipping a subtree.
//!
//! The internal walks thread [`ControlFlow`] through the visitor's
//! expression callback: a [`Break`](ControlFlow::Break) stops the whole
//! descent at the first expression that answers, so an early-exit probe
//! (`Expr::any_deep`) never walks past its hit. The public entries keep
//! their `()`-returning callbacks — they adapt onto the visitor,
//! continuing through every expression, and discard the flow.

use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;

use relate_names::SmallName;

use crate::walk::{
    collect_path_pattern_mentions, each_label_expr_child, expr_var_names,
    expr_var_names_outside_bodies, until_break,
};
use crate::Bearing;
use crate::{Clause, Expr, LabelExpr, PathPattern, Query};

mod pattern;

mod clause;

use clause::{call_import_vars, clause_anchor_names, walk_clause};
pub use clause::{
    call_scope_imports, clause_patterns, clause_read_var_names, clause_read_vars,
    try_for_each_pattern_expr,
};
pub use pattern::{
    any_pattern_payload, for_each_payload_field, pattern_anchor_variables,
    pattern_node_anchor_variables, patterns_share_an_anchor, walk_pattern_elements,
    walk_pattern_payloads, PatternPayload,
};

/// The syntactic role an expression occupies for a consumer that must tell
/// a value the statement reads from a name it writes (ADR-0363 decision 13):
/// [`ExprRole::Read`] is every expression evaluated against incoming rows;
/// [`ExprRole::WriteTarget`] is a `SET`/`REMOVE` target and every payload
/// expression of a `CREATE`/`MERGE` target pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExprRole {
    Read,
    WriteTarget,
}

/// How deeply [`walk_clauses_at`] and [`walk_expr`] descend from a clause's
/// own expression slots: either the whole query tree (projections, nested
/// bodies, and every child expression), each clause's own top-level slots
/// including projections and nested-body hooks without descending into
/// expressions, or just one clause's / pattern's direct expression slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkDescent {
    /// Whole query tree: clauses, projections, nested bodies, and every
    /// expression and subquery inside them.
    WholeTree,
    /// Clause-level top expressions (including projections, mid-clause phase
    /// hooks, and nested-body hooks) without descending inside each
    /// expression — for callers that run their own scoped expression walker.
    ClauseSlots,
    /// One clause's or pattern's top-level expression slots only
    /// ([`clause_read_vars`], [`try_for_each_pattern_expr`]),
    /// skipping projections, nested query/clause bodies, and descent into
    /// each expression.
    DirectSlots,
}

impl WalkDescent {
    pub(crate) fn descends_into_exprs(self) -> bool {
        match self {
            Self::WholeTree => true,
            Self::ClauseSlots | Self::DirectSlots => false,
        }
    }

    pub(crate) fn walks_projections_and_bodies(self) -> bool {
        match self {
            Self::WholeTree | Self::ClauseSlots => true,
            Self::DirectSlots => false,
        }
    }
}

/// Stage and part lifecycle transitions fired by [`walk_query_at`] around
/// stage/part `VALUE` definitions and clause lists.
#[derive(Clone, Copy)]
pub enum QueryPhase<'a> {
    /// Before walking `stage.value_defs` and `stage.parts`.
    StageBegin,
    /// Before walking a part's `value_defs` and `clauses`.
    PartBegin,
    /// After `part.value_defs` and before walking `part.clauses`.
    PartClauses,
    /// After `part.clauses` have completed.
    PartExit,
    /// After all parts of `stage` have completed.
    StageExit(&'a Query),
}

/// Mid-clause scoping transitions fired by [`walk_clause`] between a clause's
/// pre-binding expressions and its post-binding tail expressions.
#[derive(Clone, Copy)]
pub enum ClausePhase<'a> {
    /// Inside `MATCH … SEARCH`: after `search.spec` expressions and before
    /// `search.post_where`, when [`crate::SearchClause::bound_names`] enter
    /// scope.
    SearchBound(&'a crate::SearchClause),
    /// Inside `CALL proc(…) YIELD … WHERE …`: after procedure arguments and
    /// before `where_clause`, when yielded names enter scope.
    CallYieldBound,
    /// Inside `WITH`/`RETURN`: after projection `items` and `group_by` and
    /// before `order`, `skip`, `limit`, and `where_clause`, when projected
    /// aliases enter tail scope.
    ProjectionTail(&'a [crate::Projection]),
}

/// The clause-tree walk's one visitor: every callback has a no-op or
/// default-descent implementation, so a walk that needs one hook implements
/// one method and scoped callers can ride the canonical [`Clause`] dispatch
/// without duplicating clause matching.
pub trait ClauseVisitor<'a, B = ()> {
    /// A stage or part lifecycle transition during [`walk_query_with`] (see
    /// [`QueryPhase`]).
    fn on_query_phase(&mut self, _phase: QueryPhase<'a>) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// Every clause on entry, with its own nesting: `false` for the list's
    /// top-level clauses, `true` for every clause inside a `CALL { … }`
    /// body, a `WHEN` branch, a `FOREACH` body or an expression subquery.
    fn on_clause(&mut self, _clause: &'a Clause, _nested: bool) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// A mid-clause scoping transition (see [`ClausePhase`]).
    fn on_clause_phase(&mut self, _clause: &'a Clause, _phase: ClausePhase<'a>) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// Every clause on exit, after its expressions, phases, and nested
    /// bodies have completed.
    fn on_clause_exit(&mut self, _clause: &'a Clause, _nested: bool) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// Every expression, with its syntactic role. A
    /// [`Break`](ControlFlow::Break) stops the whole descent — this walk
    /// and every clause walk above it — at the first expression that
    /// answers, the early-exit seam [`Expr::any_deep`](crate::Expr::any_deep)
    /// and the fallible direct-slot enumerators ride.
    ///
    /// The descent enters an expression subquery's body itself, so an
    /// implementation must not also walk that body from here (it would be
    /// walked twice per nesting level — REL8-3925): read the expression's
    /// own names and leave the bodies to the descent.
    fn on_expr(&mut self, _expr: &'a Expr, _role: ExprRole) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// Every VALUE binding name.
    fn on_binding(&mut self, _name: &SmallName) {}

    /// Every VALUE definition clause. A [`Break`](ControlFlow::Break)
    /// stops the whole descent at the first definition that answers —
    /// [`query_any_value_def`]'s presence fold rides it.
    fn on_value_clause(&mut self, _def: &'a crate::ValueClause) -> ControlFlow<B> {
        ControlFlow::Continue(())
    }

    /// Whether [`Self::on_nested_query`] skips descending into `clause`'s
    /// nested query body (default `false`), keeping `descend_body` as the one
    /// descent so `nested = true` stays intact.
    fn skips_nested_query(&self, _clause: &'a Clause) -> bool {
        false
    }

    /// A nested query body (`CALL { … }`, `WHEN`/`ELSE` arm). Defaults to
    /// descending when [`Self::descent`] walks nested bodies unless
    /// [`Self::skips_nested_query`] vetoes it.
    fn on_nested_query(&mut self, clause: &'a Clause, query: &'a Query) -> ControlFlow<B>
    where
        Self: Sized,
    {
        if self.skips_nested_query(clause) {
            return ControlFlow::Continue(());
        }
        descend_body(query, self)
    }

    /// A `FOREACH` clause's loop body with its loop variable. Defaults to
    /// descending when [`Self::descent`] walks nested bodies.
    fn on_foreach(
        &mut self,
        _clause: &'a Clause,
        _variable: &'a SmallName,
        clauses: &'a [Clause],
    ) -> ControlFlow<B>
    where
        Self: Sized,
    {
        descend_body_clauses(clauses, self)
    }

    /// Called when a `Clause::Conditional` arrives with no `WHEN` branches
    /// (`try_conditional_arm_bodies` fails). Infallible visitors inherit the
    /// grammar-invariant panic; fallible visitors override it to turn `err`
    /// into their `Break` payload so the walk stops cleanly without panicking.
    fn on_invalid_conditional(&mut self, _clause: &'a Clause, err: relate_core::Error) -> B {
        panic!("a WHEN clause carries at least one branch: {err}")
    }

    /// How deeply the walk descends past each clause's own slots. Defaults
    /// to [`WalkDescent::WholeTree`]; non-descending per-clause slot
    /// enumerators pick [`WalkDescent::DirectSlots`].
    fn descent(&self) -> WalkDescent {
        WalkDescent::WholeTree
    }
}

/// The one `()`-returning callback adapter behind every public entry
/// ([`walk_query`], [`walk_value_clauses`], [`walk_clauses`] and
/// [`walk_clauses_with_roles`]): both callbacks run on everything they
/// see, the early-exit flow discarded. It carries the widest signatures
/// — each clause with its own nesting, each expression with its role —
/// and the narrower entries adapt their simpler callbacks onto it,
/// discarding what they do not report, so the forwarding is spelled
/// once.
struct RolesCallbacks<'v, C, E, B> {
    on_clause: &'v mut C,
    on_expr: &'v mut E,
    on_binding: &'v mut B,
}

impl<'v, 'a, C, E, B> ClauseVisitor<'a> for RolesCallbacks<'v, C, E, B>
where
    C: FnMut(&'a Clause, bool),
    E: FnMut(&'a Expr, ExprRole),
    B: FnMut(&SmallName),
{
    fn on_clause(&mut self, clause: &'a Clause, nested: bool) -> ControlFlow<()> {
        (self.on_clause)(clause, nested);
        ControlFlow::Continue(())
    }

    fn on_expr(&mut self, expr: &'a Expr, role: ExprRole) -> ControlFlow<()> {
        (self.on_expr)(expr, role);
        ControlFlow::Continue(())
    }

    fn on_binding(&mut self, name: &SmallName) {
        (self.on_binding)(name);
    }
}

/// The one expr-collecting visitor sink: every expression it sees feeds
/// [`crate::expr_vars`]. The pattern-mention walk
/// ([`crate::path_pattern_mentions`], in the name-collection module) folds
/// through it, so the `ControlFlow` plumbing of a collecting walk is not
/// re-fabricated per consumer.
pub(crate) struct ExprNameSink<'v> {
    pub(crate) out: &'v mut BTreeSet<SmallName>,
}

impl<'a> ClauseVisitor<'a> for ExprNameSink<'_> {
    fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<()> {
        expr_var_names(expr, self.out);
        ControlFlow::Continue(())
    }
}

/// The one clause-tree visitor behind both subquery-name walks
/// ([`exists_outer_vars`], [`correlated_reads`]): every Read-role
/// expression's variables and every pattern's mentions into `mentioned`,
/// every pattern's bound anchors into `bound` — one collection per kind,
/// filled in the one descent, so the two walks never re-walk the query
/// and never share a set through borrow plumbing.
#[derive(Default)]
struct OuterNameSink {
    mentioned: BTreeSet<SmallName>,
    bound: BTreeSet<SmallName>,
    expands_scope: bool,
}

impl<'a> ClauseVisitor<'a> for OuterNameSink {
    fn on_clause(&mut self, clause: &'a Clause, _nested: bool) -> ControlFlow<()> {
        // Every pattern the clause carries contributes its mentions (including
        // CREATE/MERGE target payloads, which the Read filter skips in
        // `on_expr`) and its anchors to `bound`, plus any `CALL (vars)` import
        // list reading from the enclosing row.
        for path in clause_patterns(clause) {
            collect_path_pattern_mentions(path, &mut self.mentioned);
        }
        self.bound.extend(clause_anchor_names(clause));
        self.mentioned
            .extend(call_import_vars(clause).iter().cloned());
        if clause.projects_star()
            || matches!(
                clause,
                Clause::CallSubquery {
                    scope: crate::CallScope::Wildcard,
                    ..
                } | Clause::Catalog(_)
            )
        {
            self.expands_scope = true;
        }
        ControlFlow::Continue(())
    }

    fn on_expr(&mut self, expr: &'a Expr, role: ExprRole) -> ControlFlow<()> {
        if matches!(role, ExprRole::Read) {
            expr_var_names_outside_bodies(expr, &mut self.mentioned);
        }
        ControlFlow::Continue(())
    }
}

/// Which outer bindings an expression subquery body may read:
/// - [`Self::All`]: at least one clause expands the whole scope (`WITH *`,
///   `RETURN *`, `CALL (*) { … }`) or carries parser-level expressions lowered
///   at runtime ([`Clause::Catalog`], e.g. `SHOW … WHERE …` / `SHOW SETTINGS`),
///   so every outer binding must remain visible.
/// - [`Self::Named`]: no such clause is present, so only outer bindings named
///   in the set can be read by the body.
#[derive(Debug, PartialEq, Eq)]
pub enum OuterRefs {
    All,
    Named(BTreeSet<SmallName>),
}

/// Which outer bindings `query` may read, collected in one descent:
/// [`OuterRefs::All`] if any clause expands the whole scope (`WITH *`,
/// `RETURN *`, `CALL (*) { … }`) or is a [`Clause::Catalog`] whose expressions
/// are lowered at runtime, otherwise [`OuterRefs::Named`] with every variable
/// name the body mentions ([`exists_outer_vars`]).
pub fn subquery_outer_refs(query: &Query) -> OuterRefs {
    let sink = outer_name_sink(query);
    if sink.expands_scope {
        OuterRefs::All
    } else {
        OuterRefs::Named(sink.mentioned)
    }
}

/// Every name a subquery body mentions — the over-approximation
/// documented on [`crate::expr_vars`]. The scan is the canonical clause walk,
/// not a slot list: every Read-role expression (the walk table in this
/// module owns the slot enumeration — a projection's `group_by`, a
/// CALL's `where`, a search spec, a `SET` value, and the UNION arms,
/// `NEXT` stages and nested bodies a hand-enumerated parts walk cannot
/// reach), plus every name a clause's patterns mention
/// ([`crate::path_pattern_mentions`]: a pattern's names are values the
/// expression needs from the surrounding row, `expr_vars`' documented
/// rule — a `CREATE`/`MERGE` target pattern included, whose WriteTarget
/// payload the Read filter skips by design).
///
/// The sink is typed and ordered: a [`BTreeSet`] of [`SmallName`], so a
/// caller reads names in the one deterministic (text) order and never
/// re-parses a `String` back into a name.
pub fn exists_outer_vars(query: &Query, out: &mut BTreeSet<SmallName>) {
    out.extend(outer_name_sink(query).mentioned);
}

/// The one descent behind both subquery-name walks: `query`'s mentioned
/// and bound names, filled by [`OuterNameSink`].
fn outer_name_sink(query: &Query) -> OuterNameSink {
    let mut sink = OuterNameSink::default();
    let _ = walk_query_at(query, false, &mut sink);
    sink
}

/// The names a subquery body **correlates** on: every name it reads or
/// mentions ([`exists_outer_vars`]) minus the names its own patterns bind
/// ([`pattern_anchor_variables`] per [`clause_patterns`]) — the one IR fact
/// behind a caller that must hand a body's enclosing row the columns it
/// reads without pre-binding what it binds for itself (an aggregating
/// projection's seed; REL8-2023 issue 64). One descent collects both
/// sides: the visitor that fills `mentioned` records every pattern's
/// anchors in `bound` beside their mentions, so the difference is a set
/// subtraction — never a second walk of the same query.
pub fn correlated_reads(query: &Query, out: &mut HashSet<String>) {
    let mut names = BTreeSet::new();
    collect_correlated_reads(query, &mut names);
    out.extend(names.iter().map(SmallName::to_string));
}

/// Typed core of [`correlated_reads`], for the internal callers that
/// collect into a [`BTreeSet`] of [`SmallName`].
pub(crate) fn collect_correlated_reads(query: &Query, out: &mut BTreeSet<SmallName>) {
    let sink = outer_name_sink(query);
    out.extend(
        sink.mentioned
            .into_iter()
            .filter(|name| !sink.bound.contains(name)),
    );
}

/// Pre-order walk over a statement's clause tree.
///
/// `on_clause` sees every clause, `on_expr` every expression and
/// `on_binding` every VALUE definition binding name in the statement:
/// UNION-arm `parts`, `NEXT` stages, `CALL { … }` subqueries,
/// `WHEN` branches, `FOREACH` bodies and the queries inside expression
/// subqueries (`EXISTS`/`COUNT`/`COLLECT { … }`) are all descended into.
/// The matches are exhaustive over [`Clause`], [`crate::PatternElement`] and the
/// item enums, so a new variant fails compilation here instead of
/// silently skipping a subtree the way an [`Expr::children`] fold skips the
/// pattern/subquery variants.
pub fn walk_query<'a>(
    query: &'a Query,
    on_clause: &mut impl FnMut(&'a Clause),
    on_expr: &mut impl FnMut(&'a Expr),
    on_binding: &mut impl FnMut(&SmallName),
) {
    let _ = walk_query_at(
        query,
        false,
        &mut RolesCallbacks {
            on_clause: &mut |clause: &'a Clause, _nested: bool| on_clause(clause),
            on_expr: &mut |expr: &'a Expr, _role: ExprRole| on_expr(expr),
            on_binding,
        },
    );
}

fn walk_value_clauses_at<'a, B, V: ClauseVisitor<'a, B>>(
    value_defs: &'a [crate::ValueClause],
    visitor: &mut V,
) -> ControlFlow<B> {
    for value_clause in value_defs {
        visitor.on_value_clause(value_clause)?;
        for binding in &value_clause.bindings {
            walk_expr(&binding.expr, ExprRole::Read, visitor)?;
            visitor.on_binding(&binding.name);
        }
    }
    ControlFlow::Continue(())
}

pub fn walk_value_clauses<'a>(
    value_defs: &'a [crate::ValueClause],
    on_clause: &mut impl FnMut(&'a Clause),
    on_expr: &mut impl FnMut(&'a Expr),
    on_binding: &mut impl FnMut(&SmallName),
) {
    let _ = walk_value_clauses_at(
        value_defs,
        &mut RolesCallbacks {
            on_clause: &mut |clause: &'a Clause, _nested: bool| on_clause(clause),
            on_expr: &mut |expr: &'a Expr, _role: ExprRole| on_expr(expr),
            on_binding,
        },
    );
}

/// The visitor behind both VALUE-definition traversals: the clause sink
/// alone, so every other callback stays at its no-op default.
struct ValueDefSink<'v, F> {
    visit: &'v mut F,
}

impl<'v, 'a, F> ClauseVisitor<'a> for ValueDefSink<'v, F>
where
    F: FnMut(&'a crate::ValueClause) -> ControlFlow<()>,
{
    fn on_value_clause(&mut self, def: &'a crate::ValueClause) -> ControlFlow<()> {
        (self.visit)(def)
    }
}

/// The whole-tree VALUE-definition traversal, early-exit: `visit` runs
/// on every VALUE definition clause the exhaustive clause-tree descent
/// reaches — the query's own and its parts' lists, every `NEXT` stage's,
/// and every nested body's (a `CALL { … }` body, a `WHEN`/`ELSE` arm, a
/// `FOREACH` body, an expression subquery, at any depth) — and a
/// [`Break`](ControlFlow::Break) stops the whole descent at the first
/// definition that answers, so a presence probe never walks past its
/// hit. The clause-variant descent lives in the walk table
/// ([`walk_query_at`]/[`walk_clauses_at`]), never hand-matched here: a
/// nesting position the table gains surfaces here the same day.
pub(crate) fn walk_query_value_defs<'a>(
    query: &'a Query,
    visit: &mut impl FnMut(&'a crate::ValueClause) -> ControlFlow<()>,
) -> ControlFlow<()> {
    walk_query_at(query, false, &mut ValueDefSink { visit })
}

/// [`walk_query_value_defs`] over a clause list, for plan shapes that
/// store clauses directly rather than as a [`Query`] (e.g. a logical
/// plan's parts): every VALUE definition clause the clause-tree descent
/// reaches from `clauses` — every nested body's, at any depth. A bare
/// clause list carries no VALUE definitions of its own, so the descent
/// is the whole traversal.
pub fn walk_clauses_value_defs<'a>(
    clauses: &'a [Clause],
    visit: &mut impl FnMut(&'a crate::ValueClause) -> ControlFlow<()>,
) -> ControlFlow<()> {
    walk_clauses_at(clauses, false, &mut ValueDefSink { visit })
}

/// Whether any VALUE definition sits anywhere in `query` — the presence
/// fold over [`walk_query_value_defs`]' one traversal: its own stage and
/// part lists, every `NEXT` stage's, and every nested body's, at any
/// depth. The VALUE-presence classifiers read this one answer instead of
/// hand-matching clause variants.
pub fn query_any_value_def(query: &Query) -> bool {
    walk_query_value_defs(query, &mut |_| ControlFlow::Break(())).is_break()
}

/// The nesting-aware walk over one query: `nested` is the caller's context
/// (a `CALL { … }` body, a `WHEN` branch or an expression subquery is
/// nested), and every clause callback receives the clause's own nesting as
/// data — never derived from the callback order. The crate-internal
/// visitor seam: the adapters and sinks in this module and the
/// name-collection visitors (`walk/vars.rs`) ride it directly.
///
/// While a planning poll is armed and tripped (relate-core's
/// `planning_pruned`), the walk returns `Continue` without descending: the
/// result is then incomplete, and the caller's stage boundary
/// (`check_planning`) fails the statement before it is consumed. Every
/// recursion into a nested body passes through here, so this is the one gate.
pub(crate) fn walk_query_at<'a, B, V: ClauseVisitor<'a, B>>(
    query: &'a Query,
    nested: bool,
    visitor: &mut V,
) -> ControlFlow<B> {
    // The statement was cancelled while planning: do not descend. The result
    // is incomplete and never consumed — the stage boundary's
    // `check_planning` fails the statement first (planning poll).
    if relate_core::planning_pruned() {
        return ControlFlow::Continue(());
    }
    // `NEXT` is a statement stage, not a nested body: every stage of the
    // chain walks at the head's own nesting, through the one stage cursor
    // (`Query::stages`), never a hand-rolled `while let` loop per stage.
    for stage in query.stages() {
        visitor.on_query_phase(QueryPhase::StageBegin)?;
        walk_value_clauses_at(&stage.value_defs, visitor)?;
        for part in &stage.parts {
            visitor.on_query_phase(QueryPhase::PartBegin)?;
            walk_value_clauses_at(&part.value_defs, visitor)?;
            visitor.on_query_phase(QueryPhase::PartClauses)?;
            walk_clauses_at(&part.clauses, nested, visitor)?;
            visitor.on_query_phase(QueryPhase::PartExit)?;
        }
        visitor.on_query_phase(QueryPhase::StageExit(stage))?;
    }
    ControlFlow::Continue(())
}

/// Walk `query` (its stages, stage/part `VALUE` definitions, and clause
/// trees) through a caller-supplied [`ClauseVisitor`], preserving early-exit
/// [`ControlFlow::Break`] payloads — the query-level twin of
/// [`walk_clauses_with`].
pub fn walk_query_with<'a, B, V: ClauseVisitor<'a, B>>(
    query: &'a Query,
    visitor: &mut V,
) -> ControlFlow<B> {
    walk_query_at(query, false, visitor)
}

/// [`walk_query`] over a clause list, for plan shapes that store clauses
/// directly rather than as a [`Query`] (e.g. a logical plan's parts).
pub fn walk_clauses<'a>(
    clauses: &'a [Clause],
    on_clause: &mut impl FnMut(&'a Clause),
    on_expr: &mut impl FnMut(&'a Expr),
    on_binding: &mut impl FnMut(&SmallName),
) {
    let _ = walk_clauses_at(
        clauses,
        false,
        &mut RolesCallbacks {
            on_clause: &mut |clause: &'a Clause, _nested: bool| on_clause(clause),
            on_expr: &mut |expr: &'a Expr, _role: ExprRole| on_expr(expr),
            on_binding,
        },
    );
}

/// [`walk_clauses`] with each expression's [`ExprRole`], reporting each
/// clause with a `nested` flag: `false` for the top-level clauses of
/// `clauses`, `true` for every clause inside a `CALL { … }` body, a `WHEN`
/// branch, a `FOREACH` body or an expression subquery.
pub fn walk_clauses_with_roles<'a>(
    clauses: &'a [Clause],
    on_clause: &mut impl FnMut(&'a Clause, bool),
    on_expr: &mut impl FnMut(&'a Expr, ExprRole),
    on_binding: &mut impl FnMut(&SmallName),
) {
    let _ = walk_clauses_at(
        clauses,
        false,
        &mut RolesCallbacks {
            on_clause,
            on_expr,
            on_binding,
        },
    );
}

/// Walk `clauses` through a caller-supplied [`ClauseVisitor`], preserving
/// early-exit [`ControlFlow::Break`] payloads — the public seam behind
/// scoped clause walkers that ride the canonical [`Clause`] dispatch.
pub fn walk_clauses_with<'a, B, V: ClauseVisitor<'a, B>>(
    clauses: &'a [Clause],
    visitor: &mut V,
) -> ControlFlow<B> {
    walk_clauses_at(clauses, false, visitor)
}

/// Descend into a nested query body (`CALL { … }`, `WHEN`/`ELSE`, expression
/// subqueries) whenever `visitor.descent()` walks nested bodies.
fn descend_body<'a, B, V: ClauseVisitor<'a, B>>(
    query: &'a Query,
    visitor: &mut V,
) -> ControlFlow<B> {
    if visitor.descent().walks_projections_and_bodies() {
        walk_query_at(query, true, visitor)?;
    }
    ControlFlow::Continue(())
}

/// Descend into a nested clause-list body (`FOREACH`) whenever
/// `visitor.descent()` walks nested bodies.
fn descend_body_clauses<'a, B, V: ClauseVisitor<'a, B>>(
    clauses: &'a [Clause],
    visitor: &mut V,
) -> ControlFlow<B> {
    if visitor.descent().walks_projections_and_bodies() {
        walk_clauses_at(clauses, true, visitor)?;
    }
    ControlFlow::Continue(())
}

/// The one clause-list walk: `nested` is the list's own context, and the
/// nested bodies it descends into pass `true`.
fn walk_clauses_at<'a, B, V: ClauseVisitor<'a, B>>(
    clauses: &'a [Clause],
    nested: bool,
    visitor: &mut V,
) -> ControlFlow<B> {
    for clause in clauses {
        walk_clause(clause, nested, visitor)?;
    }
    ControlFlow::Continue(())
}

/// Pre-order expression walk used by [`walk_query`]: unlike
/// [`Expr::visit`], descends into the pattern- and subquery-bearing
/// variants that [`Expr::children`] deliberately skips. The enclosing
/// [`ExprRole`] is handed to the callback and inherited by every child.
/// The callback answers with [`ControlFlow`]: a [`Break`](ControlFlow::Break)
/// stops the whole descent — this walk and every clause walk above it —
/// at the first expression that answers, the early-exit seam
/// [`Expr::any_deep`](crate::Expr::any_deep) rides.
pub(crate) fn walk_expr<'a, B, V: ClauseVisitor<'a, B>>(
    expr: &'a Expr,
    role: ExprRole,
    visitor: &mut V,
) -> ControlFlow<B> {
    #[cfg(feature = "fuzz-counters")]
    crate::work_counter::tick();
    visitor.on_expr(expr, role)?;
    if !visitor.descent().descends_into_exprs() {
        return ControlFlow::Continue(());
    }
    // An expression-subquery body is walked as a nested query instead of
    // the generic child descent — the one accessor decides which
    // expressions open one (a new variant extends it, not every walk).
    match expr.bearing() {
        Some(Bearing::Subquery { query, .. }) => walk_query_at(query, true, visitor),
        Some(Bearing::Pattern(path)) => walk_pattern(path, role, visitor),
        None => {
            // Every scope-bearing variant is matched above (the
            // classification and the match read the same `bearing`
            // answer), so what remains is the flat child walk, folded
            // through the one early-exit policy.
            expr.each_child_until(&mut |child| walk_expr(child, role, visitor))
        }
    }
}

/// [`Expr::any_deep`](crate::Expr::any_deep)'s descent, spelled beside
/// the other visitor adapters: `pred` over `expr` and every descendant
/// the one deep pre-order walk ([`walk_expr`]) reaches, short-circuit at
/// the first expression that answers — the probe's home module
/// (`walk`) keeps only the delegation.
pub(crate) fn expr_any_deep(expr: &Expr, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
    struct PredSink<'v, P>
    where
        P: FnMut(&Expr) -> bool,
    {
        pred: &'v mut P,
    }

    impl<'v, 'a, P> ClauseVisitor<'a> for PredSink<'v, P>
    where
        P: FnMut(&Expr) -> bool,
    {
        fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<()> {
            if (self.pred)(expr) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }

    walk_expr(expr, ExprRole::Read, &mut PredSink { pred }).is_break()
}

/// Every expression a path pattern carries — each payload field's, then
/// the pattern's own `WHERE` — each level folded through the one
/// early-exit policy. The pattern's *binding* positions are not walked
/// here: the canonical anchor list ([`pattern_anchor_variables`]) owns
/// them, so this walk streams expressions only and a reader needing
/// "every name a pattern mentions" reads that list beside this walk
/// ([`crate::path_pattern_mentions`], the name-collection module's
/// collector built on both).
pub(crate) fn walk_pattern<'a, B, V: ClauseVisitor<'a, B>>(
    pattern: &'a PathPattern,
    role: ExprRole,
    visitor: &mut V,
) -> ControlFlow<B> {
    until_break(
        |visit| walk_pattern_payloads(pattern, &mut |payload| visit(payload)),
        |payload| {
            until_break(
                |visit| for_each_payload_field(payload, &mut |expr| visit(expr)),
                |expr| walk_expr(expr, role, visitor),
            )
        },
    )?;
    if let Some(where_clause) = pattern.where_clause.as_deref() {
        return walk_expr(where_clause, role, visitor);
    }
    ControlFlow::Continue(())
}

/// The expressions inside a label expression's dynamic (`$(…)`) forms.
fn walk_label_expr<'a, B, V: ClauseVisitor<'a, B>>(
    label_expr: &'a LabelExpr,
    role: ExprRole,
    visitor: &mut V,
) -> ControlFlow<B> {
    until_break(
        |visit| each_label_expr_child(label_expr, &mut |child| visit(child)),
        |child| walk_expr(child, role, visitor),
    )
}

#[cfg(test)]
mod nested_tests;
#[cfg(test)]
mod tests;
