//! The CIP-231 call-site rewrites, split by path (`function` /
//! `procedure`) over the shared parameter/shell kit below — the
//! construction kit of the rewrite family. The resolver's mutable AST
//! visitor, the find side of the same family, lives in its own sibling
//! module ([`super::visit`]), so the kit (what a rewrite constructs)
//! and the visitor (what it finds) stay one concern per file.
//!
//! Local callables never reach the planner: every invocation site is
//! rewritten, before lowering, into plain pre-existing constructs (the
//! CIP's own implementation plan -- "Local Procedures are planned to be
//! implemented through a rewrite of `<named procedure call>`s to `<inline
//! procedure call>`s", and a function's body *is* the value expression
//! `head( COLLECT { <procedure specification> } )`).
//!
//! Rewrites (uniform for both kinds: bind parameters once, then run the
//! body isolated behind a scope clause so nothing but the parameters is
//! visible -- structurally enforcing the CIP's
//! REFERENCE-OUTER-DEFINITION-SCOPE-NO decision):
//!
//! ```text
//! f(a1, ..., an)                       (simple or query body F)
//!   => head( COLLECT {
//!        WITH a1 AS p1, ..., an AS pn
//!        CALL (p1, ..., pn) { <F> }
//!      } )
//!
//! CALL p(a1, ..., an) YIELD x AS y [WHERE w]
//!   => CALL (*) {
//!        WITH a1 AS p1, ..., an AS pn
//!        CALL (p1, ..., pn) { <body> }
//!        [WITH * WHERE w]               -- the YIELD's WHERE
//!        RETURN y, ...                  -- the yield mapping
//!      }
//! ```
//!
//! Call-by-value falls out of the leading `WITH`: each argument is
//! evaluated exactly once per outer row (`WITH rand() AS r` binds one
//! value; the CIP's `foo(rand()) = "… = …"` self-equality example pins
//! it). A function's query body returning zero rows yields
//! `head(<empty list>) = null`, the CIP's scalar-subquery semantics.
//!
//! `YIELD ... WHERE w` folds in as `WITH * WHERE w` after the body call:
//! the shell's scope is the outer row plus the yielded columns, so `w` sees
//! the same names the written `WHERE` could, and the final `RETURN` narrows
//! to the mapped columns.

mod function;
mod procedure;

pub(in crate::local_callables) use procedure::CallEnd;

use crate::ast::collect::union_chain;
use crate::ast::stmt_ref::StmtRef;
use crate::ident_hash::IdentHashSet;
use relate_core::{Error, Result};
use relate_model::Spanned;
use relate_parser::{
    CallScope, Clause, Expr, ExprKind, LocalDefinitionBody, LocalParam, ReturnClause, ReturnItem,
    ScopeImport, Statement, WithClause, WithOrigin,
};

use relate_names::SmallName;

use super::Resolver;

/// One call-site parameter/temp pair: the parameter's written name, the
/// fresh internal name its argument is materialized as, and the
/// parameter's declared type — minted once per call site
/// ([`Resolver::param_temp_pairs`]) so the bind prelude, the rebind
/// prelude, the wrapper's import list and the typed-import contract all
/// read the same pairing, never two index-parallel zips. Named fields,
/// so no consumer can read the pair positionally backwards.
pub(super) struct ParamTemp {
    param: SmallName,
    temp: SmallName,
    type_expr: Option<relate_parser::TypeExpr>,
}

