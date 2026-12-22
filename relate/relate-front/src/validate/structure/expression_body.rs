//! The composition rules an `EXISTS { … }` / `COUNT { … }` body owns
//! beyond the clause battery, each decided by the body's own text (the
//! reference engine rejects them at semantic analysis):
//!
//! - COUNT's UNION-shape rules ([`validate_count_subquery_union_shapes`]);
//! - a body ending in a FINISH-equivalent query: a final `NEXT` stage, or
//!   a conditional arm, that concludes without `RETURN`. A lone stage
//!   concluding in a unit procedure call stays legal: that is the unit
//!   form, not a FINISH;
//! - a UNION whose RETURN-omitting arms disagree on concluding in a unit
//!   procedure call: the unit call's arm has no return columns, any other
//!   omitted arm the incompatible set.
//!
//! A literal `FINISH` clause stays the planner's subquery-expression
//! admission (`reject_subquery_expression_body`). A `COLLECT` body carries
//! none of these: every branch of it must `RETURN` (a parse rule).

use relate_error::{EngineError, ErrorKind};
use relate_parser::{sole_conditional, Clause, Statement};

use super::validate_count_subquery_union_shapes;
use crate::ast::collect::{is_updating_clause, union_chain};

/// The expression-subquery kind a body belongs to, among the two that
/// carry the rules.
#[derive(Clone, Copy)]
pub(crate) enum ExpressionBody {
    Exists,
    Count,
}

impl ExpressionBody {
    /// The kind's name in the reference engine's FINISH-ending rejection.
    fn subject(self) -> &'static str {
        match self {
            ExpressionBody::Exists => "An Exists Expression",
            ExpressionBody::Count => "A Count Expression",
        }
    }
}

/// Run the expression-body rules over `body` (see the module doc).
pub(crate) fn validate_expression_body(
    body: &Statement,
    kind: ExpressionBody,
) -> Result<(), EngineError> {
    if matches!(kind, ExpressionBody::Count) {
        validate_count_subquery_union_shapes(body)?;
    }
    // A writing body is the planner admission's write rejection, which the
    // reference engine reports ahead of the conclusion rules
    // (`EXISTS { MATCH (n) NEXT CREATE (:X) }`).
    if crate::validate::statement_any_clause(body, is_updating_clause)? {
        return Ok(());
    }
    if ends_with_finish(body) {
        return Err(EngineError::semantic(
            ErrorKind::InvalidClauseComposition,
            format!(
                "{} cannot contain a query ending with FINISH",
                kind.subject()
            ),
        ));
    }
    let mut arms = union_chain(body).map(|arm| concludes_in_unit_call(&arm.clauses));
    let first = arms.next().expect("a UNION chain starts with its head");
    if arms.any(|unit| unit != first) {
        return Err(EngineError::semantic(
            ErrorKind::DifferentColumnsInUnion,
            "All UNION subqueries must have the same return column names. \
             Use `AS` to ensure columns have the same name.",
        ));
    }
    Ok(())
}

/// Whether the body's final query ends with FINISH: its final `NEXT`
/// stage (when the body chains), or a conditional standing alone as a
/// stage's query, does not conclude with `RETURN` in some UNION arm. A
/// projecting `CALL { … }` or a `YIELD` call there is no `RETURN` either
/// (the reference engine rejects both).
fn ends_with_finish(body: &Statement) -> bool {
    let chained = body.next.is_some();
    union_chain(body.tail_stage()).any(|arm| {
        (chained || sole_conditional(&arm.clauses).is_some())
            && !concludes_with_return(&arm.clauses)
    })
}

/// Whether a clause list concludes with `RETURN`: its last clause, or —
/// for a sole conditional — every arm body's projecting stage, in every
/// UNION arm.
fn concludes_with_return(clauses: &[Clause]) -> bool {
    match sole_conditional(clauses) {
        Some(conditional) => conditional
            .branches
            .iter()
            .map(|branch| &branch.body)
            .chain(conditional.else_body.as_ref())
            .all(|body| {
                union_chain(body.projection_stage()).all(|arm| concludes_with_return(&arm.clauses))
            }),
        None => matches!(clauses.last(), Some(Clause::Return(_))),
    }
}

/// Whether a clause list concludes in a procedure call without `YIELD`:
/// the unit form (a non-void procedure there is the call-site rule's
/// missing-YIELD rejection).
fn concludes_in_unit_call(clauses: &[Clause]) -> bool {
    matches!(
        clauses.last(),
        Some(Clause::CallProcedure(call)) if !call.yields.present()
    )
}

#[cfg(test)]
mod tests {
    use crate::validate::parse_and_validate_tree;

