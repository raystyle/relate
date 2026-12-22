//! The CIP-231 validators: the define-time per-definition rules
//! decidable before any call site exists (the CIP's authored 42I77/42NAF/
//! 42NAG/42NAM/42NAI/42NAH/42N21-shaped errors and the
//! REFERENCE-OUTER-DEFINITION-SCOPE-NO default-expression rule). Each
//! rides the shared whole-tree walkers in [`crate::validate`], so a rule
//! violation cannot hide inside a nested body.

use relate_core::{Error, Result};
use relate_error::{EngineError, ErrorKind};
use relate_parser::{
    Clause, Expr, ExprKind, LocalCallableKind, LocalDefinition, LocalDefinitionBody, LocalOutput,
    LocalOutputField, ReturnClause, ReturnItem, Statement,
};

use relate_names::SmallName;

use crate::ast::naming::item_variable;
use crate::ast::stmt_ref::StmtRef;
use crate::ast::tree::walker_error;
use crate::ast::tree::{walk_expr, walk_statement_tree};
use crate::validate::CallSite;

/// The body of a definition, validated: the CIP-231 authored define-time
/// rules that are decidable before any call site exists. A procedure
/// definition always has a braced query body (the parser rejects an `=`
/// procedure body at parse time), so the expression arm never reaches
/// here.
pub(super) fn validate_definition(definition: &LocalDefinition) -> Result<()> {
    let name = &definition.name;
    for param in &definition.params {
        if let Some(default) = &param.default {
            check_default_is_constant(default)?;
        }
    }
    match definition.kind {
        LocalCallableKind::Procedure => {
            let LocalDefinitionBody::Query(body) = &definition.body else {
                unreachable!("the parser guarantees a procedure body is a query body")
            };
            check_no_use(body, "procedure")?;
            check_no_next(body)?;
            check_emitting_returns_aliased(body)?;
            check_union_arms_export_head_names(body)?;
            if let Some(LocalOutput::Fields(fields)) = &definition.output {
                check_output_signature(body, name, fields)?;
            }
        }
        LocalCallableKind::Function => {
            if let LocalDefinitionBody::Query(body) = &definition.body {
                check_no_use(body, "function")?;
                check_no_next(body)?;
                check_no_updates(body, name)?;
                check_scalar_shape(body, name)?;
            }
        }
    }
    Ok(())
}

/// A default expression sees the unit record only: no variable references
/// anywhere in it (the `<callable input signature>` constant-default rule). The error
/// is raised at the detection point -- no defer-through-flag detour.
fn check_default_is_constant(default: &Expr) -> Result<()> {
    let mut visit = |expr: &Expr| -> std::result::Result<(), EngineError> {
        match &expr.kind {
            ExprKind::Variable(name) => Err(rejection(format!(
                "default values of local callable parameters may not reference variables \
                 (found {name})"
            ))),
            _ => Ok(()),
        }
    };
    walk_expr(default, &mut visit).map_err(walker_error)
}

/// The whole-tree clause rejection: walks `body` with the shared
/// statement-tree walker and raises `message` from the detection point
/// when `offended` fires on a clause. The CIP-231 whole-body clause rules
/// below are its predicates.
fn reject_clause(
    body: &Statement,
    message: &str,
    offended: impl Fn(&Clause) -> bool,
) -> Result<()> {
    walk_statement_tree(
        body,
        &mut |_| Ok(()),
        &mut |clause: &Clause| {
            if offended(clause) {
                Err(rejection(message.to_string()))
            } else {
                Ok(())
            }
        },
        &mut |_| Ok(()),
    )
    .map_err(walker_error)
}

/// The whole-tree statement-chain rejection: walks `body` with the shared
/// statement-tree walker and raises `message` from the detection point
/// when `offended` fires on a chain link (a statement node). The
/// clause/link split is the shape the rules actually use — no rule fires
/// on both.
fn reject_link(
    body: &Statement,
    message: &str,
    offended: impl Fn(&crate::ast::stmt_ref::StmtRef<'_>) -> bool,
) -> Result<()> {
    walk_statement_tree(
        body,
        &mut |stmt: crate::ast::stmt_ref::StmtRef<'_>| {
            if offended(&stmt) {
                Err(rejection(message.to_string()))
            } else {
                Ok(())
            }
        },
        &mut |_| Ok(()),
        &mut |_| Ok(()),
    )
    .map_err(walker_error)
}

