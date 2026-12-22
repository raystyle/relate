//! The whole-tree walker family shared by the semantic validation passes:
//! the ADR-0257 nesting-depth guard (`super::validate_nesting_depth`), the
//! nested-statement validation battery (`super::validate_statement_tree`),
//! and the CIP-150 dialect gates ([`super::dialect`]) all ride
//! [`walk_statement_tree`]; the find-and-check validators that treat
//! subqueries as opaque leaves ride [`walk_expr`], a thin wrapper over the
//! same expression-walker core ([`walk_expr_at`]).

use relate_core::DynamicNameToken;
use relate_error::{EngineError, ErrorKind};
use relate_parser::{Clause, Expr, LocalDefinitionBody, PatternElement, Statement};

use super::stmt_ref::StmtRef;

use super::MAX_NESTING_DEPTH;

mod clause;
mod expr;

use clause::walk_clause_exprs_tree;
pub(crate) use expr::{
    call_named, contains_call_matching, expr_contains, flatten_binary, try_expr_contains, unparen,
    var_property, walk_expr, walk_expr_with, walk_projection_expr_positions, walk_value_def_exprs,
};
use expr::{for_each_projection_slot, walk_expr_at, walk_value_def_exprs_at, ProjectionSlot};

pub(crate) type StmtVisit<'v> = dyn FnMut(StmtRef<'_>) -> Result<(), EngineError> + 'v;
pub(crate) type ClauseVisit<'v> = dyn FnMut(&Clause) -> Result<(), EngineError> + 'v;
pub(crate) type ExprVisit<'v> = dyn FnMut(&Expr) -> Result<(), EngineError> + 'v;

/// The AST walker's depth-guard error, flattened to a syntax error: the
/// one conversion, consulted by every walk boundary — the local-callables
/// resolver's walks (rewrite and validate), the preview gate's detectors,
/// the compat-callables injection's collection walk (ADR-0699), and the
/// depth guards in the parse entries — instead of an ad-hoc closure per
/// site. It lives here, beside the walk family and the depth errors it
/// flattens, so no feature module hosts a general-purpose helper.
pub(crate) fn walker_error(error: EngineError) -> relate_core::Error {
    relate_core::Error::syntax(error.to_string())
}

/// A visit for one dynamic name operand and the token namespace its position
/// implies: the inner expression of a dynamic label/type atom (`Label`), or a
/// write site's dynamic property key / `labels()` assignment value
/// (`PropertyKey` / `Label`). Fired by the walk's structural descents, so a
/// validator never re-derives which AST fields carry a label expression or a
/// dynamic key.
pub(crate) type DynamicOperandVisit<'v> =
    dyn FnMut(&Expr, DynamicNameToken) -> Result<(), EngineError> + 'v;

/// Whether the walk recurses from an expression node (first argument) into
/// one of its expression children (second argument). The whole-tree walk
/// and plain [`walk_expr`] pass an always-true filter; a find-and-check
/// validator whose semantics deliberately stop at a node boundary the
/// walker would otherwise cross (a scope-introducing comprehension, a
/// dynamic property *key*, a function's non-expression argument, …) passes
/// a narrower one via [`walk_expr_with`] so the walk visits exactly the
/// nodes its hand-rolled predecessor reached. The filter gates only
/// expression→expression edges inside [`walk_expr_at`]; structural descents
/// (into patterns, label expressions, nested statements) are unaffected.
pub(crate) type ExprChildFilter<'v> = dyn Fn(&Expr, &Expr) -> bool + 'v;

/// The two ADR-0257 nesting counters the walker family threads through its
/// recursion, bundled into one `Copy` argument so no walker signature
/// carries a loose `depth`/`expr_depth` pair:
///
/// - `statement` — statement nesting: UNION arms, NEXT stages, `CALL { }` /
///   `WHEN`/`ELSE`/FOREACH bodies, and expression-embedded subquery bodies
///   each count one level. Capped in [`walk_statement_tree_at`].
/// - `expr` — the expression-nesting depth the expressions currently being
///   walked sit at: 0 for a clause-level expression of a top-level
///   statement, carried *across* expression-embedded subquery boundaries
///   (see [`walk_statement_tree_at`]). Capped in [`walk_expr_at`].
#[derive(Clone, Copy)]
pub(crate) struct Depths {
    pub(crate) statement: usize,
    pub(crate) expr: usize,
}

