//! The payload-generic scope-ordered clause walk: which names are in
//! scope at each clause of a statement body — the bindings each clause
//! shape makes and the UNION arm, NEXT stage, `CALL { }` body, `FOREACH`
//! body and conditional-arm seeds — as one walk a payload-carrying
//! consumer consults through [`ScopeOrderedVisit`]. `ExprScope`'s
//! `classify_body` (the sibling carrier module) stays the kind-only
//! consumers' simpler fold; this walk is its progression, generalized
//! over the payload and extended to the shapes those consumers never
//! needed (the UNWIND/FOR alias, the subquery export, the page tails).
//! Beside the carrier so the scope concept keeps one home, and re-exported
//! through [`super`](super) beside `ExprScope`.

use crate::ident_hash::{IdentHashMap, IdentHashSet};
use relate_names::SmallName;

use relate_error::EngineError;
use relate_parser::{Clause, Expr, LoadCSVClause, ReturnItem, Statement};

use crate::ast::collect::{for_each_pattern_where, project_with, walk_statement_scoped};
use crate::ast::naming::effective_name;
use crate::ast::tree::{
    walk_clause_expr_roots, walk_projection_expr_positions, ClauseExprPosition,
};

/// The payload-derivation visitor the one scope-ordered clause walk
/// ([`walk_scope_ordered`]) consults: how each binding shape's payload
/// is decided — a WITH/RETURN item's expression, an UNWIND/FOR source —
/// and the check one expression runs against the bindings the walk
/// holds there. `V` is the payload every binding carries; the walk
/// owns which names are in scope, the projection's star/pacing rule and
/// every nested-body seed, so a consumer states its payload policy and
/// its checks and nothing else.
pub(crate) trait ScopeOrderedVisit<V: Clone + PartialEq> {
    /// The payload a projection item's expression carries against the
    /// clause's input bindings; `None` leaves the item's alias
    /// undecided. The item's expression, not the whole item: both
    /// implementors read only it (paren-transparently, through
    /// [`crate::ast::tree::unparen`]), and a VALUE binding's payload is
    /// the same question over its own expression — so the walk's
    /// projection and binding sites pass one shape.
    fn item_payload(&self, expr: &Expr, incoming: &IdentHashMap<SmallName, V>) -> Option<V>;

    /// The payload an UNWIND/FOR alias binds from its source expression,
    /// resolved against the clause's input bindings — the source
    /// evaluates against the clause's input, the alias's own incoming
    /// binding included (`UNWIND x AS x`, which the declaration rules
    /// refuse as a re-binding before any type question, reads the
    /// incoming `x`); `None` leaves the alias undecided.
    fn unwind_payload(&self, source: &Expr, bindings: &IdentHashMap<SmallName, V>) -> Option<V>;

    /// The payload a `LOAD CSV` row alias binds — decided by the clause's
    /// own shape (`WITH HEADERS` makes the row a map, otherwise a list),
    /// never by an expression; `None` (the default) leaves the alias
    /// undecided, which every payload that never types rows keeps.
    fn load_csv_payload(&self, _load: &LoadCSVClause) -> Option<V> {
        None
    }

    /// The payloads a pattern-bearing clause (MATCH/CREATE/MERGE) binds,
    /// in binding order — the walk inserts them before the clause's own
    /// expressions are checked, so a `WHERE` reads its pattern's names.
    /// The fold's one failure is the nested-quantified-path structural
    /// rejection a hand-built AST can carry (the parser refuses the
    /// shape): it propagates as the canonical walk's own typed error —
    /// the same rejection the scope pass raises for the shape — never a
    /// panic.
    fn pattern_payloads(&self, clause: &Clause) -> Result<Vec<(SmallName, V)>, EngineError>;

    /// The check one expression runs, against the bindings its position
    /// evaluates in — a projection's items the clause input, its tail
    /// slots the projection, every other clause's roots the scope after
    /// the clause's own bindings.
    fn check_expr(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, V>,
    ) -> Result<(), EngineError>;

