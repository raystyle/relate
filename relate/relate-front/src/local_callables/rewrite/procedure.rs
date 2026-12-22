//! The procedure-call rewrite: one local `CALL p(…) [YIELD …]` site
//! becomes the inline-subquery shape over the shared
//! parameter-materialization prelude and the isolating scope-clause
//! wrapper (`rewrite`'s module doc owns the shape).

use relate_core::{Error, Result};
use relate_model::Spanned;
use relate_parser::{
    CallProcedureClause, CallScope, CallSubqueryClause, Clause, Expr, ExprKind,
    LocalDefinitionBody, LocalParam, ReturnItem, Statement, YieldMode,
};

use relate_names::SmallName;

use super::super::validate::{chain_export_names, conditional_arms_return};
use super::Resolver;
use super::{
    bare_return, bare_var_item, bind_params_clause, call_site_shell, head_carries_value_defs,
    map_final_return_items, require_terminal_return, shell_statement, FinalItemMap,
};
use crate::validate::CallSite;

/// One yield column of a local procedure call, the three facts of a
/// column in one row: the body export name to select, the applied yield
/// alias, and the final (post-alias) name the terminal re-exporting
/// RETURN references -- never index-parallel vectors a consumer zips.
struct YieldColumn {
    export: SmallName,
    alias: Option<SmallName>,
    final_name: SmallName,
}

/// The yield mapping of a local procedure call: `YIELD *` keeps the
/// body's emitting RETURN as written; an explicit list renames the
/// RETURN's items in place (each yielded export name -> its yield
/// alias, in list order, dropping unyielded items); no YIELD at all
/// requires the empty result type (a FINISH-ending body) and carries
/// the empty mapping. One [`YieldColumn`] per mapped column — the
/// mapping's emptiness IS the no-yield fact, never an `Option` beside
/// the list.
type YieldMapping = Vec<YieldColumn>;