impl Depths {
    /// The top-level entry counts: no enclosing statement or expression.
    const ZERO: Self = Depths {
        statement: 0,
        expr: 0,
    };

    /// One statement level deeper (a UNION arm, NEXT stage, or nested
    /// body), inheriting the entry expression depth: lowering lowers
    /// arms/stages/clause-level bodies from the same activation, with no
    /// enclosing expression frames of their own.
    fn deeper_statement(self) -> Self {
        Depths {
            statement: self.statement + 1,
            ..self
        }
    }

    /// One expression level deeper (an expression child, or the contained
    /// expressions of a pattern/label expression embedded at this node).
    fn deeper_expr(self) -> Self {
        Depths {
            expr: self.expr + 1,
            ..self
        }
    }

    /// An expression-embedded subquery body: one statement level deeper
    /// *and* one past the enclosing expression's depth, because
    /// `lower_expr` lowers `EXISTS`/`COUNT`/`COLLECT { ... }` bodies from
    /// inside its own recursion, so the body's expressions nest on top of
    /// the enclosing expression's frames on the same native stack.
    fn deeper_subquery(self) -> Self {
        Depths {
            statement: self.statement + 1,
            expr: self.expr + 1,
        }
    }
}

/// The four visitors a whole-tree walk carries, bundled so the walker family
/// passes one argument instead of a repeated parameter list, plus the walk's
/// [`SubqueryDescent`] mode and expression-child edge filter.
pub(crate) struct TreeWalk<'a, 'v> {
    pub(crate) stmt: &'a mut StmtVisit<'v>,
    pub(crate) clause: &'a mut ClauseVisit<'v>,
    pub(crate) expr: &'a mut ExprVisit<'v>,
    /// The dynamic name-operand visit. One walk owns the knowledge of where
    /// a label expression or a dynamic property key sits, so a validation
    /// pass over those operands never re-derives the AST descent.
    pub(crate) operand: &'a mut DynamicOperandVisit<'v>,
    pub(crate) descend: SubqueryDescent,
    pub(crate) enter_expr_child: &'a ExprChildFilter<'v>,
}

/// Whether the walk enters subquery statements and pattern-embedded
/// expressions, or treats them as opaque leaves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubqueryDescent {
    /// [`walk_expr`] semantics: `EXISTS`/`COUNT`/`COLLECT { ... }` bodies,
    /// clause-level nested bodies (`CALL { }` / `WHEN` / `ELSE` / FOREACH),
    /// the patterns of `shortestPath()`/pattern predicates/pattern
    /// comprehensions, and dynamic-label expressions are leaves.
    Opaque,
    /// Whole-tree semantics: nested statements are entered one statement
    /// level deeper (expression-embedded subqueries with the expression
    /// count carried across the boundary), and expression-embedded patterns
    /// and dynamic labels are walked.
    Enter,
}

/// Where a dynamic label/type atom sits, which decides whether the
/// compile-time operand check fires.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LabelSite {
    /// A pattern or write-site label/type atom: Neo4j type-checks its
    /// operand at compile time.
    PatternOrWrite,
    /// A label predicate (`n:$(…)` in WHERE or a projection): Neo4j runs no
    /// compile-time type check, so a wrong value is the executor's per-row
    /// `TypeError`.
    Predicate,
}

/// Unlike [`walk_expr`] (which treats subquery expressions as opaque
/// leaves), this walk reaches *inside* every nested statement: UNION arms,
/// CIP-213 NEXT stages, `CALL { }` and `WHEN`/`ELSE` bodies, FOREACH clause
/// lists (presented to the statement visitor as a borrowed [`StmtRef::Body`],
/// since a FOREACH body is a clause list rather than a `Statement` in the
/// AST), and `EXISTS`/`COUNT`/`COLLECT` expression subqueries. The ADR-0257
/// statement-nesting cap fires structurally inside [`walk_statement_tree_at`]
/// — before the statement visitor, so the walk early-exits at the limit + 1
/// and no [`StmtVisit`] closure can opt out of it — and the walk carries the
/// expression-nesting depth the statement is *entered* at (see
/// [`walk_statement_tree_at`]). The walk is pre-order and stops at the
/// first `Err`.
pub(crate) fn walk_statement_tree(
    stmt: &Statement,
    visit_stmt: &mut StmtVisit,
    visit_clause: &mut ClauseVisit,
    visit_expr: &mut ExprVisit,
) -> Result<(), EngineError> {
    walk_statement_tree_with_operands(stmt, visit_stmt, visit_clause, visit_expr, &mut |_, _| {
        Ok(())
    })
}