/// The weight of a cloned local-callable body: one per visited
/// statement, clause, and expression node (the whole-tree walker in
/// [`crate::validate::tree`]; an expression body rides the expression
/// walker core). The clone cost is linear in nodes, so the security
/// budget is node-weighted -- a per-call-site count misses the
/// exponential compounding of chained definitions.
pub(super) fn body_weight(body: &LocalDefinitionBody) -> Result<u32> {
    // A `Cell`: the three visitor closures each need `weight` mutably.
    let weight = std::cell::Cell::new(0u32);
    let bump = || weight.set(weight.get() + 1);
    let mut on_stmt =
        |_: crate::ast::stmt_ref::StmtRef| -> core::result::Result<(), relate_error::EngineError> {
            bump();
            Ok(())
        };
    let mut on_clause = |_: &Clause| -> core::result::Result<(), relate_error::EngineError> {
        bump();
        Ok(())
    };
    let mut on_expr = |_: &Expr| -> core::result::Result<(), relate_error::EngineError> {
        bump();
        Ok(())
    };
    // The counting visitors never fail, so the walks cannot either.
    match body {
        LocalDefinitionBody::Query(stmt) => {
            // The walkers enforce the ADR-0257 nesting cap independently
            // of the counting visitors, so a too-deep body propagates the
            // walker's own typed depth error -- never a panic.
            crate::ast::tree::walk_statement_tree(stmt, &mut on_stmt, &mut on_clause, &mut on_expr)
                .map_err(crate::ast::tree::walker_error)?;
            Ok(weight.get())
        }
        LocalDefinitionBody::Expression(expr) => {
            crate::ast::tree::walk_expr(expr, &mut on_expr)
                .map_err(crate::ast::tree::walker_error)?;
            Ok(weight.get() + 1)
        }
    }
}

/// The per-compilation-unit cloned-node budget (security): every
/// rewritten call site adds its cloned body's node weight to the total;
/// a chained-definition bomb (each level cloning the previous level's
/// already-expanded body) hits this with a typed error instead of
/// hanging or OOM-ing the process.
pub(super) const MAX_CLONED_NODES: u32 = 100_000;

impl Resolver {
    /// The next fresh internal name of this resolve pass (`_lc1`,
    /// `_lc2`, ...): deterministic per query, and chosen so no user
    /// variable can collide without the engine's own duplicate-name
    /// validation firing loudly first.
    /// The fresh name is classified once, here at its mint (the
    /// engine-minted spelling is identifier-shape, so it rides the inline
    /// arm allocation-free).
    pub(super) fn next_internal_name(&mut self) -> SmallName {
        self.internal_counter += 1;
        SmallName::from_name(&format!("_lc{}", self.internal_counter))
    }

    /// A fresh internal name that none of `avoid` spells: for a binder
    /// inside an expression, where a same-named caller variable would be
    /// shadowed silently (a statement-level `WITH` alias meets the
    /// duplicate-name error instead).
    pub(super) fn next_internal_name_avoiding(
        &mut self,
        avoid: &IdentHashSet<SmallName>,
    ) -> SmallName {
        loop {
            let candidate = self.next_internal_name();
            if !avoid.contains(&candidate) {
                return candidate;
            }
        }
    }

    /// The parameter/temp pairing of one call site: each parameter's
    /// name with the fresh internal name its argument is bound to and
    /// the parameter's declared type, minted once so the bind prelude,
    /// the rebind prelude, the isolating wrapper's import list and the
    /// typed-import contract all read the same pairs — no site re-zips
    /// parameters against temps by index.
    pub(super) fn param_temp_pairs(&mut self, params: &[LocalParam]) -> Vec<ParamTemp> {
        params
            .iter()
            .map(|param| ParamTemp {
                param: param.name.clone(),
                temp: self.next_internal_name(),
                type_expr: param.type_expr.clone(),
            })
            .collect()
    }

    /// The security budget's charge (one policy, every clone site): a
    /// clone's node weight is added to the compilation-unit total, and an
    /// over-budget expansion raises the authored error instead of hanging
    /// or OOM-ing the process.
    pub(super) fn charge_weight(&mut self, weight: u32) -> Result<()> {
        self.expansions = self.expansions.saturating_add(weight);
        if self.expansions > MAX_CLONED_NODES {
            return Err(Error::syntax(format!(
                "InvalidSyntax: local callable expansion exceeds {MAX_CLONED_NODES} cloned nodes; \
                 chained definitions compound per call site (security budget)."
            )));
        }
        Ok(())
    }
}

/// A `Statement` shell for rewrite-built statements: no union/next chain,
/// no preamble flags, no definitions (the rewrite output is plain
/// pre-existing Cypher).
pub(super) fn shell_statement(clauses: Vec<Clause>) -> Statement {
    Statement {
        clauses,
        ..Statement::default()
    }
}

