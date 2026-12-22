//! Semantic validation passes for Cypher statements, run by
//! [`crate::lower::lower_statement`] before lowering.
//!
//! The family is split by concern:
//!
//! - [`show`]: `SHOW …`/`TERMINATE …` column and composability rules
//!   (CIP-42/46/84/123/157/187/242/253).
//! - [`scope`]: cross-clause variable binding and usage-type tracking
//!   (`VariableAlreadyBound` / `VariableTypeConflict`, keyed on the *reuse*
//!   usage, matching the openCypher TCK).
//! - [`search`]: the CIP-224 SEARCH-clause rules that don't fit a generic
//!   scope tracker (binding-variable reference, SCORE conflicts, pattern
//!   shape, per-index CIP-225/240 kind restrictions).
//! - [`writes`]: CREATE/MERGE pattern legality (single relationship type,
//!   direction, no variable length, no QPPs, parameter property maps,
//!   CIP-156 dynamic label quantifier rules).
//! - [`self_reference`]: the 42I58 same-clause created-entity reference rule
//!   (Cypher 25), both the property-value half and the dynamic-label half,
//!   in its exact-scope and conservative tiers (ADR-0513).
//! - [`dynamic`]: compile-time rejection of constant dynamic property-key
//!   and label/type operands (LABS-709), riding the whole-tree walk's
//!   operand visit.
//! - [`expressions`]: expression-position rules (pattern predicates in
//!   WHERE, patterns in projections/SET values, property access on paths,
//!   `labels()`/`type()` entity argument rules, DELETE targets).
//! - [`aggregation`]: aggregation semantics (nesting, non-constant
//!   arguments, grouping-key ambiguity, ORDER BY aggregation rules,
//!   aggregation in list comprehensions).
//! - [`functions`]: the canonical known-function registry
//!   (`KNOWN_FUNCTIONS`, `is_known_function`) the planner binds against, and
//!   the ADR-0497 preview-name admission gate
//!   (`validate_function_admission`).
//! - [`static_literal`]: the literal-type/constant vocabulary the static
//!   rules share (`LiteralValueKind`, the constant fold, the arithmetic-operator
//!   set).
//! - [`boolean_position`]: the boolean-position policy (the literal,
//!   list and derived-type rules) every boolean position reads.
//! - [`static_result`]: the derived result type a boolean position reads
//!   beyond the literal rule (a builtin call's declared return, the
//!   arithmetic operators' result domain).
//! - [`boolean_scope`]: the scope-ordered boolean-position pass — the
//!   positions whose operand a binding decides (a `WITH` projection, an
//!   `UNWIND` element, a pattern binding).
//! - [`static_types`]: the operator rules decidable from *literal* operand
//!   types (boolean-operator operands, `IN` lists, `properties()`,
//!   quantifier/arithmetic mismatches).
//! - [`page_bounds`]: the `LIMIT`/`SKIP`/`OFFSET` compile-time rules, in the
//!   constant-ness and value-domain tiers that `RETURN`/`WITH` own and the
//!   CIP-168 standalone page statement partly shares (its module doc states
//!   the split).
//! - [`static_calls`]: the builtin calls whose literal argument types or
//!   value domains the statement text decides (`vector*`, `char_length`,
//!   `nullif`/`format` arity, `replace` limit, temporal constructors,
//!   quantifier/`allReduce` operands, path-selector counts, `IN TRANSACTIONS`
//!   concurrency).
//! - [`structure`]: clause-composition rules (USE placement, NEXT chains,
//!   UNION column shapes, duplicate column names, relationship
//!   uniqueness).
//! - [`match_shape`]: `MATCH` graph-pattern shape rules (a path variable in
//!   a quantified path pattern, a group `WHERE` reading an out-of-scope path
//!   variable, strict-interior variable reuse under `REPEATABLE ELEMENTS`);
//!   the parser owns the shape rejections that need pre-AST information
//!   (42N42, the path/sub-path name clash).
//! - [`delete`]: the DELETE-target admission policy (`check_delete_expr`,
//!   the one stated rule the executor's runtime fold cites); the
//!   scope-coupled clause dispatch stays in [`expressions`].
//!
//! This module's root holds the ADR-0257 nesting-depth guard
//! ([`validate_nesting_depth`]), the nested-statement validation battery
//! ([`validate_statement_tree`]), the CIP-150 preview-gate predicates, and
//! the canonical error constructor every pass shares
//! ([`EngineError::duplicate_variable`]; the outer-scope collision constructor
//! [`crate::call_scope::duplicate_outer_variable`] lives at the crate root
//! beside its consumers). The generic AST
//! helpers those passes build on — the collectors, the per-clause
//! scope-introduction fold ([`crate::ast::collect::clause_introduced_names`]),
//! the UNION-chain enumeration and the walker family — live in
//! [`crate::ast`], which this module consumes downward.