/// Walk one clause list's expressions with expression-internal descent, but
/// without following the enclosing statement's UNION/NEXT chain. `descend`
/// chooses whether nested statement bodies are entered
/// ([`SubqueryDescent::Enter`], the SHOW system-routing rules' per-arm walk)
/// or are opaque leaves ([`SubqueryDescent::Opaque`], a per-statement-node
/// validator whose statement visitor already visits every nested body as its
/// own node — entering them here would re-validate each body once per
/// ancestor). A validator whose rule is decided per UNION arm walks each
/// arm's own list, so one arm's routing is never applied to a sibling arm's
/// expressions. The statement-nesting cap is enforced separately by
/// [`validate_nesting_depth`](crate::validate::validate_nesting_depth), which
/// runs before every such validator, so the per-arm entry depth of zero is
/// safe.
pub(crate) fn walk_clause_list_tree(
    clauses: &[Clause],
    descend: SubqueryDescent,
    visit_expr: &mut ExprVisit,
) -> Result<(), EngineError> {
    walk_clause_list_tree_with_clauses(clauses, descend, visit_expr, &mut |_: &Clause| Ok(()))
}

/// [`walk_clause_list_tree`] with the clause visitor the walk reserves:
/// the visitor fires once per clause of the list — the same single
/// traversal the expression visitor below it walks — for the checks
/// decided per clause shape rather than per expression.
pub(crate) fn walk_clause_list_tree_with_clauses(
    clauses: &[Clause],
    descend: SubqueryDescent,
    visit_expr: &mut ExprVisit,
    visit_clause: &mut ClauseVisit,
) -> Result<(), EngineError> {
    let mut skip_stmt = |_: StmtRef<'_>| Ok(());
    let mut skip_operand = |_: &Expr, _: DynamicNameToken| Ok(());
    let enter_all = |_: &Expr, _: &Expr| true;
    let mut walk = TreeWalk {
        stmt: &mut skip_stmt,
        clause: visit_clause,
        expr: visit_expr,
        operand: &mut skip_operand,
        descend,
        enter_expr_child: &enter_all,
    };
    walk_clauses_tree(clauses, Depths::ZERO, &mut walk)
}

/// Fire `visit` on each *root* expression of `clause` — every expression the
/// clause hands to the expression walker directly (a projection item, a
/// property value, a `WHERE`, …) — without any expression-internal descent.
/// Nested statements and expression-embedded patterns stay opaque
/// ([`SubqueryDescent::Opaque`]): a caller that owns its own scope fold (the
/// 42I58 self-reference scan applies each comprehension's binder set and
/// recurses into subquery bodies itself) enumerates roots here instead of
/// riding [`walk_statement_tree`], whose expression visit fires on every
/// nested expression node and so cannot tell a binder occurrence from a
/// reference.
pub(crate) fn walk_clause_expr_roots(
    clause: &Clause,
    visit_expr: &mut ExprVisit<'_>,
) -> Result<(), EngineError> {
    let mut skip_stmt = |_: StmtRef<'_>| Ok(());
    let mut skip_clause = |_: &Clause| Ok(());
    let mut skip_operand = |_: &Expr, _: DynamicNameToken| Ok(());
    let enter_none = |_: &Expr, _: &Expr| false;
    let mut walk = TreeWalk {
        stmt: &mut skip_stmt,
        clause: &mut skip_clause,
        expr: visit_expr,
        operand: &mut skip_operand,
        descend: SubqueryDescent::Opaque,
        enter_expr_child: &enter_none,
    };
    walk_clause_exprs_tree(clause, Depths::ZERO, &mut walk)
}