/// The isolating `CALL (…) { … }` wrapper both rewrites build: a
/// synthesized scope-clause call over `statement`, importing exactly
/// `scope` — the construction the function and procedure paths repeat
/// around the rebound body. `origin` is the typed provenance the clause
/// carries: [`CallOrigin::Synthesized`] for the plain shells, and the
/// local-callable parameter-import contract
/// ([`CallOrigin::LocalCallableImport`]) for the call that imports a
/// call site's argument temps, so the executor's import binding can
/// type-check each row's value against the declared parameter types.
pub(super) fn scoped_call(
    statement: Statement,
    scope: CallScope,
    origin: relate_parser::CallOrigin,
) -> Clause {
    Clause::CallSubquery(Spanned::synthetic(relate_parser::CallSubqueryClause {
        statement,
        scope,
        optional: false,
        in_transactions: None,
        origin,
    }))
}

/// `WITH <items>` with no modifiers (and optionally its `WHERE`): the
/// plain prelude scaffold every rewrite-built `WITH` is — the bind
/// prelude, the rebind prelude, the `WITH * WHERE` filter — so the
/// eight-field literal is spelled once.
pub(super) fn bare_with(items: Vec<ReturnItem>, where_expr: Option<Expr>) -> WithClause {
    WithClause {
        group_by: None,
        distinct: false,
        items,
        order_by: Vec::new(),
        skip: None,
        limit: None,
        where_expr,
        origin: WithOrigin::Explicit,
    }
}

/// `RETURN <items>` with no modifiers: the plain projection the rewrite
/// appends (the shell's re-exporting `RETURN`, a standalone call's result).
pub(super) fn bare_return(items: Vec<ReturnItem>) -> ReturnClause {
    ReturnClause {
        group_by: None,
        distinct: false,
        items,
        order_by: Vec::new(),
        skip: None,
        limit: None,
    }
}

/// The one bare no-alias variable item (`RETURN <name>`'s): the item both
/// rewrites' re-exporting projections are built from.
pub(super) fn bare_var_item(name: &SmallName) -> ReturnItem {
    ReturnItem {
        alias_span: Default::default(),
        expr: Expr::unspanned(ExprKind::Variable(name.clone())),
        alias: None,
        all: false,
        source_text: None,
    }
}

/// `RETURN <name>`: the one fresh-variable projection both rewrites'
/// wrappers re-export their single result column through.
pub(super) fn var_return(name: SmallName) -> ReturnClause {
    bare_return(vec![bare_var_item(&name)])
}

/// Fills omitted optional arguments with their defaults and checks the
/// call's shape: arity mismatches and an argument whose statically-known
/// kind contradicts the written parameter type are authored errors. The
/// one argument-completion policy for every function rewrite (the
/// subquery shape and the inline shape of [`super::inline`]).
pub(super) fn complete_args(
    callable_name: &SmallName,
    params: &[LocalParam],
    mut args: Vec<Expr>,
) -> Result<Vec<Expr>> {
    let mandatory = params.iter().filter(|p| p.default.is_none()).count();
    if args.len() < mandatory {
        return Err(Error::syntax(format!(
            "Local callable {callable_name}() expects at least {mandatory} argument(s), got {}",
            args.len()
        )));
    }
    if args.len() > params.len() {
        return Err(Error::syntax(format!(
            "Local callable {callable_name}() expects at most {} argument(s), got {}",
            params.len(),
            args.len()
        )));
    }
    while args.len() < params.len() {
        // The fill-in default: evaluated once per invocation, per the CIP
        // ("default arguments are evaluated once per argument and
        // definition"); the `WITH` item binds exactly that per outer row.
        let param = &params[args.len()];
        args.push(
            param
                .default
                .clone()
                .expect("the arity check leaves only optional parameters"),
        );
    }
    check_argument_types(params, &args)?;
    Ok(args)
}