/// The syntax-class rejection the whole-tree helpers raise, rendered
/// through the front's `Error::syntax` channel by their `map_err`.
fn rejection(message: String) -> EngineError {
    EngineError::semantic(ErrorKind::SyntaxError, message)
}

/// The 42NAF/42NAG rule: no `USE` clause anywhere inside a local callable
/// body (including nested subqueries).
fn check_no_use(body: &Statement, kind: &str) -> Result<()> {
    reject_clause(
        body,
        &format!("USE clause is not supported in local {kind} definitions."),
        |clause| matches!(clause, Clause::Use(_)),
    )
}

/// NEXT stages inside a local callable body are not supported: the
/// parameters bind once at the body's head, so a later stage could not
/// see them.
fn check_no_next(body: &Statement) -> Result<()> {
    reject_link(
        body,
        "NEXT stages are not supported in local callable bodies.",
        |stmt| stmt.next().is_some(),
    )
}

/// A function's query body shall not contain updates (CIP-231).
fn check_no_updates(body: &Statement, name: &SmallName) -> Result<()> {
    reject_clause(
        body,
        &format!("Updates are not supported in the query body of local function {name}()."),
        // `LOAD CSV` is a read in the shared classification but a local
        // function body may not read files either, so it is added here.
        |clause| {
            crate::ast::collect::is_updating_clause(clause) || matches!(clause, Clause::LoadCSV(_))
        },
    )
}

/// Each UNION-chain link of `body`'s statement chain (the head first,
/// then each arm): the one enumeration of "every final projection site"
/// the chain-walking checks below share.
pub(super) fn chain_links(body: &Statement) -> Vec<&Statement> {
    let mut links = Vec::new();
    let mut stmt = body;
    loop {
        links.push(stmt);
        match &stmt.union {
            Some(union) => stmt = &union.statement,
            None => return links,
        }
    }
}

/// Every UNION arm of a procedure body exports the head arm's return
/// column names (the define-time twin of the engine-level
/// `validate_union_columns`, which runs in `lower_statement` -- after
/// the CIP-231 rewrite's per-arm yield selection): an arm that diverges
/// would leave the per-arm selection with nothing to find.
fn check_union_arms_export_head_names(body: &Statement) -> Result<()> {
    let links = chain_links(body);
    // The head's terminal names carry the two facts separately: no
    // terminal RETURN (the FINISH shape) leaves the arm check nothing
    // to compare -- the emitting-RETURN gate and the call site's own
    // rules own that shape; an unnameable item is the 42N21 gate's
    // rejection, propagated. chain_links always pushes the head first, so the
    // head's names are the body's own -- no identity Option layer.
    let head_names = match terminal_names(body)? {
        Some(names) => names,
        None => return Ok(()),
    };
    for arm in &links[1..] {
        let arm_names = match terminal_names(arm) {
            Ok(Some(names)) => names,
            // No terminal RETURN: nothing to compare.
            Ok(None) => continue,
            // An unnameable item is the 42N21 gate's rejection: surface it.
            Err(error) => return Err(error),
        };
        if arm_names != head_names {
            // The engine-level twin's contract: the same semantic error
            // class and message `validate_union_columns` raises, so the
            // violation surfaces identically whether or not it sits in a
            // procedure body.
            return Err(Error::semantic(
                "all UNION branches must have the same column names",
            ));
        }
    }
    Ok(())
}

/// The terminal RETURN clause of a chain link, when it ends in one -- the
/// one extraction every terminal-projection check in this module (and the
/// rewrite's probes, via thin variants) consults.
pub(super) fn terminal_return(stmt: &Statement) -> Option<&ReturnClause> {
    match stmt.clauses.last() {
        Some(Clause::Return(ret)) => Some(ret),
        _ => None,
    }
}

/// [`terminal_return`]'s mutable twin: the same extraction for the
/// rewrite's in-place final-item mapping -- one spelling of the
/// terminal-RETURN position, both halves.
pub(super) fn terminal_return_mut(stmt: &mut Statement) -> Option<&mut ReturnClause> {
    match stmt.clauses.last_mut() {
        Some(Clause::Return(ret)) => Some(ret),
        _ => None,
    }
}