    /// The check a *projection item's* expression runs, against the
    /// clause's input bindings — the one position whose expressions the
    /// walk can name as a projection's, so a payload whose verdicts
    /// differ between a projection item and every other expression
    /// (the boolean-position typing of an aggregating call's return,
    /// live 2026.10.2) overrides this; the default is the ordinary
    /// expression check, which every existing payload keeps.
    fn check_projection_item(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, V>,
    ) -> Result<(), EngineError> {
        self.check_expr(expr, bindings)
    }

    /// The check a *predicate* slot runs: the `WHERE` of a `MATCH`, a
    /// `WITH`'s tail or a `CALL … YIELD`, a pattern element's or group's
    /// own `WHERE`, a conditional branch's `WHEN`. The slot's expression
    /// is a boolean position, so a payload whose verdicts differ between
    /// a predicate and a value overrides this; the default is the
    /// ordinary expression check, which every existing payload keeps.
    fn check_predicate(
        &self,
        expr: &Expr,
        bindings: &IdentHashMap<SmallName, V>,
    ) -> Result<(), EngineError> {
        self.check_expr(expr, bindings)
    }
}

/// The one scope-ordered clause walk: which names are in scope at each
/// clause of a statement body — the bindings each clause shape makes
/// (a pattern's before its own `WHERE` reads them, a projection's after
/// its items and before its tail slots, an UNWIND/FOR alias after its
/// source) — over the one statement-body ladder
/// ([`walk_statement_scoped`], the statement-shape home
/// `crate::ast::collect` owns beside the chain cursors), with the
/// visitor ([`ScopeOrderedVisit`]) owning the payload. The bindings map
/// is the payload-carrying consumer's scope — the same model `ExprScope`
/// carries for the kind-only rules — borrowed as the incoming seed and
/// returned as the statement's resulting bindings, so recursive calls
/// borrow their seed and a `?` return leaves the caller's seed
/// untouched.
pub(crate) fn walk_scope_ordered<V: Clone + PartialEq>(
    stmt: &Statement,
    bindings: &IdentHashMap<SmallName, V>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<IdentHashMap<SmallName, V>, EngineError> {
    walk_statement_scoped(
        stmt,
        bindings,
        &|defs, bindings| bind_value_defs_ordered(defs, bindings, visit),
        &|clauses, bindings| walk_clauses_scope_ordered(clauses, bindings, visit),
    )
}

fn bind_value_defs_ordered<V: Clone + PartialEq>(
    value_defs: &[relate_parser::ValueClause],
    bindings: &mut IdentHashMap<SmallName, V>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<(), EngineError> {
    for vc in value_defs {
        let mut next_bindings = Vec::with_capacity(vc.bindings.len());
        for binding in &vc.bindings {
            visit.check_expr(&binding.expr, bindings)?;
            next_bindings.push((
                binding.name.clone(),
                visit.item_payload(&binding.expr, bindings),
            ));
        }
        for (name, payload) in next_bindings {
            rebind_alias(bindings, &name, payload);
        }
    }
    Ok(())
}

/// The clause-ordered half of [`walk_scope_ordered`]: one body's clauses
/// in order, each clause's expressions checked against the bindings
/// visible at that point, then the clause's own bindings applied.
fn walk_clauses_scope_ordered<V: Clone + PartialEq>(
    clauses: &[Clause],
    bindings: &mut IdentHashMap<SmallName, V>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<(), EngineError> {
    for clause in clauses {
        match clause {
            Clause::Match(_) | Clause::Create(_) | Clause::Merge(_) => {
                for (name, payload) in visit.pattern_payloads(clause)? {
                    bindings.insert(name, payload);
                }
                // A MATCH's predicate slots read the scope after its own
                // pattern bindings, so its element WHEREs and its clause
                // WHERE answer against them (a nested-body payload's
                // `check_predicate` default keeps the plain expression
                // check, unchanged).
                if let Clause::Match(mc) = clause {
                    for_each_pattern_where(&mc.pattern, &mut |expr| {
                        visit.check_predicate(expr, bindings)
                    })?;
                }
                if let Some(expr) = clause.predicate_where() {
                    visit.check_predicate(expr, bindings)?;
                }
                check_roots(clause, bindings, visit)?;
            }
            Clause::With(with) => {
                check_projection(bindings, &ProjectionClause::of_with(with), visit)?
            }
            Clause::Return(return_) => {
                check_projection(bindings, &ProjectionClause::of_return(return_), visit)?
            }
            Clause::Unwind(unwind) => {
                check_roots(clause, bindings, visit)?;
                // The source's payload is resolved against the clause's
                // input — the one rule the FOREACH arm shares — then the
                // alias re-binds to it in the enclosing scope.
                let payload = visit.unwind_payload(&unwind.expr, bindings);
                rebind_alias(bindings, &unwind.alias, payload);
            }
            Clause::Foreach(foreach) => {
                visit.check_expr(&foreach.list_expr, bindings)?;
                // The loop variable is scoped to the body: its payload
                // resolves against the clause's input (the same rule the
                // UNWIND arm reads), then the body's clone re-binds it.
                let payload = visit.unwind_payload(&foreach.list_expr, bindings);
                let mut body = bindings.clone();
                rebind_alias(&mut body, &foreach.variable, payload);
                walk_clauses_scope_ordered(&foreach.clauses, &mut body, visit)?;
            }
            Clause::CallSubquery(call) => {
                let body = walk_scope_ordered(&call.statement, bindings, visit)?;
                // The body's exports bind in the enclosing scope, typed
                // only when the canonical derivation names them and the
                // body is one plain linear projection (a UNION's arms
                // would need per-arm agreement) — each export re-binds
                // its name through the one re-binding rule (an undecided
                // payload clears the stale entry, never keeps it).
                if call.statement.union.is_none() && call.statement.next.is_none() {
                    if let Some(exports) =
                        crate::output_vars::compute_subquery_output_vars(&call.statement)
                    {
                        for name in exports {
                            let payload = body.get(&name).cloned();
                            rebind_alias(bindings, &name, payload);
                        }
                    }
                }
            }
            Clause::LoadCSV(load) => {
                check_roots(clause, bindings, visit)?;
                // The source evaluates against the clause's input; the
                // alias then binds to the row shape the clause decides.
                rebind_alias(bindings, &load.alias, visit.load_csv_payload(load));
            }
            Clause::CallProcedure(procedure) => {
                // Arguments evaluate against the clause's input; the
                // yields bind through `rebind_alias` (clearing any stale
                // outer payload on a shadowed name) before the clause's
                // own `WHERE` reads them.
                crate::ast::tree::walk_call_procedure_scoped(
                    procedure,
                    bindings,
                    |bindings, arg| visit.check_expr(arg, bindings),
                    |bindings, yields| {
                        for name in yields.effective_names() {
                            rebind_alias(bindings, &name, None);
                        }
                        Ok(())
                    },
                    |bindings, expr| visit.check_predicate(expr, bindings),
                )?;
            }
            Clause::Conditional(conditional) => {
                // The canonical root enumeration checks the clause's own
                // expressions — the WHEN predicates — against the
                // clause's input, exactly as every other arm's roots;
                // the predicate-slot form answers for each branch's
                // boolean position, and the bodies are nested statements
                // the arm walks below.
                for branch in &conditional.branches {
                    visit.check_predicate(&branch.predicate, bindings)?;
                }
                check_roots(clause, bindings, visit)?;
                bind_conditional_exports(conditional, bindings, visit)?;
            }
            // No bindings of their own: the canonical root enumeration
            // still checks their expressions (a `SET` value, a `USE`
            // graph expression, a SHOW `WHERE`, an index key).
            Clause::Delete(_)
            | Clause::Set(_)
            | Clause::Remove(_)
            | Clause::Use(_)
            | Clause::Finish(_)
            | Clause::StandaloneOrderBy(_)
            | Clause::CreateIndex(_)
            | Clause::DropIndex(_)
            | Clause::CreateConstraint(_)
            | Clause::DropConstraint(_)
            | Clause::AlterCurrentGraphType(_)
            | Clause::CreateGraphType(_)
            | Clause::ShowGraphType(_)
            | Clause::ShowCurrentGraphType(_)
            | Clause::AlterDatabase(_)
            | Clause::ShowFunctions(_)
            | Clause::ShowConstraints(_)
            | Clause::ShowIndexes(_)
            | Clause::ShowDatabases(_)
            | Clause::ShowRoles(_)
            | Clause::ShowServers(_)
            | Clause::ShowUsers(_)
            | Clause::ShowProcedures(_)
            | Clause::ShowSettings(_)
            | Clause::ShowTransactions(_)
            | Clause::TerminateTransactions(_) => check_roots(clause, bindings, visit)?,
        }
    }
    Ok(())
}

/// Walk every arm of a conditional clause (`WHEN` branches and optional
/// `ELSE`) and re-bind any output columns whose decided payloads agree
/// across all arms into `bindings`.
///
/// The arms' terminal projections' names are the conditional's output
/// columns — a following `NEXT` stage reads them like a `CALL` subquery's
/// exports, so each arm walks its own scope and a column every arm names
/// and decides to the same payload re-binds the enclosing one (any other
/// column stays undecided — [`rebind_alias`] clears its stale pin). Every
/// arm walks unconditionally so a scoped rejection inside a write-only or
/// omitted arm still fires; an arm with no derivable columns ends export
/// agreement so a later tabular arm cannot resurrect it.
fn bind_conditional_exports<V: Clone + PartialEq>(
    conditional: &relate_parser::ConditionalClause,
    bindings: &mut IdentHashMap<SmallName, V>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<(), EngineError> {
    enum ExportAgreement<V> {
        Unseen,
        Agreed(Vec<(SmallName, Option<V>)>),
        Disagreed,
    }

    let mut agreement = ExportAgreement::Unseen;
    let seed: IdentHashSet<SmallName> = bindings.keys().cloned().collect();
    for body in crate::call_scope::conditional_bodies(conditional) {
        let arm = walk_scope_ordered(body, bindings, visit)?;
        // Only a plain linear body (no UNION, no NEXT of its own) exports
        // statically; every other shape stays conservative (runtime-typed).
        let columns = (body.union.is_none() && body.next.is_none())
            .then(|| crate::output_vars::compute_subquery_output_vars_seeded(body, &seed))
            .flatten();
        let Some(columns) = columns else {
            agreement = ExportAgreement::Disagreed;
            continue;
        };
        match &mut agreement {
            ExportAgreement::Unseen => {
                let first = columns
                    .into_iter()
                    .map(|name| {
                        let payload = arm.get(&name).cloned();
                        (name, payload)
                    })
                    .collect();
                agreement = ExportAgreement::Agreed(first);
            }
            ExportAgreement::Agreed(agreed_columns) => {
                for (name, payload) in agreed_columns.iter_mut() {
                    match arm.get(name) {
                        Some(decided) if payload.as_ref() == Some(decided) => {}
                        _ => *payload = None,
                    }
                }
            }
            ExportAgreement::Disagreed => {}
        }
    }
    if let ExportAgreement::Agreed(exports) = agreement {
        for (name, payload) in exports {
            rebind_alias(bindings, &name, payload);
        }
    }
    Ok(())
}

/// One alias re-binding step, stated once for every binding clause
/// (`VALUE`, `UNWIND`, `FOREACH`, `LOAD CSV`, `CALL` subquery/procedure,
/// `Conditional`): the alias re-binds to `payload` in `scope`, and an
/// undecided (`None`) payload clears any stale pin of the name rather than
/// keeping an earlier binding that no longer describes it.
fn rebind_alias<V: Clone>(
    scope: &mut IdentHashMap<SmallName, V>,
    alias: &SmallName,
    payload: Option<V>,
) {
    scope.remove(alias);
    if let Some(payload) = payload {
        scope.insert(alias.clone(), payload);
    }
}

/// One projection clause's slot shapes — the WITH/RETURN fields the
/// scope-ordered walk's projection step reads, bundled so the step stays
/// under the argument-count bound (the `DispatchCtx` convention); a
/// `RETURN` carries no `WHERE`, which its constructor states.
struct ProjectionClause<'a> {
    items: &'a [ReturnItem],
    group_by: Option<&'a relate_parser::GroupBySpec>,
    order_by: &'a [relate_parser::OrderByItem],
    skip: Option<&'a Expr>,
    limit: Option<&'a Expr>,
    where_expr: Option<&'a Expr>,
}

impl<'a> ProjectionClause<'a> {
    fn of_with(with: &'a relate_parser::WithClause) -> Self {
        Self {
            items: &with.items,
            group_by: with.group_by.as_ref(),
            order_by: &with.order_by,
            skip: with.skip.as_ref(),
            limit: with.limit.as_ref(),
            where_expr: with.where_expr.as_ref(),
        }
    }

    fn of_return(return_: &'a relate_parser::ReturnClause) -> Self {
        Self {
            items: &return_.items,
            group_by: return_.group_by.as_ref(),
            order_by: &return_.order_by,
            skip: return_.skip.as_ref(),
            limit: return_.limit.as_ref(),
            where_expr: None,
        }
    }
}

/// A `WITH`/`RETURN` projection: the items are checked against the
/// clause's input (a same-clause alias is not visible to a sibling
/// item), the tail slots — group keys, `ORDER BY`, `SKIP`, `LIMIT`, a
/// `WITH`'s `WHERE` — against the projection, and the projection then
/// replaces the scope through the one star/pacing skeleton
/// ([`project_with`], the same skeleton every other payload fold uses).
/// The slot enumeration is the canonical one
/// ([`walk_projection_expr_positions`], the positional form of
/// [`for_each_projection_slot`](crate::ast::tree) — star-filtered items,
/// group keys, ORDER BY, SKIP/LIMIT), each slot checked against the
/// scope its position reads; the `WHERE` is the one WITH-only tail
/// slot.
fn check_projection<V: Clone + PartialEq>(
    bindings: &mut IdentHashMap<SmallName, V>,
    projection: &ProjectionClause<'_>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<(), EngineError> {
    let &ProjectionClause {
        items,
        group_by,
        order_by,
        skip,
        limit,
        where_expr,
    } = projection;
    let projected = project_with(items, bindings, |item| {
        let alias = effective_name(item)?;
        let payload = visit.item_payload(&item.expr, bindings)?;
        Some((alias, payload))
    });
    walk_projection_expr_positions(items, group_by, order_by, skip, limit, &mut |expr, pos| {
        match pos {
            ClauseExprPosition::Input => visit.check_projection_item(expr, bindings),
            ClauseExprPosition::View => visit.check_expr(expr, &projected),
        }
    })?;
    if let Some(where_expr) = where_expr {
        visit.check_predicate(where_expr, &projected)?;
    }
    *bindings = projected;
    Ok(())
}

/// One non-projection clause's root expressions, each handed to the
/// visitor's check — the canonical root enumeration
/// ([`walk_clause_expr_roots`]), the same one the battery's walk rides.
fn check_roots<V: Clone + PartialEq>(
    clause: &Clause,
    bindings: &IdentHashMap<SmallName, V>,
    visit: &dyn ScopeOrderedVisit<V>,
) -> Result<(), EngineError> {
    walk_clause_expr_roots(clause, &mut |root| visit.check_expr(root, bindings))
}