    const FINISH_EXISTS: &str = "An Exists Expression cannot contain a query ending with FINISH";
    const FINISH_COUNT: &str = "A Count Expression cannot contain a query ending with FINISH";
    const UNION_COLUMNS: &str = "All UNION subqueries must have the same return column names";

    fn rejects(query: &str, expected: &str) {
        let error = parse_and_validate_tree(query).expect_err(query);
        assert!(error.contains(expected), "{query}: {error}");
    }

    fn admits(query: &str) {
        parse_and_validate_tree(query).unwrap_or_else(|error| panic!("{query}: {error}"));
    }

    #[test]
    fn a_conditional_arm_without_return_ends_with_finish() {
        rejects(
            "RETURN EXISTS { WHEN true THEN { CALL db.awaitIndexes() } } AS e",
            FINISH_EXISTS,
        );
        rejects(
            "RETURN COUNT { WHEN true THEN { CALL db.awaitIndexes() } } AS c",
            FINISH_COUNT,
        );
        rejects(
            "RETURN EXISTS { WHEN true THEN { MATCH (n) } } AS e",
            FINISH_EXISTS,
        );
    }

    #[test]
    fn a_final_next_stage_without_return_ends_with_finish() {
        rejects(
            "RETURN EXISTS { CALL db.awaitIndexes() NEXT CALL db.awaitIndexes() } AS e",
            FINISH_EXISTS,
        );
        rejects(
            "RETURN EXISTS { MATCH (n) CALL db.awaitIndexes() NEXT CALL db.awaitIndexes() } AS e",
            FINISH_EXISTS,
        );
        rejects(
            "RETURN COUNT { RETURN 1 AS a NEXT CALL db.awaitIndexes() } AS c",
            FINISH_COUNT,
        );
        rejects(
            "RETURN EXISTS { RETURN 1 AS a NEXT MATCH (n) } AS e",
            FINISH_EXISTS,
        );
    }

    #[test]
    fn returning_and_unit_conclusions_stay_legal() {
        admits("RETURN EXISTS { CALL db.awaitIndexes() } AS e");
        admits("RETURN EXISTS { MATCH (n) CALL db.awaitIndexes() } AS e");
        admits("RETURN COUNT { CALL db.awaitIndexes() } AS c");
        admits("RETURN EXISTS { CALL db.awaitIndexes() NEXT RETURN 1 AS a } AS e");
        admits("RETURN EXISTS { WHEN true THEN { RETURN 1 AS x } } AS e");
        admits(
            "RETURN EXISTS { WHEN true THEN { CALL db.awaitIndexes() } NEXT RETURN 1 AS a } AS e",
        );
        admits("RETURN EXISTS { MATCH (n) } AS e");
    }

    #[test]
    fn omitted_union_arms_must_agree_on_a_unit_conclusion() {
        rejects(
            "RETURN EXISTS { CALL db.awaitIndexes() UNION CALL db.labels() YIELD label } AS e",
            UNION_COLUMNS,
        );
        rejects(
            "RETURN EXISTS { CALL db.labels() YIELD label UNION CALL db.awaitIndexes() } AS e",
            UNION_COLUMNS,
        );
        rejects(
            "RETURN EXISTS { CALL db.awaitIndexes() UNION MATCH (n) } AS e",
            UNION_COLUMNS,
        );
        rejects(
            "RETURN COUNT { CALL db.awaitIndexes() UNION ALL CALL db.labels() YIELD label } AS c",
            UNION_COLUMNS,
        );
        admits("RETURN EXISTS { CALL db.awaitIndexes() UNION CALL db.awaitIndexes() } AS e");
        admits("RETURN EXISTS { MATCH (n) UNION CALL db.labels() YIELD label } AS e");
        admits(
            "RETURN EXISTS { CALL db.labels() YIELD label UNION CALL db.labels() YIELD label AS x } AS e",
        );
    }

    #[test]
    fn a_writing_body_is_left_to_the_write_rejection() {
        admits("RETURN EXISTS { MATCH (n) NEXT CREATE (:X) } AS e");
        admits("RETURN COUNT { MATCH (n) NEXT CREATE (:X) } AS c");
    }

    #[test]
    fn a_distinct_count_union_of_a_unit_and_a_yielding_arm_is_rejected() {
        // Rejected whichever rule answers first: the parse-time distinct
        // UNION screen or the unit-conclusion agreement.
        parse_and_validate_tree(
            "RETURN COUNT { CALL db.awaitIndexes() UNION CALL db.labels() YIELD label } AS c",
        )
        .expect_err("distinct COUNT union of a unit and a yielding arm");
    }
}
