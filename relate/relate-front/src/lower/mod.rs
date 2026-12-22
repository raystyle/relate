//! Lower Relate `Statement` into the planner-IR `Query` (TCK subset + CIP waves).

use std::collections::BTreeMap;

use relate_core::{Error, Result, Value};
use relate_ir as mdb;
use relate_parser as cl;

use crate::ast::tree::{unparen, var_property};
use crate::validate::StatementPolicy;

/// Lower a statement with the default policy (no safe mode, the default
/// traversal-depth admission limit [`relate_core::MAX_TRAVERSAL_DEPTH`]).
pub fn lower_statement(stmt: &cl::Statement) -> Result<mdb::Query> {
    lower_statement_with_options_and_policy(
        stmt,
        crate::validate::ValidateOptions::default(),
        StatementPolicy::default(),
        &BTreeMap::new(),
    )
}

/// [`lower_statement`] with the store's resolved traversal-depth admission
/// limit (LABS-610): an explicit hop bound above `max_traversal_depth` is a
/// typed `TraversalDepthExceeded` syntax error before anything lowers.
pub fn lower_statement_with_limits(
    stmt: &cl::Statement,
    max_traversal_depth: u32,
) -> Result<mdb::Query> {
    lower_statement_with_options_and_policy(
        stmt,
        crate::validate::ValidateOptions::default(),
        StatementPolicy::unsafened(max_traversal_depth),
        &BTreeMap::new(),
    )
}

/// The one implementation behind the entry points: the ADR-0371 validation
/// gates, the LABS-610 traversal-depth admission limit, the LABS-680
/// safe-mode shape rules, and the parameter-aware dynamic-operand rule all
/// ride the same validation battery. `params` are the statement's bound
/// parameter values: Neo4j treats them as compile-time constants, so a
/// parameter-typed dynamic operand of the wrong type fails here even when
/// the driving `MATCH` matches no rows.
pub(crate) fn lower_statement_with_options_and_policy(
    stmt: &cl::Statement,
    options: crate::validate::ValidateOptions,
    policy: StatementPolicy,
    params: &BTreeMap<String, Value>,
) -> Result<mdb::Query> {
    validate_statement(stmt, options, policy, params)?;
    // The CIP-240 static-predicate (inner-WHERE) filter shape check lives
    // in exactly one place: `search_filter`, the lowering boundary's own
    // grammar walk over the inner `WHERE` of every index specification of
    // every (possibly nested, CIP-278) source tree (the CIP-224 SEARCH
    // rules themselves run in the battery above, via
    // `validate_search_clauses`).
    let mut query = lower_statement_impl(stmt)?;
    // The boundary records the alias rewrites the lowering just performed
    // on the authored spellings: each alias call's name inside `query` is
    // now the display spelling, and the statement's query notifications
    // read the authored text from this list instead.
    query.authored_alias_calls = crate::agg::collect_authored_alias_calls(stmt);
    Ok(query)
}

/// One front-validation rejection as the engine's typed [`Error`]: two
/// kinds keep their own [`ErrorKind`](relate_error::ErrorKind) class — the
/// concatenation operand mismatch (a `TypeError`, matching its runtime
/// twin) and a safe-mode refusal (a `Semantic` error: a policy the store
/// was opened under, not a grammar failure); every other kind, a
/// statically-known type mismatch included, keeps the historical `Syntax`
/// rendering.
fn front_validation_error(error: relate_error::EngineError) -> Error {
    let text = error.to_string();
    let typed = match error.kind() {
        // CIP-144 expects `TypeError` for the concatenation operand
        // mismatch.
        relate_error::ErrorKind::InvalidConcatenationOperand => Error::ty(text),
        relate_error::ErrorKind::SafeModeViolation => Error::semantic(text),
        _ => Error::syntax(text),
    };
    // The check's source span rides the error as data (ADR-0800); the text
    // above is unchanged.
    typed.at_option(error.span())
}