impl Resolver {
    /// Rewrites one local procedure call clause into the inline-subquery
    /// shape. `Ok(None)` when the call site should fall through to the
    /// engine's own named-procedure handling.
    ///
    /// Same argument-materialization shape as the function rewrite: the
    /// arguments evaluated once and bound to fresh internal names, the
    /// body running behind a scope clause that imports exactly them (the
    /// parameters rebound from them inside), the yield mapping applied to
    /// the body's own emitting RETURN (renaming its items in place, so the
    /// mapped items keep referencing the body's own variables), and the
    /// mapped columns re-exported by a terminal RETURN (a nested terminal
    /// CALL clause does not export inside a subquery). Returns the clauses
    /// that replace the call: the subquery, and -- for the standalone call,
    /// which has no `RETURN` of its own -- a `RETURN` surfacing its columns.
    pub(in crate::local_callables) fn rewrite_procedure_call(
        &mut self,
        name: &SmallName,
        params: &[LocalParam],
        body: &LocalDefinitionBody,
        call: &mut CallProcedureClause,
        site: CallSite,
        end: CallEnd,
    ) -> Result<Vec<Clause>> {
        let args = call_arguments(name, params, call)?;
        let pairs = self.param_temp_pairs(params);
        let bind = bind_params_clause(name, params, args, &pairs)?;
        // The parser guarantees a procedure definition has a braced query
        // body (an `= <expr>` procedure body is a parse-time error); the
        // typed error keeps that invariant a query error the caller can
        // act on, never a panic, if it ever breaks.
        let LocalDefinitionBody::Query(query) = body else {
            return Err(Error::internal(
                "the parser guarantees a procedure body is a query body",
            ));
        };
        // A conditional body whose arms return columns has one export set per arm; per-arm export
        // semantics are undecided, so the call fails closed rather than
        // dropping arm rows (bare call) or misreporting the shape (YIELD).
        if conditional_arms_return(query) {
            return Err(Error::syntax(format!(
                "Local procedure {name} has a conditional (WHEN/ELSE) body, which cannot be \
                 called yet: its per-arm result columns are not supported."
            )));
        }
        let body_stmt = query.clone();
        // The body's export columns through the one chain-aware
        // derivation (the two facts: no link exports, or the set), held
        // once for the output classification and the yield mapping
        // below — never derived a second time inside the mapping.
        let exports = chain_export_names(&body_stmt)?;
        let output = if exports.is_none() {
            relate_parser::ProcedureOutput::Void
        } else {
            relate_parser::ProcedureOutput::Yields
        };

        let mut mapping = yield_mapping(call, &body_stmt, exports.as_deref(), site)?;
        // A call ending its body never returns its yielded columns, so they
        // take fresh internal names: the written names cannot then collide
        // with an outer variable the shell imports.
        if end == CallEnd::EndsBody {
            self.rename_to_fresh_names(&mut mapping);
        }

        // The body's yield mapping, then the call-site shell around the
        // mapped body: the shell's re-export items and the isolating
        // wrapper's re-export tail are the mapping phase's two outputs.
        let mut inner = body_stmt;
        let (shell_items, isolate_tail) = self.map_yield_columns(&mut inner, &mapping)?;
        let mut clauses = call_site_shell(bind, &mut inner, &pairs, isolate_tail);
        // A standalone call has no `RETURN` of its own to surface the
        // columns, so its replacement carries one after the subquery.
        let mut surfacing_return = None;
        if !shell_items.is_empty() {
            if site.is_standalone() {
                surfacing_return = Some(Clause::Return(Spanned::synthetic(bare_return(
                    shell_items.clone(),
                ))));
            }
            clauses.extend(shell_tail(call.where_expr.take(), shell_items, end));
        }

        let subquery = CallSubqueryClause {
            statement: shell_statement(clauses),
            // `CALL (*)` imports every outer variable the arguments
            // reference, so call-by-value needs no static free-variable
            // analysis at the rewrite.
            scope: CallScope::Wildcard,
            optional: call.optional,
            // IN TRANSACTIONS is not a local-callable surface (CIP-231
            // IN-TRANSACTION-NO); the combination is rejected on the
            // whole compilation unit before any rewrite runs.
            in_transactions: None,
            // The typed origin the redundant-`OPTIONAL` notification
            // reads: the call is a local procedure, void or not.
            origin: relate_parser::CallOrigin::LocalProcedure {
                name: name.clone(),
                output,
            },
        };
        Ok(
            std::iter::once(Clause::CallSubquery(Spanned::synthetic(subquery)))
                .chain(surfacing_return)
                .collect(),
        )
    }

    /// The body's yield mapping, one phase: the mapped columns' final
    /// RETURN rewrite, through the fresh-name hop when the body's head
    /// carries VALUE definitions ([`head_carries_value_defs`]: the body
    /// exports fresh temps, the wrapper re-exports them under the final
    /// names, so a body export can never collide with an imported
    /// parameter name), the final names in place otherwise. Returns the
    /// shell's re-export items over the columns' final names (empty when
    /// the call yields no columns) and the isolating wrapper's re-export
    /// tail, `Some` only in the fresh-name-hop arm.
    fn map_yield_columns(
        &mut self,
        body: &mut Statement,
        columns: &[YieldColumn],
    ) -> Result<(Vec<ReturnItem>, Option<Clause>)> {
        if columns.is_empty() {
            return Ok((Vec::new(), None));
        }
        let shell_items: Vec<ReturnItem> = columns
            .iter()
            .map(|column| bare_var_item(&column.final_name))
            .collect();
        // The mapping mode, classified once: `Some` holds the fresh
        // internal names of the hop, `None` keeps the final names in
        // place — the mode every per-column choice below reads.
        let fresh: Option<Vec<SmallName>> = head_carries_value_defs(body)
            .then(|| columns.iter().map(|_| self.next_internal_name()).collect());
        // Each arm's own item (matched by export name, its expression
        // kept) is re-aliased in place: to the fresh temp in the hop
        // arm, to the yield alias (or its own naming, unaliased)
        // otherwise — the one per-column alias choice, one mapping call.
        let body_pairs: Vec<(SmallName, Option<SmallName>)> = match &fresh {
            Some(fresh) => columns
                .iter()
                .zip(fresh)
                .map(|(column, temp)| (column.export.clone(), Some(temp.clone())))
                .collect(),
            None => columns
                .iter()
                .map(|column| (column.export.clone(), column.alias.clone()))
                .collect(),
        };
        map_final_return_items(body, &FinalItemMap::ReplaceWith(&body_pairs))?;
        // The wrapper's re-export, riding the same classified mode: the
        // fresh names under the final ones, nothing in place.
        let isolate_tail = fresh.map(|fresh| {
            let wrapper_items: Vec<ReturnItem> = fresh
                .into_iter()
                .zip(columns)
                .map(|(temp, column)| ReturnItem {
                    alias_span: Default::default(),
                    expr: Expr::unspanned(ExprKind::Variable(temp)),
                    alias: Some(column.final_name.clone()),
                    all: false,
                    source_text: None,
                })
                .collect();
            Clause::Return(Spanned::synthetic(bare_return(wrapper_items)))
        });
        Ok((shell_items, isolate_tail))
    }