/// Which scope view one root expression of a [`Clause`] evaluates against:
/// - [`Self::Input`]: the scope entering the clause, before the clause's own
///   projection or binding commits (a `WITH`/`RETURN`'s projection items, a
///   `CALL procedure`'s arguments, an `UNWIND`/`LOAD CSV`/`FOREACH` source,
///   a `USE` graph expression, a `WHEN` predicate, or a catalog command's
///   arguments).
/// - [`Self::View`]: the clause's post-bind / post-projection expression
///   view (a `MATCH`/`CREATE`/`MERGE`'s pattern and `WHERE`, a
///   `WITH`/`RETURN`'s `GROUP BY`/`ORDER BY`/`SKIP`/`LIMIT`, a `WITH` or
///   `CALL procedure`'s trailing `WHERE`, a catalog command's `WHERE` and
///   paging stages, and every other expression-bearing clause whose roots
///   read the current view).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClauseExprPosition {
    Input,
    View,
}

/// Walk a `CALL procedure` clause in its evaluation order: arguments against
/// the input scope, then the clause's `YIELD` bindings, then the trailing
/// `WHERE` predicate against the post-yield scope. Shared by every scope-aware
/// validator so the args → yields → `WHERE` split has one home.
pub(crate) fn walk_call_procedure_scoped<S>(
    cp: &relate_parser::CallProcedureClause,
    state: &mut S,
    mut on_arg: impl FnMut(&mut S, &Expr) -> Result<(), EngineError>,
    on_yields: impl FnOnce(&mut S, &relate_parser::YieldList) -> Result<(), EngineError>,
    on_where: impl FnOnce(&mut S, &Expr) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    for arg in &cp.args {
        on_arg(state, arg)?;
    }
    on_yields(state, &cp.yields)?;
    if let Some(where_expr) = cp.where_expr.as_ref() {
        on_where(state, where_expr)?;
    }
    Ok(())
}

/// Visit a clause's expression roots tagged with their evaluation position
/// ([`ClauseExprPosition`]). Clauses that split input vs view roots (`WITH`,
/// `RETURN`, `CALL procedure`, and catalog commands via
/// [`crate::show_columns::catalog_info`]) and pure-input clauses (`UNWIND`,
/// `LOAD CSV`, `FOREACH`, `USE`, `WHEN`) are classified explicitly; every
/// remaining clause's roots evaluate against [`ClauseExprPosition::View`] via
/// [`walk_clause_expr_roots`].
pub(crate) fn walk_clause_expr_positions(
    clause: &Clause,
    visit: &mut impl FnMut(&Expr, ClauseExprPosition) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    match clause {
        Clause::With(wc) => {
            walk_projection_expr_positions(
                &wc.items,
                wc.group_by.as_ref(),
                &wc.order_by,
                wc.skip.as_ref(),
                wc.limit.as_ref(),
                visit,
            )?;
            if let Some(where_expr) = clause.predicate_where() {
                visit(where_expr, ClauseExprPosition::View)?;
            }
            Ok(())
        }
        Clause::Return(rc) => walk_projection_expr_positions(
            &rc.items,
            rc.group_by.as_ref(),
            &rc.order_by,
            rc.skip.as_ref(),
            rc.limit.as_ref(),
            visit,
        ),
        Clause::CallProcedure(cp) => walk_call_procedure_scoped(
            cp,
            visit,
            |visit, arg| visit(arg, ClauseExprPosition::Input),
            |_, _| Ok(()),
            |visit, where_expr| visit(where_expr, ClauseExprPosition::View),
        ),
        Clause::Unwind(_)
        | Clause::LoadCSV(_)
        | Clause::Foreach(_)
        | Clause::Use(_)
        | Clause::Conditional(_) => {
            walk_clause_expr_roots(clause, &mut |expr| visit(expr, ClauseExprPosition::Input))
        }
        other => {
            if let Some(info) = crate::show_columns::catalog_info(other) {
                for argument in &info.arguments {
                    visit(argument, ClauseExprPosition::Input)?;
                }
                if let Some(where_expr) = info.where_expr {
                    visit(where_expr, ClauseExprPosition::View)?;
                }
                for_each_page_stage_expr(info.stages, &mut |expr| {
                    visit(expr, ClauseExprPosition::View)
                })
            } else {
                walk_clause_expr_roots(other, &mut |expr| visit(expr, ClauseExprPosition::View))
            }
        }
    }
}