/// The validation sequence the boundary runs before lowering.
fn validate_statement(
    stmt: &cl::Statement,
    options: crate::validate::ValidateOptions,
    policy: StatementPolicy,
    params: &BTreeMap<String, Value>,
) -> Result<()> {
    // Validation runs once, up front, as a single walk over the whole
    // statement tree (LABS-70/LABS-81):
    //
    // 1. `validate_statement_tree_with_policy` heads its
    //    per-statement battery with the ADR-0257 nesting-depth guard
    //    (statement/structural nesting is capped at the lowering boundary;
    //    the parser caps expression nesting), so an over-nested query is a
    //    typed error here, never a stack-overflow abort, and applies every
    //    scope-free validator to the top-level statement *and* every nested
    //    body (UNION arms, NEXT stages, `CALL { }` / `WHEN` / `ELSE` bodies,
    //    FOREACH bodies, and `EXISTS`/`COUNT`/`COLLECT` subquery bodies), so
    //    a rule violation cannot hide inside nesting. The traversal-depth
    //    admission limit (LABS-610) and the safe-mode shape rules (LABS-680)
    //    ride the same battery.
    let features = crate::validate::validate_statement_tree_with_policy(stmt, policy, options)
        .map_err(front_validation_error)?;
    // 2. The scope-sensitive validators -- they track bindings across the
    //    clauses of one linear statement body, which a nested body cannot do
    //    soundly without its enclosing (correlated) scope -- and the
    //    self-recursing CIP-150 dialect gate and ADR-0497 function-name
    //    admission gate run on the top-level statement; each covers nested
    //    bodies in its own way (FOREACH bodies share the enclosing scope and
    //    are reached by `validate_variable_types`'s own recursion).
    if features.has_show {
        crate::validate::validate_show_column_names(stmt).map_err(front_validation_error)?;
    }
    crate::call_scope::validate_call_scope_clauses(stmt).map_err(front_validation_error)?;
    if features.has_show {
        crate::validate::validate_show_composability(stmt).map_err(front_validation_error)?;
        crate::validate::validate_show_system_graph_reads(stmt).map_err(front_validation_error)?;
        crate::validate::validate_show_requires_yield_before_return(stmt)
            .map_err(front_validation_error)?;
    }
    crate::validate::validate_variable_types(stmt).map_err(front_validation_error)?;
    crate::validate::validate_aggregation_semantics(stmt).map_err(front_validation_error)?;
    crate::validate::validate_expression_constraints(stmt).map_err(front_validation_error)?;
    // ADR-0497 §4: the function-name admission gate — deliberately
    // after `validate_aggregation_semantics`, whose nesting rule reads
    // gated aggregate aliases as aggregates (the planner's registry
    // pin), and after the battery, whose boolean-position policy
    // defers gated names to this gate (ADR-0715).
    crate::validate::validate_function_admission(stmt, options.preview)
        .map_err(front_validation_error)?;
    // LABS-709: dynamic key/label operands whose value is statically
    // known from a binding (a `WITH`-projected variable) or from a bound
    // parameter. Neo4j folds both before execution, so a bad one fails
    // on a zero-row `MATCH` too. Runs last, after the historical
    // statement battery, so first-error precedence is unchanged.
    if features.has_dynamic_operand {
        crate::validate::validate_scoped_dynamic_operands(stmt, params)
            .map_err(front_validation_error)?;
    }
    // The statically-typed builtin arguments over the same
    // admission-time constants: a pattern-bound entity, a variable
    // projected from a statically-known expression, a call's declared
    // return, a bound parameter. Appended after the dynamic-operand
    // rule, so every earlier validator keeps its first error.
    crate::validate::validate_static_argument_types(stmt, params)
        .map_err(front_validation_error)?;
    // The boolean positions over the same admission-time bindings: a
    // variable projected from a statically-known expression, an
    // UNWIND element, a pattern binding — the reference engine types
    // them during semantic analysis whatever the row count. Appended
    // last, so every earlier validator keeps its first error.
    crate::validate::validate_scoped_boolean_positions(stmt, options.preview)
        .map_err(front_validation_error)?;
    Ok(())
}