/// The terminal RETURN's items' effective names, in order -- the two
/// facts the derivation's old single `Option` conflated, returned
/// separately: `Ok(None)` is the link's lack of a terminal RETURN (the
/// FINISH shape); `Err` is a terminal-RETURN item the naming rule
/// cannot name, carrying the authored rejection (the 42N21 aliasing
/// gate owns it and runs first, so `Err` is the defensive arm at every
/// caller -- each spells what it does with it, never merging the two
/// facts back). The one derivation both the UNION-arm check,
/// `body_export_names` and the rewrite's yield mapping consult.
pub(super) fn terminal_names(stmt: &Statement) -> Result<Option<Vec<SmallName>>> {
    let Some(ret) = terminal_return(stmt) else {
        return Ok(None);
    };
    ret.items
        .iter()
        .map(crate::ast::naming::effective_name)
        .collect::<Option<Vec<SmallName>>>()
        .map(Some)
        .ok_or_else(|| {
            Error::syntax("a procedure body's terminal RETURN must name every item".to_string())
        })
}

/// Every emitting RETURN of a procedure body shall be aliased (42N21):
/// each UNION arm's terminal projection, and a conditional body's arm
/// projections, recursively.
fn check_emitting_returns_aliased(body: &Statement) -> Result<()> {
    for link in chain_links(body) {
        if let Some(ret) = terminal_return(link) {
            check_items_aliased(ret)?;
        } else if let Some(Clause::Conditional(conditional)) = link.clauses.last() {
            for branch in &conditional.branches {
                check_emitting_returns_aliased(&branch.body)?;
            }
            if let Some(else_body) = &conditional.else_body {
                check_emitting_returns_aliased(else_body)?;
            }
        }
    }
    Ok(())
}

fn check_items_aliased(ret: &ReturnClause) -> Result<()> {
    for item in &ret.items {
        // Paren-transparent through the one home (LABS-1615/1616): a
        // `RETURN (v)` item is the bare variable `v` and carries its name.
        // The member set is deliberately narrower than the CALL body's
        // 42N21 vocabulary (which also exempts a map projection over a
        // variable): a procedure body's unaliased exports bind its
        // declared return columns, and only a bare variable names one —
        // recorded here so the two gates' difference is a decision, not
        // drift.
        let aliased = item.alias.is_some() || item_variable(item).is_some();
        if item.all || !aliased {
            return Err(Error::syntax(
                "Expression in DEFINE PROCEDURE ... { RETURN ... } must be aliased (use AS).",
            ));
        }
    }
    Ok(())
}

/// The 42NAI/42NAH rules: the body's emitted columns and the declared
/// output signature must name the same fields.
fn check_output_signature(
    body: &Statement,
    name: &SmallName,
    fields: &[LocalOutputField],
) -> Result<()> {
    let Some(exports) = body_export_names(body) else {
        // The body's columns cannot be determined (conditional returns),
        // so no column can be named as the offender -- and `fields` may
        // be empty (`:: ()`), so none may be fabricated either.
        return Err(Error::syntax(format!(
            "The body of local procedure {name} returns data in a way that \
             cannot be matched against its declared output signature."
        )));
    };
    for field in fields {
        if !exports.contains(&field.name) {
            return Err(Error::syntax(format!(
                "Return column {} is missing to match output signature of local \
                 procedure {name}.",
                field.name
            )));
        }
    }
    for export in &exports {
        if !fields.iter().any(|field| field.name == *export) {
            return Err(Error::syntax(format!(
                "Return column {export} does not match output signature of local \
                 procedure {name}."
            )));
        }
    }
    Ok(())
}

/// One UNION-chain link's scalar shape for the local-function body
/// rule. The scalar/non-scalar partition is the type itself: a link
/// either satisfies the rule alone (`Scalar`) or names its rejection
/// shape (`NonScalar`) — one home for the partition, the classifier.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkShape {
    /// A shape that alone satisfies the scalar rule.
    Scalar(ScalarShape),
    /// A shape that alone violates it.
    NonScalar(NonScalarShape),
}