use relate_core::PreviewFeatures;
use relate_error::EngineError;
use relate_parser::{Clause, Expr, Statement};

mod aggregation;
mod boolean_position;
mod boolean_scope;
mod call_sites;
mod delete;
mod dynamic;
mod expressions;
mod float16_gate;
mod functions;
mod graph_type_gate;
mod index_hint;
mod match_shape;
mod options_keys;
mod page_bounds;
mod pattern;
mod preview_detectors;
mod safe_mode;
mod scope;
mod search;
mod self_reference;
mod set_map_source;
mod show;
mod static_args;
mod static_arithmetic;
mod static_calls;
mod static_literal;
mod static_reduce;
mod static_result;
mod static_types;
mod structure;
mod tree;
mod writes;

pub(crate) use self::aggregation::{alias_shadows_its_own_base, is_aliased, non_aggregating_items};
pub use self::aggregation::{
    validate_aggregation_semantics, validate_clause_slots, validate_expression_slots,
    validate_order_by_aggregation,
};
pub(crate) use self::call_sites::{validate_call_sites, CallSite};
pub(crate) use self::expressions::reject_aggregate_call_args;
pub use self::expressions::validate_expression_constraints;
pub(crate) use self::functions::validate_function_admission;
pub use self::functions::{
    every_name_gate, function_passes_name_gate, gated_function_names, is_known_function,
    KNOWN_FUNCTIONS, SYNTAX_FORM_FUNCTIONS,
};
pub use self::index_hint::validate_index_hints;
pub use self::match_shape::validate_match_shape;
pub(crate) use self::match_shape::{
    validate_match_shape_scope_free, validate_repeatable_elements,
    validate_shortest_path_expr_shape,
};
pub use self::page_bounds::validate_limit_skip;
pub(crate) use self::safe_mode::validate_statement_shape;
pub use self::scope::validate_variable_types;
pub(crate) use self::search::validate_search_clauses;
pub(crate) use self::self_reference::validate_create_self_reference_conservative;
use self::set_map_source::validate_set_map_sources;
pub use self::show::{
    validate_show_column_names, validate_show_composability, validate_show_output_uniqueness,
    validate_show_requires_yield_before_return, validate_show_system_graph_reads,
};
pub(crate) use self::static_args::envless_static_kind;
pub use self::static_calls::validate_static_call_types;
pub use self::static_types::validate_static_operator_types;
pub(crate) use self::structure::validate_projection_names;
pub use self::structure::{
    validate_count_subquery_union_shapes, validate_expr_traversal_bounds, validate_foreach_body,
    validate_next_no_admin_commands, validate_relationship_uniqueness,
    validate_shortest_path_mixing, validate_traversal_bounds, validate_union_columns,
    validate_use_placement,
};
use self::structure::{validate_expression_body, ExpressionBody};
#[cfg(test)]
pub(crate) use self::tree::parse_and_validate_tree;
pub(crate) use self::tree::validate_statement_tree_with_policy;
pub use self::tree::{validate_statement_tree, validate_statement_tree_with_limits};
pub use self::writes::WriteClause;
pub(crate) use self::writes::{
    validate_expr_param_property_shorthand, validate_param_property_shorthand,
    validate_set_remove_label_no_any,
};

/// The store's resolved preview set, carried into lowering so the gates
/// that do not parse syntax can read it: today the ADR-0497
/// function-name admission gate. The default is every gate
/// closed -- the dialect floor. One struct so a nested or speculative
/// lowering inherits its caller's dialect by plain field copy; a gate that
/// only *detects* a construct (`path-construction`,
/// `float16-coordinate-types`, …) never lands here: its floor form is
/// unchanged, so it fails closed in the front's detector loop instead.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ValidateOptions {
    /// The store's `RELATE_PREVIEW` set (ADR-0371). Every validation
    /// gate derives its own on/off state from the one set, so a gate cannot
    /// drift from the store's opt-in.
    pub preview: PreviewFeatures,
}