/// The declared-type check over one call site's completed arguments
/// (given and defaulted): an argument whose statically-known kind
/// ([`crate::validate::envless_static_kind`] — what the argument's own
/// text decides, no bindings, no parameter values) contradicts the
/// written parameter type is the compile-time error the contradicting
/// literal has always raised, the same 22NB1 sentence family; an
/// undecided argument (a variable, a parameter, a runtime-typed
/// expression) stays the runtime check's — the typed scope import the
/// rewrite carries beside this one. The written type lowers once and
/// both the admission check and the rejection's rendering read that one
/// form — the same renderer the runtime half's rejection reads
/// ([`relate_ir::render_type_expr`]), so the two halves' sentences
/// cannot drift.
fn check_argument_types(params: &[LocalParam], args: &[Expr]) -> Result<()> {
    for (param, arg) in params.iter().zip(args) {
        let Some(written) = &param.type_expr else {
            continue;
        };
        let Some(kind) = crate::validate::envless_static_kind(arg) else {
            continue;
        };
        let ty = crate::lower::lower_type_expr(written);
        if !relate_ir::type_admits_kind(&ty, &kind) {
            return Err(Error::syntax(format!(
                "Type mismatch: expected to be {} but was {}",
                relate_ir::render_type_expr(&ty),
                kind.wire_name()
            )));
        }
    }
    Ok(())
}

/// Builds the argument-materialization prelude: `WITH a1 AS _t1, …, an AS
/// _tn`, one fresh internal name per parameter. Call-by-value: every
/// argument (given or defaulted, [`complete_args`]) is evaluated exactly
/// once per outer row, before the body runs. Arity mismatches are authored
/// errors. The temp names come from the call site's one pairing
/// ([`Resolver::param_temp_pairs`]), so the prelude and the rebind read
/// the same parameter/temp pairs — never two index-parallel zips.
pub(super) fn bind_params_clause(
    callable_name: &SmallName,
    params: &[LocalParam],
    args: Vec<Expr>,
    pairs: &[ParamTemp],
) -> Result<WithClause> {
    let args = complete_args(callable_name, params, args)?;
    let items = args
        .into_iter()
        .zip(pairs)
        .map(|(arg, pair)| ReturnItem {
            alias_span: Default::default(),
            expr: arg,
            alias: Some(pair.temp.clone()),
            all: false,
            source_text: None,
        })
        .collect();
    Ok(bare_with(items, None))
}

/// The parameter-rebind prelude inside the isolating wrapper:
/// `WITH _t1 AS p1, …, _tn AS pn` -- the body's own parameter names,
/// rebound from the fresh argument-materialization names, so the body's
/// text is used verbatim and sees nothing but its parameters. `None`
/// for a zero-parameter call (nothing to rebind, no empty prelude to
/// place) -- the one derivation both rewrites place through
/// [`place_body_rebind`]'s single placement decision.
pub(super) fn rebind_params_clause(pairs: &[ParamTemp]) -> Option<WithClause> {
    if pairs.is_empty() {
        return None;
    }
    let items = pairs
        .iter()
        .map(|pair| ReturnItem {
            alias_span: Default::default(),
            expr: Expr::unspanned(ExprKind::Variable(pair.temp.clone())),
            alias: Some(pair.param.clone()),
            all: false,
            source_text: None,
        })
        .collect();
    Some(bare_with(items, None))
}

/// The typed-import list of a call site's parameter-importing scope
/// call: one import per parameter that declares a type — the fresh temp
/// it materializes the argument as, the parameter's written name, and
/// the declared type — derived from the call site's one pairing
/// ([`ParamTemp`]), so no consumer re-zips parameters against temps. An
/// untyped parameter rides no import (nothing to check), so an empty
/// list is exactly the all-untyped call site and the executor's import
/// binding checks every entry it carries.
fn typed_imports(pairs: &[ParamTemp]) -> Vec<ScopeImport> {
    pairs
        .iter()
        .filter_map(|pair| {
            let type_expr = pair.type_expr.clone()?;
            Some(ScopeImport {
                name: pair.temp.clone(),
                param: pair.param.clone(),
                type_expr,
            })
        })
        .collect()
}

/// The head-placement fact the rebind placement reads: whether a rebind
/// prelude prepended to `body`'s head (and every UNION arm's) would land
/// behind VALUE definitions -- the definitions evaluate at statement
/// entry, before every clause, so a rebind after them cannot bind the
/// names they read, and the body takes the isolating wrapper instead.
/// VALUE definitions nested deeper (inside the body's own nested calls)
/// are the nested statement's own head question, not this one. The
/// canonical chain cursor over the canonical per-node presence fact --
/// the same list every VALUE pass walks, so this gate cannot drift from
/// the lists the passes themselves read.
pub(super) fn head_carries_value_defs(body: &Statement) -> bool {
    union_chain(body).any(|stage| StmtRef::Real(stage).has_value_defs())
}