/// [`walk_statement_tree`] with the dynamic name-operand visit. The visit
/// fires at every dynamic label/type atom's inner expression in a pattern or
/// write site (`walk_label_expr_tree`) and at each write site's dynamic
/// property key / `labels()` assignment value (`walk_set_item_exprs_tree`
/// and the `REMOVE` arm), so a consumer validates exactly the operands the
/// AST carries without re-deriving which fields those are. A label
/// *predicate* (`n:$(…)` in WHERE or a projection) has no compile-time
/// check to fire: its operand is the executor's per-row evaluation.
pub(crate) fn walk_statement_tree_with_operands(
    stmt: &Statement,
    visit_stmt: &mut StmtVisit,
    visit_clause: &mut ClauseVisit,
    visit_expr: &mut ExprVisit,
    visit_operand: &mut DynamicOperandVisit,
) -> Result<(), EngineError> {
    let enter_all = |_: &Expr, _: &Expr| true;
    let mut walk = TreeWalk {
        stmt: visit_stmt,
        clause: visit_clause,
        expr: visit_expr,
        operand: visit_operand,
        descend: SubqueryDescent::Enter,
        enter_expr_child: &enter_all,
    };
    walk_statement_tree_at(StmtRef::Real(stmt), Depths::ZERO, &mut walk)
}

/// The ADR-0257 depth-cap error, shared by the statement check
/// ([`walk_statement_tree_at`]), the expression check ([`walk_expr_at`])
/// and the self-reference collector's own bounded recursion
/// (`validate::self_reference`), so all three produce the identical
/// message.
pub(crate) fn nesting_depth_error() -> EngineError {
    EngineError::semantic(
        ErrorKind::SyntaxError,
        format!("maximum nesting depth of {MAX_NESTING_DEPTH} exceeded"),
    )
}

/// The statement-nesting half of the ADR-0257 cap fires at the head of
/// this function (see the check inside), so every whole-tree walk enforces
/// it regardless of what the `StmtVisit` closure does.
///
/// `depths.expr` is the expression-nesting depth the statement's own clause
/// expressions sit at — the `lower_expr` frames live on the native stack
/// when lowering reaches this statement. It is 0 for the top-level
/// statement and is inherited unchanged by clause-level nested statements
/// (`CALL { }` / `WHEN` / `ELSE` / FOREACH bodies, UNION arms, NEXT
/// stages): lowering lowers a statement's clauses sequentially, so a nested
/// clause body is entered with exactly the frames the enclosing statement
/// was entered with, whatever sibling expressions peaked at. Only
/// expression-embedded subquery bodies (`EXISTS`/`COUNT`/`COLLECT { ... }`)
/// are entered deeper — one past the enclosing expression's depth — because
/// `lower_expr` lowers those bodies from *inside* its own recursion
/// (`crate::lower::lower_expr`'s subquery arms call `lower_statement_impl`
/// directly), so their expressions nest on top of the enclosing
/// expression's frames on the same native stack. Resetting the count at
/// that boundary let statement depth × per-statement expression depth
/// multiply past the native-stack budget (3 nested `collect { }` levels ×
/// 450 subscript hops composed to ~1350 uncapped `lower_expr` frames and
/// SIGABRT'd on an 8 MiB release stack); carrying it makes the walk count
/// exactly the frames lowering will consume, so the combined composed depth
/// stays bounded by [`MAX_NESTING_DEPTH`].
fn walk_statement_tree_at(
    stmt: StmtRef<'_>,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    // The ADR-0257 statement-nesting cap, structural in the walker core:
    // it fires before the statement visitor (so the recursion early-exits
    // at the limit + 1) and there is no way to walk a statement tree
    // without it.
    if depths.statement > MAX_NESTING_DEPTH {
        return Err(nesting_depth_error());
    }
    (walk.stmt)(stmt)?;
    walk_value_def_exprs_at(stmt.all_value_defs(), depths, walk)?;
    walk_clauses_tree(stmt.clauses(), depths, walk)?;
    // CIP-231: a `DEFINE` block heads this statement; its definition bodies
    // are nested statements (and expressions) of the same tree, so every
    // whole-tree validator covers them -- a rule violation cannot hide
    // inside a local callable body. The ADR-0257 depth cap above recurses
    // through here as well, so definition nesting is capped on the walk
    // side too.
    for definition in stmt.definitions() {
        match &definition.body {
            LocalDefinitionBody::Expression(expr) => {
                walk_expr_at(expr, depths, walk)?;
            }
            LocalDefinitionBody::Query(body) => {
                walk_statement_tree_at(StmtRef::Real(body), depths.deeper_statement(), walk)?;
            }
        }
    }
    // UNION arms and NEXT stages are chained statements; each link nests one
    // level deeper, since the walkers that consume them (this one included)
    // recurse per link. They inherit this statement's entry expression
    // depth: lowering lowers arms/stages from the same activation, with no
    // enclosing expression frames of their own.
    if let Some(union) = stmt.union() {
        walk_statement_tree_at(
            StmtRef::UnionArm(&union.statement),
            depths.deeper_statement(),
            walk,
        )?;
    }
    if let Some(next) = stmt.next() {
        walk_statement_tree_at(StmtRef::NextStage(next), depths.deeper_statement(), walk)?;
    }
    Ok(())
}