    /// Re-aliases every mapped column to a fresh internal name.
    fn rename_to_fresh_names(&mut self, columns: &mut [YieldColumn]) {
        for column in columns {
            column.final_name = self.next_internal_name();
            column.alias = Some(column.final_name.clone());
        }
    }
}

/// The argument list of a local procedure call, by call form: the written
/// list when the call has parentheses; otherwise a procedure with
/// parameters must be the standalone form (the parentheses are mandatory
/// in a query, CIP-231 call-site grammar), and it takes each argument from the query parameter
/// of the same name (the named-procedure implicit-argument rule). A
/// defaulted parameter would need parameter-else-default, which the bind
/// prelude cannot express (an absent `$name` is a missing-parameter error,
/// not the default): the implicit form fails closed for it.
fn call_arguments(
    name: &SmallName,
    params: &[LocalParam],
    call: &mut CallProcedureClause,
) -> Result<Vec<Expr>> {
    if call.explicit_args {
        return Ok(std::mem::take(&mut call.args));
    }
    // A bare call reaches the rewrite only as the standalone form: the
    // call-site rules (`validate_call_sites`) reject it anywhere else.
    if params.iter().any(|param| param.default.is_some()) {
        return Err(Error::syntax(format!(
            "Local procedure {name} has default parameters and cannot be called with \
             implicit arguments: pass them in parentheses."
        )));
    }
    Ok(params
        .iter()
        .map(|param| Expr::unspanned(ExprKind::Parameter(param.name.to_string())))
        .collect())
}

/// The shell's trailing clauses after the body call: the `YIELD ... WHERE`
/// filter (`WITH * WHERE w` over the outer row plus the yielded columns, so
/// it sees the names the written `WHERE` could) and then the re-exporting
/// `RETURN` of the mapped columns -- or `FINISH` for a call ending its
/// enclosing body, a unit subquery that returns nothing. The parser attaches
/// a `WHERE` only to a written `YIELD`, so a call with no mapping has none.
fn shell_tail(where_expr: Option<Expr>, items: Vec<ReturnItem>, end: CallEnd) -> Vec<Clause> {
    let mut tail = Vec::with_capacity(2);
    if let Some(where_expr) = where_expr {
        tail.push(with_star_where(where_expr));
    }
    tail.push(match end {
        CallEnd::EndsBody => Clause::Finish(Spanned::synthetic(())),
        CallEnd::Continues => Clause::Return(Spanned::synthetic(bare_return(items))),
    });
    tail
}