/// The lowering boundary's validation sequence with the default options and
/// policy (no safe mode, the default traversal-depth limit, no bound
/// parameters), so a test drives exactly what [`lower_statement`] drives
/// instead of a hand-picked slice of the battery.
#[cfg(test)]
pub(crate) fn validate_statement_for_test(stmt: &cl::Statement) -> Result<()> {
    validate_statement(
        stmt,
        crate::validate::ValidateOptions::default(),
        StatementPolicy::default(),
        &BTreeMap::new(),
    )
}

/// A statement lowered with its `RETURN … NEXT` boundaries fused into
/// `WITH`s (ADR-0766): what every statement, `CALL` body and `WHEN` branch
/// runs.
fn lower_statement_impl(stmt: &cl::Statement) -> Result<mdb::Query> {
    lower_statement_stages(stmt).map(next_fuse::fuse_next_returns)
}

fn lower_value_defs(value_defs: &[cl::ValueClause]) -> Result<Vec<mdb::ValueClause>> {
    value_defs
        .iter()
        .map(|vc| {
            Ok(mdb::ValueClause {
                bindings: vc
                    .bindings
                    .iter()
                    .map(|b| {
                        Ok(mdb::ValueBinding {
                            name: b.name.clone(),
                            expr: lower_expr(&b.expr)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?,
            })
        })
        .collect()
}

/// A statement lowered with every `NEXT` stage kept as its own stage. A
/// subquery-expression body (`EXISTS`/`COUNT`/`COLLECT`) reads this form:
/// the planner's mid-chain shadowing rule (42N07) inspects each stage's
/// export, which a fused boundary would no longer show.
fn lower_statement_stages(stmt: &cl::Statement) -> Result<mdb::Query> {
    let mut parts = vec![mdb::SingleQuery {
        value_defs: lower_value_defs(&stmt.arm_value_defs)?,
        clauses: lower_clauses(&stmt.clauses)?,
    }];
    let mut union_all = Vec::new();
    for (arm, kind) in crate::ast::collect::union_arms(stmt.union.as_deref()) {
        union_all.push(kind == crate::ast::collect::UnionKind::All);
        parts.push(mdb::SingleQuery {
            value_defs: lower_value_defs(&arm.arm_value_defs)?,
            clauses: lower_clauses(&arm.clauses)?,
        });
    }
    Ok(mdb::Query {
        value_defs: lower_value_defs(&stmt.value_defs)?,
        parts,
        union_all,
        next: lower_boxed(stmt.next.as_deref(), lower_statement_stages)?,
        // Filled by the statement-level entry, never here: this literal
        // serves the top-level statement and every nested stage alike.
        authored_alias_calls: Vec::new(),
    })
}

/// Lower an optional boxed value, keeping the optional-boxed shape —
/// one spelling of the `.as_ref().map(f).transpose()?.map(Box::new)`
/// chain the lower module's optional-boxed lowering sites share.
fn lower_boxed<'a, T, U>(
    opt: Option<&'a T>,
    lower: impl FnOnce(&'a T) -> Result<U>,
) -> Result<Option<Box<U>>> {
    opt.map(|inner| lower(inner).map(Box::new)).transpose()
}

fn nyi(what: &str) -> Error {
    Error::semantic(format!("not implemented: {what}"))
}

fn lower_clauses(clauses: &[cl::Clause]) -> Result<Vec<mdb::Clause>> {
    let mut out = Vec::with_capacity(clauses.len());
    for c in clauses {
        if let cl::Clause::StandaloneOrderBy(page) = c {
            out.extend(lower_page(page)?);
            continue;
        }
        out.push(lower_clause(c)?);
    }
    Ok(out)
}

/// Expand a standalone page statement into one `WITH *` per stage (ORDER BY,
/// SKIP/OFFSET, LIMIT), each stage in its written order.
fn lower_page(page: &cl::StandaloneOrderByClause) -> Result<Vec<mdb::Clause>> {
    page.stages
        .iter()
        .map(|stage| {
            let (order, skip, limit) = match stage {
                cl::PageStage::OrderBy(items) => (lower_order(items)?, None, None),
                cl::PageStage::Skip(expr) => (Vec::new(), Some(lower_expr(expr)?), None),
                cl::PageStage::Limit(expr) => (Vec::new(), None, Some(lower_expr(expr)?)),
            };
            Ok(mdb::Clause::With {
                distinct: false,
                group_by: None,
                items: vec![mdb::Projection {
                    expr: mdb::Expr::Star,
                    alias: None,
                    source_text: None,
                }],
                order,
                skip,
                limit,
                where_clause: None,
                // A page statement is not an importing WITH: the
                // origin keeps that distinction for the subquery rules.
                origin: mdb::WithOrigin::Page,
            })
        })
        .collect()
}

/// Lower a `<group by clause>`: explicit keys replace the
/// inference from non-aggregating items (that is the *only* semantic
/// difference). A grouping element that is a bare variable matching a
/// projection alias resolves to that item's expression; `()`
/// lowers to the empty key set (global aggregation) and `ALL` to the
/// non-aggregating items (which equals inference).
/// Lower one explicit `GROUP BY` key — the paren-transparent spellings
/// included (LABS-1615): the key is read through `unparen` at entry, then
/// resolves in one pass. A bare variable naming an aliased item lowers
/// that item's expression (the one shared alias predicate,
/// `crate::validate::is_aliased`). A static `v.key` whose base is a
/// self-shadowing alias (`a.p AS a` + `GROUP BY a.p`, the GBN1.5 rule,
/// GroupByAcceptance [46]) rewrites through the alias to `(a.p).p`. The
/// shadow resolution is one decision — the first item aliased to the
/// static-property base, kept when it self-shadows — resolved once, so
/// both spellings (`GROUP BY (a)`, `GROUP BY (a).p`) lower exactly like
/// their unparenthesized forms, in lockstep with the validation battery
/// (`grouping_key_exprs`, `check_grouping_element_aliases`). Every other
/// key lowers as written.
fn lower_grouping_key(key: &cl::Expr, items: &[cl::ReturnItem]) -> Result<mdb::Expr> {
    let key = unparen(key);
    let shadowed = var_property(key).and_then(|(base, prop)| {
        items
            .iter()
            .find(|i| crate::validate::is_aliased(i, base))
            .filter(|i| crate::validate::alias_shadows_its_own_base(base, &i.expr))
            .map(|item| (item, prop))
    });
    Ok(match (shadowed, key) {
        // GBN1.5: the key rewrites through the self-shadowing alias.
        (Some((item, prop)), _) => mdb::Expr::property(lower_expr(&item.expr)?, prop.clone()),
        // Alias reference: the aliased item's expression.
        (
            None,
            cl::Expr {
                kind: cl::ExprKind::Variable(name),
                ..
            },
        ) => items
            .iter()
            .find(|i| crate::validate::is_aliased(i, name))
            .map(|i| lower_expr(&i.expr))
            .transpose()?
            .unwrap_or_else(|| mdb::Expr::Variable(name.clone())),
        // Everything else lowers as written.
        (None, other) => lower_expr(other)?,
    })
}

fn lower_group_by(
    spec: &Option<cl::GroupBySpec>,
    items: &[cl::ReturnItem],
) -> Result<Option<Vec<mdb::Expr>>> {
    let Some(spec) = spec else { return Ok(None) };
    Ok(Some(match spec {
        cl::GroupBySpec::Empty => Vec::new(),
        // `GROUP BY ALL` is the non-aggregating partition — its one
        // home (`validate::aggregation::non_aggregating_items`), the same
        // partition the inferred grouping keys derive from.
        cl::GroupBySpec::All => crate::validate::non_aggregating_items(items)
            .map(|i| lower_expr(&i.expr))
            .collect::<Result<Vec<_>>>()?,
        cl::GroupBySpec::Keys(keys) => keys
            .iter()
            .map(|k| lower_grouping_key(k, items))
            .collect::<Result<Vec<_>>>()?,
    }))
}

mod clause;
mod existence;
pub(crate) mod expr;
mod literal_chain;
mod next_fuse;
pub(crate) mod pattern;
mod search_filter;

// The authored-label twin the facade's column restore reads (ADR-0663).
pub use clause::lower_order;
use clause::*;
pub use expr::{lower_expr, lower_type_expr};
use pattern::*;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
