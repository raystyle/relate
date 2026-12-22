//! The function-invocation rewrite: one local function call site becomes
//! the scalar-subquery shape `head(COLLECT { … })` over the shared
//! parameter-materialization prelude and the isolating scope-clause
//! wrapper (`rewrite`'s module doc owns the shape).

use relate_core::Result;
use relate_model::Spanned;
use relate_parser::{Clause, Expr, ExprKind, LocalDefinitionBody, LocalParam, ReturnItem};

use relate_names::SmallName;

use super::Resolver;
use super::{
    bare_return, bind_params_clause, call_site_shell, map_final_return_items, shell_statement,
    var_return, FinalItemMap,
};

impl Resolver {
    /// Rewrites one local function invocation into the scalar-subquery
    /// shape. A query body returning zero rows yields `head([]) = null`
    /// (the CIP's scalar-subquery semantics); a simple body always yields
    /// exactly one row. Returned as the replacement `FunctionCallExpr`
    /// (`head(...)`).
    ///
    /// The shape (the proposal's own "argument materialization with upfront
    /// projection" sketch): the arguments are evaluated once and bound to
    /// *fresh* internal names (`WITH a1 AS _lc1, ...` -- call-by-value,
    /// and a fresh name can never collide with an outer variable, which
    /// the proposal's own same-name-parameter examples would otherwise), then
    /// the body runs behind a scope clause importing exactly those names,
    /// with the parameters rebound from them -- so the body sees its
    /// parameters and nothing else (REFERENCE-OUTER-DEFINITION-SCOPE-NO,
    /// made structural) -- and the single result column is re-exported
    /// under one more fresh name by the COLLECT's terminal RETURN.
    pub(in crate::local_callables) fn rewrite_function_invocation(
        &mut self,
        name: &SmallName,
        params: &[LocalParam],
        body: &LocalDefinitionBody,
        args: Vec<Expr>,
    ) -> Result<relate_parser::FunctionCallExpr> {
        let pairs = self.param_temp_pairs(params);
        let value = self.next_internal_name();
        let bind = bind_params_clause(name, params, args, &pairs)?;

        // Inside the isolating wrapper: the parameters rebound from the
        // temp names, then the body -- for a query body, its final RETURN
        // item is aliased to the fresh value name (the COLLECT's single
        // column must be nameable), for a UNION body on every arm.
        let mut inner = match body {
            LocalDefinitionBody::Expression(expr) => {
                shell_statement(vec![Clause::Return(Spanned::synthetic(bare_return(vec![
                    ReturnItem {
                        alias_span: Default::default(),
                        expr: expr.clone(),
                        alias: Some(value.clone()),
                        all: false,
                        source_text: None,
                    },
                ])))])
            }
            LocalDefinitionBody::Query(query) => {
                // The final RETURN item is aliased to the fresh value name
                // in the same arm that decides the kind (the rebind
                // prepends touch clause heads, this touches the final
                // RETURN items -- order-independent), not re-decided
                // after the match.
                let mut inner = query.clone();
                map_final_return_items(&mut inner, &FinalItemMap::AliasTo(value.clone()))?;
                inner
            }
        };

        // The call-site shell: the rebind placed by the body's own head
        // (isolated behind the wrapper when that head carries VALUE
        // definitions, the wrapper's `RETURN` re-exporting the value
        // column; prepended to the body otherwise), then the argument
        // prelude and the importing scope call. The COLLECT's terminal
        // RETURN re-exports the value column either way.
        let mut clauses = call_site_shell(
            bind,
            &mut inner,
            &pairs,
            Some(Clause::Return(Spanned::synthetic(var_return(
                value.clone(),
            )))),
        );
        clauses.push(Clause::Return(Spanned::synthetic(var_return(value))));
        let statement = shell_statement(clauses);
        Ok(relate_parser::FunctionCallExpr {
            name: "head".into(),
            args: vec![Expr::unspanned(ExprKind::CollectSubquery(Box::new(
                relate_parser::CollectSubqueryExpr { statement },
            )))],
            distinct: false,
        })
    }
}
