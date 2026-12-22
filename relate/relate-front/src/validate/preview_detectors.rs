//! The front's inline AST detectors for the ADR-0371 preview gates: the
//! predicates `preview_gate::scan_detected_gates` dispatches to, one per detector
//! site. (The float16 and graph-type gates keep their own submodules.)

use relate_parser::{Clause, Expr, ExprKind, SearchSpec};

use crate::ast::stmt_ref::StmtRef;

/// Whether one clause names a CIP-278 `COMBINE` source (a MATCH search clause).
pub(crate) fn clause_uses_hybrid_search(clause: &Clause) -> bool {
    matches!(
        clause,
        Clause::Match(match_clause)
            if match_clause
                .search
                .as_ref()
                .is_some_and(|search| matches!(search.spec, SearchSpec::Combine(_)))
    )
}

/// Whether one expression uses the `PATH [ ... ]` constructor.
pub(crate) fn expr_uses_path_construction(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::PathConstruct(_))
}

/// Whether one statement node carries a GQL `VALUE` definition.
pub(crate) fn node_uses_gql_value(node: StmtRef<'_>) -> bool {
    node.has_value_defs()
}

/// Whether one statement node's clauses write `SIMPLE` path mode on any path pattern.
pub(crate) fn node_uses_simple_path_mode(node: StmtRef<'_>) -> bool {
    node.clauses()
        .iter()
        .filter_map(crate::ast::collect::clause_patterns)
        .flatten()
        .any(|p| p.mode == Some(relate_parser::PathMode::Simple))
}

/// Whether one expression writes `SIMPLE` path mode on any embedded path pattern.
pub(crate) fn expr_uses_simple_path_mode(expr: &Expr) -> bool {
    crate::ast::collect::pattern_of_expr(expr)
        .is_some_and(|p| p.mode == Some(relate_parser::PathMode::Simple))
}