/// The two shapes that alone satisfy the scalar rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScalarShape {
    /// One projection item and a literal LIMIT 1.
    LimitOne,
    /// One projection item containing a total aggregation.
    TotalAggregation,
}

/// The rejection shapes: how a single link violates the rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NonScalarShape {
    /// No terminal RETURN at all.
    NoReturn,
    /// A terminal RETURN with more than one projection item.
    NotSingleItem,
    /// A terminal RETURN of `*`.
    Star,
    /// One projection item, neither LIMIT 1 nor aggregating.
    Neither,
}

impl ScalarShape {
    /// Why a UNION whose every arm has this shape still cannot
    /// guarantee a single row.
    fn uniform_union_reason(self) -> &'static str {
        match self {
            ScalarShape::LimitOne => "UNION over LIMIT 1s does not guarantee a single row result",
            ScalarShape::TotalAggregation => {
                "UNION over total aggregations does not guarantee a single row result"
            }
        }
    }
}

impl NonScalarShape {
    /// The complete Because-sentence for a single-link body of this
    /// shape.
    fn single_link_reason(self) -> &'static str {
        match self {
            NonScalarShape::NoReturn => "No RETURN clause in the query function definition body",
            NonScalarShape::NotSingleItem => {
                "More than one projection item in the query function definition body"
            }
            NonScalarShape::Star => "A star projection in the query function definition body",
            NonScalarShape::Neither => {
                "No LIMIT 1 or total aggregation in the query function definition body"
            }
        }
    }
}

/// Whether a RETURN's `LIMIT` is the literal `1`: the one spelling of "one
/// row" `link_shape` reads.
fn limit_is_literal_one(limit: &Option<Expr>) -> bool {
    matches!(
        limit,
        Some(Expr {
            kind: ExprKind::Literal(relate_parser::LiteralValue::Integer(1)),
            ..
        })
    )
}

/// The one item a RETURN projects, or why it is not exactly one: the shared
/// first step of [`link_shape`] and [`plain_single_row`], so neither spells
/// the one-item vocabulary itself.
fn single_item(ret: &ReturnClause) -> std::result::Result<&ReturnItem, NonScalarShape> {
    match ret.items.as_slice() {
        [item] if item.all => Err(NonScalarShape::Star),
        [item] => Ok(item),
        _ => Err(NonScalarShape::NotSingleItem),
    }
}

/// The item expression of a body that is a *plain* single row: exactly one
/// `RETURN` clause and nothing else — no `UNION`, `NEXT`, nested or `VALUE`
/// definition — projecting one non-`*` item under a literal `LIMIT 1`, with
/// no `DISTINCT`, grouping, `ORDER BY` or `SKIP` and no aggregation in the
/// item. Such a body emits exactly one row holding the item's value, so it
/// is an expression ([`super::inline::as_expression_body`]). The one home of
/// that whole shape; [`link_shape`] stays the authority for what a function
/// body may be at all, and shares its one-item and `LIMIT 1` reads with this.
pub(super) fn plain_single_row(body: &Statement) -> Option<&Expr> {
    let node = StmtRef::Real(body);
    if node.union().is_some()
        || node.next().is_some()
        || !node.definitions().is_empty()
        || node.has_value_defs()
    {
        return None;
    }
    let [Clause::Return(ret)] = node.clauses() else {
        return None;
    };
    let item = single_item(ret).ok()?;
    let plain = limit_is_literal_one(&ret.limit)
        && ret.group_by.is_none()
        && !ret.distinct
        && ret.order_by.is_empty()
        && ret.skip.is_none()
        && !crate::agg::contains_aggregation_anywhere(&item.expr);
    plain.then_some(&item.expr)
}

/// The link's terminal RETURN decides it. The canonical aggregate
/// predicate (`crate::agg`) covers `count(*)` and aggregate function
/// calls, anywhere in the item's own scope.
fn link_shape(link: &Statement) -> LinkShape {
    let Some(ret) = terminal_return(link) else {
        return LinkShape::NonScalar(NonScalarShape::NoReturn);
    };
    let item = match single_item(ret) {
        Ok(item) => item,
        Err(shape) => return LinkShape::NonScalar(shape),
    };
    if limit_is_literal_one(&ret.limit) {
        return LinkShape::Scalar(ScalarShape::LimitOne);
    }
    if crate::agg::contains_aggregation_anywhere(&item.expr) {
        return LinkShape::Scalar(ScalarShape::TotalAggregation);
    }
    LinkShape::NonScalar(NonScalarShape::Neither)
}