/// The rebind-every-arm placement when the body head carries no VALUE
/// definitions: the head statement's clause list and every UNION arm's
/// (an arm without the rebind could not see the parameters; the head
/// statement's own prefix is this insert, the arms' the shared
/// [`prepend_clause_to_every_arm`]). A `None` prelude (the
/// zero-parameter call) places nothing.
fn place_rebind(body: &mut Statement, rebind: Option<WithClause>) {
    if let Some(rebind) = rebind {
        body.clauses
            .insert(0, Clause::With(Spanned::synthetic(rebind.clone())));
        prepend_clause_to_every_arm(body, Clause::With(Spanned::synthetic(rebind)));
    }
}

/// The rebind prelude's one placement, decided by the body it lands on:
/// a body whose head carries no VALUE definitions takes the prelude
/// prepended to its own head and every UNION arm's ([`place_rebind`]);
/// one whose head does carries them takes the isolating wrapper instead
/// ([`isolate_value_body`] -- the definitions evaluate at statement
/// entry, before every clause, so a rebind prepended to the body itself
/// would land behind them and bind nothing they read), with
/// `isolate_tail` re-exporting the wrapper's columns. The mode is the
/// body's own fact: no caller spells it as an if/else over two helpers.
pub(super) fn place_body_rebind(
    body: &mut Statement,
    pairs: &[ParamTemp],
    isolate_tail: Option<Clause>,
) {
    let rebind = rebind_params_clause(pairs);
    if head_carries_value_defs(body) {
        isolate_value_body(body, rebind, pairs, isolate_tail);
    } else {
        place_rebind(body, rebind);
    }
}

/// The VALUE-isolating wrapper both rewrites build around a body whose
/// own head carries VALUE definitions ([`head_carries_value_defs`]): the
/// rebind prelude heads a wrapper statement, the body runs behind a
/// scope clause importing exactly the parameter names (so the
/// definitions evaluate with their parameters visible -- a rebind
/// prepended to the body itself would land behind them and bind nothing
/// they read), and `tail` re-exports the wrapper's columns -- the
/// function rewrite's fixed single-column `RETURN`, the procedure
/// rewrite's fresh-name-hop re-export. The import set is derived from
/// the same parameter/temp pairs the rebind was built from (each pair's
/// `param` field names exactly the parameter the rebind binds), never
/// from a second parameter list threaded alongside them.
pub(super) fn isolate_value_body(
    body: &mut Statement,
    rebind: Option<WithClause>,
    pairs: &[ParamTemp],
    tail: Option<Clause>,
) {
    let mut wrapped = Vec::with_capacity(3);
    wrapped.extend(rebind.map(|with| Clause::With(Spanned::synthetic(with))));
    let param_names = pairs.iter().map(|pair| pair.param.clone()).collect();
    wrapped.push(scoped_call(
        std::mem::take(body),
        CallScope::Vars(param_names),
        relate_parser::CallOrigin::Synthesized,
    ));
    wrapped.extend(tail);
    *body = shell_statement(wrapped);
}

/// The call-site shell both rewrites build: the rebind placed by the
/// body's own head ([`place_body_rebind`]), then the
/// argument-materialization prelude and the scope-clause call importing
/// exactly the fresh temp names -- the assembly every invocation site
/// repeats, spelled once. The importing scope call carries the site's
/// typed parameter contract ([`typed_imports`], derived from the same
/// pairs) when any parameter declares a type; the all-untyped site --
/// the common case -- keeps the plain [`CallOrigin::Synthesized`]
/// provenance, its empty-import fact expressed by the origin it already
/// had. `isolate_tail` rides the placement decision (consumed only when
/// the body isolates); the caller appends its own tail clauses (the
/// function's final re-export, the procedure's `WITH * WHERE` filter
/// and re-exporting `RETURN`).
pub(super) fn call_site_shell(
    bind: WithClause,
    body: &mut Statement,
    pairs: &[ParamTemp],
    isolate_tail: Option<Clause>,
) -> Vec<Clause> {
    place_body_rebind(body, pairs, isolate_tail);
    let temps = pairs.iter().map(|pair| pair.temp.clone()).collect();
    let imports = typed_imports(pairs);
    let origin = if imports.is_empty() {
        relate_parser::CallOrigin::Synthesized
    } else {
        relate_parser::CallOrigin::LocalCallableImport { imports }
    };
    vec![
        Clause::With(Spanned::synthetic(bind)),
        scoped_call(std::mem::take(body), CallScope::Vars(temps), origin),
    ]
}