/// Whether a local procedure call is the final clause of a body (a `CALL { }`
/// body or a `WHEN`/`ELSE` arm's last stage): such a call is a unit
/// subquery, not a row source.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::local_callables) enum CallEnd {
    Continues,
    EndsBody,
}

/// `WITH * WHERE <where_expr>`: the filter of a `YIELD ... WHERE`, applied
/// to the shell's scope (the outer row plus the yielded columns).
fn with_star_where(where_expr: Expr) -> Clause {
    Clause::With(Spanned::synthetic(super::bare_with(
        vec![ReturnItem {
            alias_span: Default::default(),
            expr: Expr::unspanned(ExprKind::Star),
            alias: None,
            all: true,
            source_text: None,
        }],
        Some(where_expr),
    )))
}

/// The 42N25-shaped authored error: a non-empty result type consumed
/// without YIELD.
fn yield_required_error() -> Error {
    Error::syntax(
        "Procedure call inside a query does not support naming results implicitly. \
         Use YIELD instead.",
    )
}

/// The yield mapping of a local procedure call, one column per mapped
/// name: `YIELD *` selects every body export in projection order,
/// unrenamed; an explicit list selects the written exports, each under
/// its yield alias, dropping unyielded items; no YIELD at all requires
/// the empty result type (a FINISH-ending body) and maps nothing (the
/// empty mapping). Neither yielding arm can produce an empty mapping —
/// `YIELD *` errors on a body with no exports, a named list pushes one
/// column per yield item — so the empty mapping is exactly the
/// no-YIELD/void case, never re-encoded as an `Option` beside it.
fn yield_mapping(
    call: &CallProcedureClause,
    body_stmt: &Statement,
    exports: Option<&[SmallName]>,
    site: CallSite,
) -> Result<YieldMapping> {
    // A standalone call without YIELD returns every column of the
    // procedure, exactly as `YIELD *` does; in a query the columns must be
    // named.
    let mode = match call.yields.mode() {
        YieldMode::Default if site.is_standalone() && exports.is_some() => YieldMode::Star,
        mode => mode,
    };
    match (mode, exports) {
        // YIELD *: every body export, in projection order, unrenamed —
        // selected from the same chain-aware derivation the caller
        // holds, never a second terminal-RETURN walk; a body with no
        // exports is its own missing-projection rejection, never one
        // message for both facts.
        (YieldMode::Star, Some(exports)) => Ok(exports
            .iter()
            .map(|name| YieldColumn {
                export: name.clone(),
                alias: None,
                final_name: name.clone(),
            })
            .collect()),
        (YieldMode::Star, None) => Err(Error::syntax(
            "a procedure body with no terminal RETURN cannot be yielded with `*`".to_string(),
        )),
        (YieldMode::Named, Some(exports)) => {
            // The final-RETURN validation gates the named path the same way
            // (its error path); the items come from each arm at the mapping
            // site, not from this head RETURN.
            require_terminal_return(body_stmt)?;
            let mut columns = Vec::with_capacity(call.yields.items().len());
            for (yield_name, alias, final_name) in call.yields.pairs() {
                if !exports.contains(yield_name) {
                    return Err(Error::syntax(format!(
                        "The procedure return column {yield_name} is not defined for this \
                         procedure. Verify that the spelling is correct."
                    )));
                }
                // The selection column, not a head-stamped item: every UNION
                // arm matches its OWN item by export name (a stamped item
                // would stamp the head arm's expressions onto the other
                // arms -- rust round 7: `RETURN 1 AS a UNION RETURN 2 AS a`
                // yielded `1, 1`); the alias and the final (post-alias) name
                // both come from the one YieldList model.
                columns.push(YieldColumn {
                    export: yield_name.clone(),
                    alias: alias.cloned(),
                    final_name,
                });
            }
            Ok(columns)
        }
        (YieldMode::Named, None) => Err(yield_required_error()),
        (YieldMode::Default, Some(_)) => Err(yield_required_error()),
        (YieldMode::Default, None) => Ok(YieldMapping::new()),
    }
}
