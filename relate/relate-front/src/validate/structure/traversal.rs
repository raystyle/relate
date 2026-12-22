//! The traversal-depth admission limit (ADR-0466, ADR-0843): the clause-level
//! pattern lists and the expression-embedded patterns, split from
//! `structure/mod.rs` so each file stays under the code-shape size cap.

use relate_error::{EngineError, ErrorKind};
use relate_parser::{
    Clause, Expr, ExprKind, MatchMode, PathMode, PathSelector, PatternElement, PatternPath,
};

/// The traversal-depth admission limit (ADR-0466, ADR-0843): an explicit
/// variable-length hop bound (`*1..N`, `*..N`, `*N`, and a group quantifier
/// `{1,N}` on a quantified path pattern) on a general enumeration pattern may
/// not exceed `max_traversal_depth`. Rejecting excessive bounds at lowering
/// guards against accidental exponential traversal work and gives every
/// surface one typed error (Bolt SYNTAX_ERROR, HTTP 400/42N06).
///
/// Two shapes are exempt:
/// - **Unbounded upper bounds** (`max_hops == None`, `quantifier.max == None`):
///   the classic walk caps at `DEFAULT_MAX_HOPS` (32), and the explicit-stack
///   GPM walk machine is bounded by the live relationship count (ADR-0758).
/// - **Trail-or-stricter shortest-path selectors and functions** (`ANY
///   SHORTEST`, `ALL SHORTEST`, `SHORTEST k [GROUPS]`, `shortestPath()`,
///   `allShortestPaths()`) when neither `REPEATABLE ELEMENTS` nor explicit
///   `WALK` mode is active: these execute on the iterative BFS shortest-route
///   engine (ADR-0186, ADR-0843), bounded by the live relationship count.
///
/// Wired through [`crate::validate::validate_statement_tree`]'s per-statement
/// battery, so a bound hidden in a `CALL { }` body, a `WHEN`/`ELSE` body, a
/// FOREACH body, a `COUNT`/`COLLECT`/`EXISTS` subquery, or a UNION/NEXT arm
/// is checked too.
pub fn validate_traversal_bounds(
    clauses: &[Clause],
    max_traversal_depth: u32,
) -> Result<(), EngineError> {
    for clause in clauses {
        let Some(patterns) = crate::ast::collect::clause_patterns(clause) else {
            continue;
        };
        let context = match clause {
            Clause::Match(mc) => TraversalContext::Match(mc.match_mode),
            _ => TraversalContext::NonMatchClause,
        };
        for path in patterns {
            if is_shortest_path_exempt(path, context) {
                continue;
            }
            check_path_traversal_bounds(path, max_traversal_depth)?;
        }
    }
    Ok(())
}

/// The expression-embedded half of [`validate_traversal_bounds`]: pattern
/// predicates (`WHERE (a)-[*1..N]->(b)`) and pattern comprehensions carry a
/// [`PatternPath`] outside any clause pattern list. Expression-form
/// `shortestPath()` / `allShortestPaths()` are exempt unless explicit `WALK`
/// mode is specified (ADR-0843), sharing the one exemption predicate with
/// clause-level shortest-path selectors.
pub fn validate_expr_traversal_bounds(
    expr: &Expr,
    max_traversal_depth: u32,
) -> Result<(), EngineError> {
    let Some(path) = crate::ast::collect::pattern_of_expr(expr) else {
        return Ok(());
    };
    let context = if matches!(expr.kind, ExprKind::ShortestPath(_)) {
        TraversalContext::ShortestPathExpr
    } else {
        TraversalContext::PatternExpr
    };
    if is_shortest_path_exempt(path, context) {
        return Ok(());
    }
    check_path_traversal_bounds(path, max_traversal_depth)
}

#[derive(Clone, Copy)]
enum TraversalContext {
    Match(MatchMode),
    NonMatchClause,
    ShortestPathExpr,
    PatternExpr,
}

/// The one policy predicate for ADR-0843: whether `path` is a shortest-path
/// query under trail-or-stricter semantics (neither `REPEATABLE ELEMENTS`
/// match mode nor explicit `WALK` path mode), so it runs on the iterative BFS
/// shortest-route engine rather than general DFS enumeration.
fn is_shortest_path_exempt(path: &PatternPath, context: TraversalContext) -> bool {
    if matches!(path.mode, Some(PathMode::Walk)) {
        return false;
    }
    match context {
        TraversalContext::ShortestPathExpr => true,
        TraversalContext::Match(MatchMode::DifferentRelationships) => {
            path.is_shortest_path_function
                || matches!(
                    path.selector,
                    Some(
                        PathSelector::AnyShortest
                            | PathSelector::AllShortest
                            | PathSelector::Shortest { .. }
                    )
                )
        }
        TraversalContext::Match(MatchMode::RepeatableElements)
        | TraversalContext::NonMatchClause
        | TraversalContext::PatternExpr => false,
    }
}

fn check_path_traversal_bounds(
    path: &PatternPath,
    max_traversal_depth: u32,
) -> Result<(), EngineError> {
    for element in &path.elements {
        check_element_traversal_bounds(element, max_traversal_depth)?;
    }
    Ok(())
}

fn check_element_traversal_bounds(
    element: &PatternElement,
    max_traversal_depth: u32,
) -> Result<u32, EngineError> {
    match element {
        PatternElement::Node(_) => Ok(0),
        PatternElement::Relationship(rp) => {
            if let Some(max_hops) = rp.length.max() {
                check_hop_bound(max_hops, max_traversal_depth)?;
                Ok(max_hops)
            } else {
                Ok(1)
            }
        }
        PatternElement::Quantified(qpp) => {
            // A quantified group's own elements can nest further groups; sum
            // the body's max hop contribution before applying this group's
            // repetition multiplier.
            let mut body_hops: u32 = 0;
            for inner in &qpp.elements {
                let inner_hops = check_element_traversal_bounds(inner, max_traversal_depth)?;
                body_hops = body_hops.saturating_add(inner_hops);
            }
            if let Some(max) = qpp.quantifier.max {
                let effective = max.saturating_mul(body_hops.max(1));
                check_hop_bound(effective, max_traversal_depth)?;
                Ok(effective)
            } else {
                Ok(body_hops)
            }
        }
    }
}

fn check_hop_bound(bound: u32, max_traversal_depth: u32) -> Result<(), EngineError> {
    if bound > max_traversal_depth {
        return Err(EngineError::semantic(
            ErrorKind::TraversalDepthExceeded,
            relate_core::traversal_depth_exceeded_message(bound, max_traversal_depth),
        ));
    }
    Ok(())
}