/// The 42NAM scalar-shape rule: every emitting RETURN of a function's
/// query body has exactly one non-`*` item and either `LIMIT 1` or a
/// total aggregation in that item. A multi-link (UNION) body can never
/// satisfy it -- however scalar each arm, every arm can emit its own
/// row -- so the multi-link check decides before any per-arm shape.
fn check_scalar_shape(body: &Statement, name: &SmallName) -> Result<()> {
    if matches!(body.clauses.as_slice(), [Clause::Conditional(_)]) {
        return Err(Error::syntax(format!(
            "Conditional statements are not supported in the query body of local \
             function {name}()."
        )));
    }
    let links = chain_links(body);
    // One reason per body shape: a UNION body's reason (every arm can
    // emit its own row), or the single link's own rejection shape.
    let reason = if links.len() > 1 {
        // chain_links order: the head link first, then each UNION arm.
        union_body_reason(links[0], &links[1..])
    } else if let LinkShape::NonScalar(shape) = link_shape(body) {
        // No UNION: the body itself is the one link, and its own shape
        // decides.
        shape.single_link_reason()
    } else {
        return Ok(());
    };
    Err(Error::syntax(non_scalar_message(name, reason)))
}

/// A UNION body's Because-sentence (CIP-231's multi-link rule): every
/// arm can emit its own row, so no per-arm scalar shape can save it.
/// Uniform scalar arms name their shape in the reason; a non-scalar arm
/// or a mix takes the generic reason. The head/arms split carries the
/// multi-link contract -- `head` is the chain's head link, `arms` its
/// UNION arms -- and the arm shapes come from the one classifier
/// ([`link_shape`]), compared by variant -- never re-matched here.
fn union_body_reason(head: &Statement, arms: &[&Statement]) -> &'static str {
    const GENERIC: &str = "UNION does not guarantee a single row result";
    let first = link_shape(head);
    // Only a scalar head can name a uniform union reason; a non-scalar
    // head takes the generic reason whether its arms match it or not.
    let LinkShape::Scalar(shape) = first else {
        return GENERIC;
    };
    if !arms.iter().copied().all(|link| link_shape(link) == first) {
        return GENERIC;
    }
    shape.uniform_union_reason()
}

/// The non-scalar diagnostic's first sentence; both rejection paths share it.
fn non_scalar_message_base(name: &SmallName) -> String {
    format!(
        "Non-scalar query result not supported in local function definitions. Query in \
         local function definition {name} requires a RETURN clause with a single column \
         and either a total aggregation or LIMIT 1."
    )
}

/// The non-scalar diagnostic: the shared first sentence plus the
/// complete Because-sentence naming the violated shape.
fn non_scalar_message(name: &SmallName, reason: &str) -> String {
    format!("{} Because: {reason}", non_scalar_message_base(name))
}

/// Whether a conditional (`WHEN`/`ELSE`) tail of `body` has an arm that
/// returns result columns: such a body has one export set per arm, so no
/// single set can be YIELDed or silently dropped (the call site rejects
/// it). Unit-output conditional bodies (every arm ends without a RETURN)
/// stay callable.
pub(super) fn conditional_arms_return(body: &Statement) -> bool {
    chain_links(body).into_iter().any(|link| {
        let Some(Clause::Conditional(conditional)) = link.clauses.last() else {
            return false;
        };
        conditional
            .branches
            .iter()
            .map(|branch| &branch.body)
            .chain(conditional.else_body.iter())
            .any(|arm| terminal_return(arm).is_some() || conditional_arms_return(arm))
    })
}