/// The one policy for entering a nested statement from either walker mode:
/// only [`SubqueryDescent::Enter`] descends (the whole-tree walker);
/// [`SubqueryDescent::Opaque`] leaves the body opaque for the caller's own
/// validators. `depths` is the depth the caller computed for the body —
/// `deeper_statement()` for a clause-level body, `deeper_subquery()` for an
/// expression-embedded one.
fn enter_substatement(
    walk: &mut TreeWalk<'_, '_>,
    stmt: StmtRef<'_>,
    depths: Depths,
) -> Result<(), EngineError> {
    if walk.descend != SubqueryDescent::Enter {
        return Ok(());
    }
    walk_statement_tree_at(stmt, depths, walk)
}

fn walk_clauses_tree(
    clauses: &[Clause],
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    for clause in clauses {
        (walk.clause)(clause)?;
        walk_clause_exprs_tree(clause, depths, walk)?;
    }
    Ok(())
}

fn walk_projection_exprs_tree(
    items: &[relate_parser::ReturnItem],
    group_by: Option<&relate_parser::GroupBySpec>,
    order_by: &[relate_parser::OrderByItem],
    skip: Option<&Expr>,
    limit: Option<&Expr>,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    for_each_projection_slot(items, group_by, order_by, skip, limit, &mut |slot| {
        let expr = match slot {
            ProjectionSlot::Item(expr) | ProjectionSlot::Tail(expr) => expr,
        };
        walk_expr_at(expr, depths, walk)
    })
}

fn for_each_page_stage_expr<'a>(
    stages: &'a [relate_parser::PageStage],
    on_expr: &mut impl FnMut(&'a Expr) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    for stage in stages {
        match stage {
            relate_parser::PageStage::OrderBy(items) => {
                for ob in items {
                    on_expr(&ob.expr)?;
                }
            }
            relate_parser::PageStage::Skip(e) | relate_parser::PageStage::Limit(e) => {
                on_expr(e)?;
            }
        }
    }
    Ok(())
}

fn walk_page_stages_tree(
    stages: &[relate_parser::PageStage],
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    for_each_page_stage_expr(stages, &mut |expr| walk_expr_at(expr, depths, walk))
}

/// The one write-site property-access descent: walk the owned value, fire
/// the dynamic-operand visit for a computed key (CIP-131 `n[<expr>]`), then
/// walk the key expression itself. Shared by the `SET` items and the
/// `REMOVE` targets so neither restates the key visit.
fn walk_property_access_tree(
    property: &relate_parser::PropertyAccess,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    walk_expr_at(&property.expr, depths, walk)?;
    if let Some(key) = property.dynamic_key() {
        (walk.operand)(key, DynamicNameToken::PropertyKey)?;
        walk_expr_at(key, depths, walk)?;
    }
    Ok(())
}

fn walk_set_item_exprs_tree(
    item: &relate_parser::SetItem,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    match &item.kind {
        relate_parser::SetItemKind::Property { target, value } => {
            walk_property_access_tree(target, depths, walk)?;
            walk_expr_at(value, depths, walk)?;
        }
        relate_parser::SetItemKind::Variable { value, .. } => {
            walk_expr_at(value, depths, walk)?;
        }
        relate_parser::SetItemKind::Labels(set) => {
            for label in &set.labels {
                walk_label_expr_tree(label, depths, walk, LabelSite::PatternOrWrite)?;
            }
        }
        relate_parser::SetItemKind::LabelsFunction { target, value, .. } => {
            walk_expr_at(target, depths, walk)?;
            (walk.operand)(value, DynamicNameToken::Label)?;
            walk_expr_at(value, depths, walk)?;
        }
    }
    Ok(())
}