/// One active node uniqueness or node-key constraint (`label`, `properties`)
/// consulted by safe mode's unbounded-read guardrail (ADR-0477).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueNodeKey {
    pub label: String,
    pub properties: Vec<String>,
}

/// The admission policy a statement is parsed and lowered under (LABS-680,
/// ADR-0477): the traversal-depth limit (LABS-610), the opt-in safe mode's
/// shape rules, and (when safe mode is active) the store's active node
/// uniqueness / node-key constraints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementPolicy {
    /// Refuse the agent-typical dangerous shapes safe mode bans.
    pub safe_mode: bool,
    /// The largest explicit traversal hop bound the statement may ask for.
    pub max_traversal_depth: u32,
    /// Active node uniqueness and node-key constraints for safe-mode
    /// single-node key lookups (empty when safe mode is off).
    pub unique_node_keys: std::sync::Arc<[UniqueNodeKey]>,
}

impl StatementPolicy {
    /// The safe-off policy: no safe mode, with the given traversal limit.
    pub fn unsafened(max_traversal_depth: u32) -> Self {
        Self {
            safe_mode: false,
            max_traversal_depth,
            unique_node_keys: std::sync::Arc::from([]),
        }
    }
}

impl Default for StatementPolicy {
    fn default() -> Self {
        Self::unsafened(relate_core::MAX_TRAVERSAL_DEPTH)
    }
}

pub(crate) use float16_gate::{clause_uses_float16_property_type, expr_uses_float16};
/// The CIP graph-type trio's ADR-0371 preview-gate predicates (CIP-283
/// optional properties, CIP-262 default values, CIP-266 implied labels
/// identifying node element types): the AST-level half of the gates,
/// consulted by `parse_and_lower_statement_with_preview`. The
/// stored-state half (an `ADD` whose new identifying label a stored node
/// element type already implies) fails closed in the executor's
/// graph-type layer with the same authored error.
pub(crate) use graph_type_gate::{
    inspect_clause as inspect_clause_graph_type_gates, GraphTypeGates,
};
pub(crate) use preview_detectors::{
    clause_uses_hybrid_search, expr_uses_path_construction, expr_uses_simple_path_mode,
    node_uses_gql_value, node_uses_simple_path_mode,
};

/// Whether any clause of `stmt` — at any nesting depth, FOREACH bodies
/// included — satisfies `pred`. The one statement-wide existence walk the
/// preview-gate predicates ride, so each is a predicate rather than another
/// copy of the visited-flag scaffold.
pub(crate) fn statement_any_clause(
    stmt: &Statement,
    pred: impl Fn(&Clause) -> bool,
) -> Result<bool, EngineError> {
    statement_any_clause_node(stmt, |_, clause| pred(clause))
}