/// The columns a procedure body exports, in projection order: `None`
/// when the body does not export (a FINISH/void body).
/// The chain-aware export-name derivation of a procedure body, the two
/// facts its rewrite-side readers need kept separate: `Ok(None)` is a
/// body with no link whose terminal RETURN exports (the FINISH shape),
/// `Ok(Some(names))` the export set in projection order, and `Err` a
/// terminal-RETURN item the naming rule cannot name — the authored
/// rejection the 42N21 aliasing gate owns (it runs first, so `Err` is
/// the defensive arm here), riding out so the caller spells what it
/// does with it, never merging the two facts back. The one derivation
/// the rewrite's output classification and its yield mapping both read
/// — never a second `terminal_names` walk beside it.
pub(super) fn chain_export_names(body: &Statement) -> Result<Option<Vec<SmallName>>> {
    let Some(set) = crate::output_vars::compute_subquery_output_vars(body) else {
        return Ok(None);
    };
    for link in chain_links(body) {
        match terminal_names(link) {
            Ok(Some(names)) => {
                if names.iter().all(|name| set.contains(name)) {
                    return Ok(Some(names));
                }
                return Ok(None);
            }
            // No terminal RETURN on this link: a later one may still
            // export.
            Ok(None) => continue,
            // An unnameable item is the 42N21 gate's rejection (it runs
            // first, and its own walk covers every link); this link
            // contributes no names.
            Err(rejection) => return Err(rejection),
        }
    }
    Ok(None)
}

/// The validation-side export set: [`chain_export_names`]' derivation
/// with the defensive `Err` arm read as "no export set" — the 42N21
/// aliasing gate owns the unnameable-item rejection, runs first on the
/// same body, and its own walk covers every link, so an `Err` here can
/// only reach a body that gate already refused.
pub(crate) fn body_export_names(body: &Statement) -> Option<Vec<SmallName>> {
    chain_export_names(body).ok().flatten()
}

/// The call-site rules a local procedure call is judged by before the
/// resolver rewrites it into a subquery (ADR-0382): the composition rules
/// of registered procedures (missing parentheses, a query concluding with
/// `CALL … YIELD`, a standalone call's `YIELD … WHERE`), the
/// standalone-only `YIELD *`, and the no-aggregate-argument rule (the
/// arguments move into a `WITH` prelude in the rewrite, where an aggregate
/// would be legal).
pub(super) fn validate_local_call_sites(clauses: &[Clause], site: CallSite) -> Result<()> {
    crate::validate::validate_call_sites(clauses, site).map_err(walker_error)?;
    for clause in clauses {
        if let Clause::CallProcedure(call) = clause {
            crate::validate::reject_aggregate_call_args(&call.args).map_err(walker_error)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body of the one function a statement defines.
    fn lone_return_expression(query: &str) -> Option<Expr> {
        let stmt = relate_parser::parse(query).expect("parses");
        let LocalDefinitionBody::Query(body) = &stmt.definitions[0].body else {
            panic!("`{query}` is not a braced body");
        };
        plain_single_row(body).cloned()
    }

    #[test]
    fn only_a_lone_return_limit_one_is_an_expression_body() {
        for query in [
            "DEFINE FUNCTION f(x) { RETURN x + 1 AS v LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN x + 1 LIMIT 1 } RETURN f(1)",
        ] {
            assert!(lone_return_expression(query).is_some(), "{query}");
        }
        for query in [
            // another clause, a second item, `*`
            "DEFINE FUNCTION f(x) { WITH x AS y RETURN y AS v LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN x AS a, x AS b LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN * LIMIT 1 } RETURN f(1)",
            // DISTINCT, ORDER BY, SKIP, a limit that is not the literal 1
            "DEFINE FUNCTION f(x) { RETURN DISTINCT x AS v LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN x AS v ORDER BY v LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN x AS v SKIP 0 LIMIT 1 } RETURN f(1)",
            "DEFINE FUNCTION f(x) { RETURN x AS v LIMIT 2 } RETURN f(1)",
            // a grouping subclause
            "DEFINE FUNCTION f(x) { RETURN x AS v GROUP BY v LIMIT 1 } RETURN f(1)",
            // an aggregate item
            "DEFINE FUNCTION f(x) { RETURN max(x) AS v LIMIT 1 } RETURN f(1)",
        ] {
            assert!(lone_return_expression(query).is_none(), "{query}");
        }
    }
}