/// `depths.expr` is the expression-nesting depth the path's contained
/// expressions sit at: 0 for a clause-level pattern, one past the enclosing
/// expression's depth for a pattern embedded in an expression (a pattern
/// comprehension, pattern predicate, or shortestPath()), since lowering
/// inlines those expressions into the enclosing `lower_expr` recursion.
fn walk_path_exprs_tree(
    path: &relate_parser::PatternPath,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    for elem in &path.elements {
        walk_element_exprs_tree(elem, depths, walk)?;
    }
    if let Some(w) = &path.where_expr {
        walk_expr_at(w, depths, walk)?;
    }
    Ok(())
}

fn walk_element_exprs_tree(
    elem: &PatternElement,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    match elem {
        PatternElement::Node(np) => walk_element_fields_tree(
            np.label_expr.as_deref(),
            &np.properties,
            np.where_expr.as_ref(),
            depths,
            walk,
        )?,
        PatternElement::Relationship(rp) => walk_element_fields_tree(
            rp.type_expr.as_deref(),
            &rp.properties,
            rp.where_expr.as_ref(),
            depths,
            walk,
        )?,
        PatternElement::Quantified(qpp) => {
            for inner in &qpp.elements {
                walk_element_exprs_tree(inner, depths, walk)?;
            }
            if let Some(w) = &qpp.where_expr {
                walk_expr_at(w, depths, walk)?;
            }
        }
    }
    Ok(())
}

/// The three-field descent a node and a relationship element share: the
/// label (node) or type (relationship) expression, the property spec, and
/// the element `WHERE`.
fn walk_element_fields_tree(
    label_expr: Option<&relate_parser::LabelExpr>,
    properties: &relate_parser::PatternProperties,
    where_expr: Option<&Expr>,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    if let Some(label) = label_expr {
        walk_label_expr_tree(label, depths, walk, LabelSite::PatternOrWrite)?;
    }
    for expr in properties.exprs().chain(where_expr) {
        walk_expr_at(expr, depths, walk)?;
    }
    Ok(())
}

/// The plain label-expression walker: `visit` runs on every node of the
/// label-expression tree (pre-order; an `Err` stops the walk) — the same
/// variant set [`walk_label_expr_tree`] walks, without the tree-walk
/// plumbing. The find-and-check validators over label expressions
/// ([`crate::validate::writes`]'s CIP-156 checks, [`crate::validate::dynamic`]'s
/// operand check) ride it with a leaf closure instead of each re-spelling
/// the `Not`/`And`/`Or` fold.
pub(crate) fn walk_label_expr<F>(
    label: &relate_parser::LabelExpr,
    visit: &mut F,
) -> Result<(), EngineError>
where
    F: FnMut(&relate_parser::LabelExpr) -> Result<(), EngineError>,
{
    visit(label)?;
    match label {
        relate_parser::LabelExpr::Dynamic(_)
        | relate_parser::LabelExpr::Label(_)
        | relate_parser::LabelExpr::Wildcard => Ok(()),
        relate_parser::LabelExpr::Not(inner) => walk_label_expr(inner, visit),
        relate_parser::LabelExpr::And(items) | relate_parser::LabelExpr::Or(items) => {
            for item in items {
                walk_label_expr(item, visit)?;
            }
            Ok(())
        }
    }
}

/// `depths.expr` follows the same convention as [`walk_path_exprs_tree`]:
/// the depth a contained dynamic-label expression (`$(expr)`) sits at.
/// `site` decides whether the operand admission fires (a pattern or
/// write-site atom) or the operand is the executor's per-row evaluation (a
/// label predicate).
fn walk_label_expr_tree(
    label: &relate_parser::LabelExpr,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
    site: LabelSite,
) -> Result<(), EngineError> {
    // [`walk_label_expr`] owns the `Not`/`And`/`Or` fold; this leaf closure
    // adds the operand admission and the expression descent.
    walk_label_expr(label, &mut |le| {
        let relate_parser::LabelExpr::Dynamic(dynamic) = le else {
            return Ok(());
        };
        if site == LabelSite::PatternOrWrite {
            (walk.operand)(&dynamic.expr, DynamicNameToken::Label)?;
        }
        walk_expr_at(&dynamic.expr, depths, walk)
    })
}

#[cfg(test)]
pub(crate) mod tests;