/// [`statement_any_clause`] with the statement node the clause belongs to,
/// for a predicate that must tell a FOREACH body ([`StmtRef::Body`]) apart
/// from an ordinary statement node.
pub(crate) fn statement_any_clause_node(
    stmt: &Statement,
    pred: impl Fn(StmtRef<'_>, &Clause) -> bool,
) -> Result<bool, EngineError> {
    statement_any_hit(
        stmt,
        |node| node.clauses().iter().any(|clause| pred(node, clause)),
        |_| false,
    )
}

/// Whether any expression of `stmt` — at any nesting depth — satisfies
/// `pred`. [`statement_any_clause`]'s expression half.
#[cfg(test)]
pub(crate) fn statement_any_expr(
    stmt: &Statement,
    pred: impl Fn(&Expr) -> bool,
) -> Result<bool, EngineError> {
    statement_any_hit(stmt, |_| false, pred)
}

/// The one early-exit existence scaffold the two halves above ride: walks
/// the statement tree and reports whether either probe fired — the
/// visited-flag mechanics (first hit wins; nothing walks past it) spelled
/// once instead of copied per half.
fn statement_any_hit(
    stmt: &Statement,
    on_statement: impl Fn(StmtRef<'_>) -> bool,
    on_expr: impl Fn(&Expr) -> bool,
) -> Result<bool, EngineError> {
    let found = std::cell::Cell::new(false);
    walk_statement_tree(
        stmt,
        &mut |node| {
            if !found.get() {
                found.set(on_statement(node));
            }
            Ok(())
        },
        &mut |_| Ok(()),
        &mut |expr| {
            if !found.get() {
                found.set(on_expr(expr));
            }
            Ok(())
        },
    )?;
    Ok(found.get())
}

// ---- ADR-0257 nesting-depth guard and whole-tree validation ----

use crate::ast::stmt_ref::StmtRef;
use crate::ast::tree::walk_statement_tree;
/// ADR-0257: maximum statement/structural nesting depth accepted at the
/// lowering boundary. Every nested statement counts one level: `CALL { }`
/// bodies, CIP-135 `WHEN`/`ELSE` bodies, FOREACH bodies,
/// `EXISTS`/`COUNT`/`COLLECT` subquery bodies, and each link of a UNION or
/// NEXT chain. Expression nesting counts one level per expression node
/// along a walk (including per-hop postfix forms: `.key` property links,
/// subscripts/slices, map projections), and the expression count is
/// *cumulative* across expression-embedded subquery statement boundaries
/// (see `crate::ast::tree::walk_statement_tree_at`), so composed nesting — statement
/// depth combined with per-statement expression chains — cannot multiply
/// past what one native stack can lower. The value is single-sourced from
/// the parser (`relate_parser::MAX_NESTING_DEPTH`), which enforces the
/// same cap for the expression nesting it counts but builds postfix chains
/// iteratively, so this guard is the only accounting those hops ever get;
/// it also covers the structural recursion the parser lets through (and
/// acts as a second, independent enforcement point), so an over-nested
/// query is a typed error instead of a stack-overflow abort in the
/// recursive lowering/validation walkers (LABS-70).
pub use crate::ast::MAX_NESTING_DEPTH;

/// Reject a statement tree whose structural nesting exceeds
/// [`MAX_NESTING_DEPTH`]. The check is structural in the walker core: the
/// statement cap fires in `crate::ast::tree::walk_statement_tree_at` (before the
/// statement visitor, so the walk early-exits at the first over-deep
/// statement, bounding its own recursion at the limit + 1) and the
/// expression cap in `crate::ast::tree::walk_expr_at`, with the cumulative entry-depth
/// semantics documented on `crate::ast::tree::walk_statement_tree_at` — so a plain
/// whole-tree walk with no-op visitors *is* the depth guard.
/// [`validate_statement_tree`] runs this pass first, before its
/// per-statement battery; this standalone entry point remains for callers
/// that want the depth guard only.
pub fn validate_nesting_depth(stmt: &Statement) -> Result<(), EngineError> {
    walk_statement_tree(stmt, &mut |_| Ok(()), &mut |_| Ok(()), &mut |_| Ok(()))
}

/// LABS-709: the clause-ordered dynamic-operand rule over bindings and
/// parameters ([`dynamic::validate_scoped_operands`]). The operand's own
/// text is already checked by the whole-tree walk inside
/// [`validate_statement_tree`]; this pass adds the operands whose value is
/// statically known only from the surrounding clause scope or from a bound
/// parameter — both constants at admission, which is why Neo4j rejects a bad
/// one even on a zero-row `MATCH`. Scope-sensitive, so it runs per top-level
/// statement body; nested `CALL { }` / `FOREACH` bodies are reached by its
/// own walk.
pub(crate) fn validate_scoped_dynamic_operands(
    stmt: &Statement,
    params: &std::collections::BTreeMap<String, relate_core::Value>,
) -> Result<(), EngineError> {
    dynamic::validate_scoped_operands(stmt, params)
}

/// The clause-ordered typed-builtin-argument rule over bindings and
/// parameters ([`static_args::validate_scoped_static_arguments`]). The
/// argument's own text is already checked by the battery's env-less pass
/// ([`validate_static_call_types`]); this pass adds the arguments whose
/// kind is statically known only from the surrounding clause scope or
/// from a bound parameter — both constants at admission, which is why
/// the reference engine rejects them during semantic analysis, whatever
/// the row count. Scope-sensitive, so it runs per top-level statement
/// body; nested `CALL { }` / `FOREACH` bodies are reached by its own
/// walk.
pub(crate) fn validate_static_argument_types(
    stmt: &Statement,
    params: &std::collections::BTreeMap<String, relate_core::Value>,
) -> Result<(), EngineError> {
    static_args::validate_scoped_static_arguments(stmt, params)
}

/// The clause-ordered boolean-position rule over the same bindings
/// ([`boolean_scope::validate_scoped_boolean_positions`]): the boolean
/// positions whose operand a binding decides — a variable projected from
/// a statically-known expression, an `UNWIND`/`FOR` element, a
/// pattern-bound entity, a subquery export — which the reference engine
/// types during semantic analysis whatever the row count, and the
/// battery's env-less pass could not reach. Reads only the statement
/// text and its plan-cache placeholders (never a caller's parameter
/// values), so a cached plan's verdicts cannot flip between executions.
/// Scope-sensitive, so it runs per top-level statement body; nested
/// `CALL { }` / `FOREACH` bodies are reached by its own walk.
pub(crate) fn validate_scoped_boolean_positions(
    stmt: &Statement,
    preview: relate_core::PreviewFeatures,
) -> Result<(), EngineError> {
    boolean_scope::validate_scoped_boolean_positions(stmt, preview)
}

// Float literal overflow (a numeric literal whose text parses to +-infinity,
// e.g. `1.34E999`) is rejected at parse time in
// `relate-parser::parser::parse_primary` — see the `TokenType::Float`
// arm there. It must happen at parse time rather than in a validator: once a
// numeric literal has been folded into `ExprKind::Literal(LiteralValue::Float(
// f64::INFINITY))`, it is indistinguishable from the legitimate CIP-55
// `Infinity`/`Inf`/`NaN` keyword literals, which also evaluate to an
// infinite/NaN `Float` and must NOT be rejected.

/// Parse `query` and run the expression-constraints pass — the one
/// spelling both the `expressions` and `delete` test batteries call (the
/// pass's Delete arm dispatches into the `delete` concern module's
/// policy). The identifier names its pass so a third concern battery
/// extracted later has an unambiguous entry; `scope`'s own local helper
/// keeps its name (different pass, different return type).
#[cfg(test)]
pub(crate) fn parse_and_validate_expression_constraints(query: &str) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).expect("parse");
    expressions::validate_expression_constraints(&stmt)
}