/// Prepends `clause` to every UNION arm of `statement` (a rebind WITH for
/// a UNION-shaped callable body: each arm needs the parameters bound, and
/// a WITH heading only the first arm would leave the others blind). The
/// head statement's own clause list is NOT touched -- the caller builds
/// the head's prefix itself.
pub(super) fn prepend_clause_to_every_arm(statement: &mut Statement, clause: Clause) {
    if let Some(union) = &mut statement.union {
        union.statement.clauses.insert(0, clause.clone());
        prepend_clause_to_every_arm(&mut union.statement, clause);
    }
}

/// The final-RETURN item mapping of a callable body's UNION arms: alias
/// each arm's single item to the function rewrite's fresh value name, or
/// replace each arm's items with the yield-mapped ones. Expressions,
/// ORDER BY, SKIP, LIMIT and DISTINCT carry over verbatim either way.
pub(super) enum FinalItemMap<'a> {
    /// The function rewrite: the arm's single item, aliased to the fresh
    /// value name.
    AliasTo(SmallName),
    /// The procedure rewrite: the yield selection, as (export name,
    /// applied alias) pairs -- each arm matches its own items by export
    /// name, so per-arm expressions survive the mapping.
    ReplaceWith(&'a [(SmallName, Option<SmallName>)]),
}

/// Applies `map` to the final RETURN items of every UNION arm of `body`,
/// in place.
pub(super) fn map_final_return_items(body: &mut Statement, map: &FinalItemMap<'_>) -> Result<()> {
    if let Some(ret) = super::validate::terminal_return_mut(body) {
        ret.items = match map {
            FinalItemMap::AliasTo(value) => {
                // The define-time scalar-shape check pinned exactly one
                // return item per arm; the fallible find is the boundary
                // backstop, the same shape the yield-mapping arm keeps --
                // no residual panic in this mechanism.
                let item = ret.items.first().ok_or_else(|| {
                    Error::internal(
                        "the define-time scalar shape check pinned exactly one return item",
                    )
                })?;
                vec![ReturnItem {
                    alias_span: Default::default(),
                    expr: item.expr.clone(),
                    alias: Some(value.clone()),
                    all: false,
                    source_text: None,
                }]
            }
            FinalItemMap::ReplaceWith(pairs) => {
                // Each arm's OWN item (matched by export name), its
                // expression kept, the yield alias applied in place;
                // without an alias the item keeps its own naming. The
                // define-time UNION column check guarantees the find;
                // the fallible form is the boundary backstop -- no
                // residual panic in this mechanism.
                let mut mapped = Vec::with_capacity(pairs.len());
                for (name, alias) in pairs.iter() {
                    let item = ret
                        .items
                        .iter()
                        .find(|item| {
                            crate::ast::naming::effective_name(item)
                                .is_some_and(|export| *name == export)
                        })
                        .ok_or_else(|| {
                            Error::syntax(
                                "All sub queries in a UNION must have the same return column names",
                            )
                        })?;
                    mapped.push(ReturnItem {
                        alias: alias.clone().or_else(|| item.alias.clone()),
                        ..item.clone()
                    });
                }
                mapped
            }
        };
    }
    if let Some(union) = &mut body.union {
        map_final_return_items(&mut union.statement, map)?;
    }
    Ok(())
}

/// The named-yield path's final-RETURN presence gate: the shared
/// terminal-RETURN probe (`super::validate::terminal_return`), borrowed
/// and discarded -- never a clone -- with the authored error for a body
/// that does not end in one.
pub(super) fn require_terminal_return(body: &Statement) -> Result<()> {
    if super::validate::terminal_return(body).is_none() {
        return Err(Error::syntax(
            "YIELD requires the local callable body to end in a RETURN clause",
        ));
    }
    Ok(())
}