/// Parse `query` and run one clause-battery checker over its top-level
/// clauses — the shared scaffold of the clause-rule tests (index hints,
/// match shape, …), so each test module's `validate` helper is one line.
#[cfg(test)]
pub(crate) fn parse_and_validate(
    query: &str,
    check: impl Fn(&[relate_parser::Clause]) -> Result<(), EngineError>,
) -> Result<(), String> {
    let stmt = relate_parser::parse(query).map_err(|error| error.to_string())?;
    check(&stmt.clauses).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_test_support::run_with_big_stack;

    #[test]
    fn expression_chain_depth_is_counted_by_the_depth_guard() {
        // The parser's postfix loop counts no nesting depth for `.key`
        // property hops (or other per-hop forms), so the whole-tree walker
        // counts them instead: an over-cap chain is a typed depth error
        // from `validate_nesting_depth`, and a just-under-cap chain passes.
        // Big-stack threads as in the lower.rs ADR-0257 tests: even the
        // guard's own early-exit recursion (~500 levels) overflows the
        // default 2 MiB test-thread stack in debug builds.
        for (hops, want_err) in [(600usize, true), (499usize, false)] {
            run_with_big_stack(move || {
                let mut query = String::from("RETURN n");
                for _ in 0..hops {
                    query.push_str(".a");
                }
                let stmt = relate_parser::parse(&query).unwrap();
                let result = validate_nesting_depth(&stmt);
                if want_err {
                    let err = result.unwrap_err().to_string();
                    let expected = format!("maximum nesting depth of {MAX_NESTING_DEPTH} exceeded");
                    assert!(err.contains(&expected), "wrong error: {err}");
                } else {
                    result.unwrap();
                }
            });
        }
    }
}
