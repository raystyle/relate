//! The `CALL` call-site rules: where a procedure call is the standalone
//! form — the whole statement — and the rules every other position
//! follows. [`CallSite`] is the one position vocabulary, and
//! [`validate_call_sites`] the one rule set, read by the statement-tree
//! validator and the local-procedure resolver alike.

use relate_error::{EngineError, ErrorKind};
use relate_model::HasSpan;
use relate_parser::{Clause, Statement, YieldMode};

use crate::ast::collect::union_chain;

/// Where a clause list sits, as the call-site rules judge its procedure
/// calls (live 2026.10). Each rule is one method below, exhaustive over the
/// sites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallSite {
    /// The whole top-level statement: one query clause, no `UNION` arm and
    /// no `NEXT` part.
    Standalone,
    /// A query part: any other top-level part — a longer clause list, a
    /// `UNION` arm, a `NEXT` part — and every stage inside a nested block
    /// that feeds a `NEXT` ([`validate_statement_call_sites`] passes this
    /// site there, wherever the block itself sits).
    QueryPart,
    /// The final stage of a `CALL { … }` body or a `WHEN`/`ELSE` arm, and
    /// a `FOREACH` body's clause list (the local-callable resolver's site
    /// — the one walk that judges FOREACH bodies; a clause list has no
    /// stages of its own).
    Body,
    /// The final stage of an `EXISTS`/`COUNT`/`COLLECT { … }` body.
    Expression,
}

impl CallSite {
    /// The top-level statement's position: [`CallSite::Standalone`] when the
    /// whole query is one clause — a `CALL`, besides a leading `USE` — with
    /// no `UNION` arm and no `NEXT` part; a lone clause of any other kind
    /// (a `WHEN`, a `FOREACH`, a naked `CALL { … }`) is not the standalone
    /// call. Else [`CallSite::QueryPart`] for each of its parts. The front
    /// end's one spelling of the fact; the plan side's spelling over the
    /// lowered IR is `LogicalPlan::is_standalone_call_shape`.
    pub(crate) fn of_statement(stmt: &Statement) -> Self {
        if stmt.union.is_none()
            && stmt.next.is_none()
            && matches!(
                sole_query_clause(&stmt.clauses),
                Some(Clause::CallProcedure(_))
            )
        {
            CallSite::Standalone
        } else {
            CallSite::QueryPart
        }
    }

    /// A stage's site within a block sitting at `site`: the block's own
    /// site for its **final** stage, and [`CallSite::QueryPart`] for every
    /// stage that feeds a `NEXT` — the concluding leniency the body sites
    /// carry (42N71) belongs to a block's final stage only, wherever the
    /// block itself sits. The one stage-aware spelling, read by the
    /// statement walk ([`validate_statement_call_sites`]) and the
    /// local-callable resolver's own stage walk alike, so a local call and
    /// a registered call in the same written position can never diverge.
    pub(crate) fn of_stage(self, stmt: &Statement) -> Self {
        if stmt.next.is_some() {
            CallSite::QueryPart
        } else {
            self
        }
    }

    /// Whether this is the standalone call: the one site where a call may
    /// omit its parentheses (42N36 elsewhere), yield `YIELD *` (42I43
    /// elsewhere) and take its columns without a written `YIELD`, and the
    /// one site where it may not filter with `YIELD … WHERE`.
    pub(crate) fn is_standalone(self) -> bool {
        self == CallSite::Standalone
    }

    /// The concluding `CALL … YIELD` this site refuses, if any — the
    /// 42N71 rule. `None`: the clause list may conclude as it does (any
    /// last clause but a yielded call, or a yielded call the site
    /// allows); `Some`: the offending concluding call, for the caller's
    /// rejection. The standalone call may always conclude with its
    /// yielded call; a query part may never; a body's final stage may
    /// when its concluding call is lone and unfiltered; an expression
    /// body's final stage may, unless it concludes with a lone call that
    /// filters with `YIELD … WHERE`. A stage that feeds a `NEXT` —
    /// inside a nested body as at the top level — is a query part, so it
    /// refuses. The concluding call is found here, from the clause list
    /// itself — the one fact, and the one derivation the caller reads.
    fn refused_concluding_call(self, clauses: &[Clause]) -> Option<&Clause> {
        let clause @ Clause::CallProcedure(call) = clauses.last()? else {
            return None;
        };
        if !call.yields.present() {
            return None;
        }
        let lone = sole_query_clause(clauses).is_some();
        let filtered = call.where_expr.is_some();
        let refused = match self {
            CallSite::Standalone => false,
            CallSite::QueryPart => true,
            CallSite::Body => !(lone && !filtered),
            CallSite::Expression => lone && filtered,
        };
        refused.then_some(clause)
    }
}

/// The clause list's one query clause, when it is exactly one — a leading
/// `USE` routes the statement and does not count (`USE neo4j CALL
/// db.labels()`'s sole query clause is the call). The one predicate for
/// the "exactly one substantive clause" fact: the standalone-call shape
/// and the concluding leniency's `lone` test both read it (the parser's
/// `sole_conditional` is the same shape, for the conditional arm).
fn sole_query_clause(clauses: &[Clause]) -> Option<&Clause> {
    let mut query_clauses = clauses
        .iter()
        .filter(|clause| !matches!(clause, Clause::Use(_)));
    let sole = query_clauses.next()?;
    query_clauses.next().is_none().then_some(sole)
}

/// The call-site rules over one clause list at `site`, each asking the
/// site: the parentheses, the `YIELD … WHERE` filter (on a standalone call
/// that omits its parentheses, the parentheses error comes first), `YIELD
/// *`, and the concluding `CALL … YIELD`. The separate 42N25 rule (a
/// non-void in-query call must name its columns) needs the procedure
/// registry and lives in the facade's `validate_calls`.
pub(crate) fn validate_call_sites(clauses: &[Clause], site: CallSite) -> Result<(), EngineError> {
    for clause in clauses {
        let Clause::CallProcedure(cp) = clause else {
            continue;
        };
        let filtered = cp.where_expr.is_some();
        if !cp.explicit_args && (!site.is_standalone() || filtered) {
            return Err(EngineError::semantic(
                ErrorKind::UnexpectedSyntax,
                "InvalidArgumentPassingMode: a procedure call is missing parentheses".to_string(),
            )
            .located(clause.span()));
        }
        if filtered && site.is_standalone() {
            return Err(EngineError::semantic(
                ErrorKind::InvalidClauseComposition,
                "a standalone call cannot carry a WHERE clause".to_string(),
            )
            .located(clause.span()));
        }
        if cp.yields.mode() == YieldMode::Star && !site.is_standalone() {
            return Err(EngineError::semantic(
                ErrorKind::UnexpectedSyntax,
                "YIELD * is not allowed in in-query CALL".to_string(),
            )
            .located(clause.span()));
        }
    }
    if let Some(offending) = site.refused_concluding_call(clauses) {
        return Err(EngineError::semantic(
            ErrorKind::IncompleteQuery,
            format!(
                "incomplete query: a query cannot conclude with {} together with YIELD",
                offending.keyword()
            ),
        )
        .located(offending.span()));
    }
    Ok(())
}

/// The call-site rules over every part of a statement block at `site`: its
/// own clauses, its `UNION` arms and its `NEXT` parts (each with its own
/// arms). The top-level statement is judged at its
/// [`CallSite::of_statement`] position, a `CALL { … }` body or a
/// `WHEN`/`ELSE` arm at [`CallSite::Body`], an `EXISTS`/`COUNT`/`COLLECT`
/// body at [`CallSite::Expression`] — each at its **final** stage. Every
/// other stage of the block — one that feeds a `NEXT`, wherever the block
/// sits — is a query part: no site's concluding leniency applies to it
/// (42N71, live 2026.10).
pub(crate) fn validate_statement_call_sites(
    stmt: &Statement,
    site: CallSite,
) -> Result<(), EngineError> {
    std::iter::successors(Some(stmt), |stage| stage.next.as_deref()).try_for_each(|stage| {
        let stage_site = site.of_stage(stage);
        union_chain(stage).try_for_each(|part| validate_call_sites(&part.clauses, stage_site))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_call_with_where_renders_single_kind_prefix() {
        let stmt = relate_parser::parse("CALL db.labels() YIELD label WHERE label = 'A'").unwrap();
        let err = validate_call_sites(&stmt.clauses, CallSite::Standalone).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidClauseComposition);
        assert_eq!(
            err.to_string(),
            "InvalidClauseComposition: a standalone call cannot carry a WHERE clause"
        );
    }

    #[test]
    fn the_concluding_call_rejection_names_the_clause() {
        // The 42N71 rejection derives the offending clause's keyword from
        // the one parser table instead of hand-writing it.
        let stmt = relate_parser::parse("MATCH (n) CALL db.labels() YIELD label").unwrap();
        let err = validate_call_sites(&stmt.clauses, CallSite::QueryPart).unwrap_err();
        assert!(
            err.to_string().contains("cannot conclude with CALL"),
            "{err}"
        );
    }

    /// The shared scaffold of the position batteries: parse, run the
    /// statement-tree battery, require the needle.
    fn rejects(query: &str, needle: &str) {
        let stmt = relate_parser::parse(query).unwrap_or_else(|err| panic!("{query}: {err}"));
        let err = crate::validate::validate_statement_tree(&stmt)
            .unwrap_err()
            .to_string();
        assert!(err.contains(needle), "{query}: {err}");
    }

    /// The accept half of the scaffold: the tree battery passes.
    fn accepts(query: &str) {
        let stmt = relate_parser::parse(query).unwrap_or_else(|err| panic!("{query}: {err}"));
        crate::validate::validate_statement_tree(&stmt)
            .unwrap_or_else(|err| panic!("{query}: {err}"));
    }

    #[test]
    fn top_level_next_parts_and_union_arms_are_in_query_calls() {
        // Every part of a top-level NEXT chain -- the first included --
        // and every UNION arm is judged by the in-query call-site rules;
        // a leading USE does not count as a clause (live 2026.10).
        for (query, needle) in [
            (
                "MATCH (n) RETURN count(n) AS nodes NEXT CALL db.labels() YIELD label NEXT \
                 RETURN 1 AS done",
                "cannot conclude with CALL",
            ),
            (
                "MATCH (n) RETURN count(n) AS nodes NEXT CALL db.labels() YIELD label",
                "cannot conclude with CALL",
            ),
            (
                "CALL db.labels() YIELD label NEXT RETURN count(*) AS c",
                "cannot conclude with CALL",
            ),
            (
                "RETURN 1 AS a NEXT MATCH (n) CALL db.labels() YIELD label",
                "cannot conclude with CALL",
            ),
            (
                "RETURN 1 AS a NEXT CALL db.labels() YIELD label WHERE label = 'x'",
                "cannot conclude with CALL",
            ),
            ("RETURN 1 AS a NEXT CALL db.labels", "missing parentheses"),
            ("CALL db.labels NEXT RETURN 1 AS b", "missing parentheses"),
            (
                "RETURN 1 AS a NEXT CALL db.labels() YIELD * RETURN label",
                "YIELD * is not allowed",
            ),
            (
                "CALL db.labels() YIELD * RETURN label NEXT RETURN 1 AS b",
                "YIELD * is not allowed",
            ),
            (
                "RETURN 'a' AS label UNION CALL db.labels YIELD label RETURN label",
                "missing parentheses",
            ),
            (
                "CALL db.labels YIELD label RETURN label UNION RETURN 'a' AS label",
                "missing parentheses",
            ),
            (
                "CALL db.labels() YIELD * RETURN label UNION RETURN 'a' AS label",
                "YIELD * is not allowed",
            ),
        ] {
            rejects(query, needle);
        }
    }

    #[test]
    fn call_subquery_bodies_and_when_arms_follow_the_body_rules() {
        // A `CALL { … }` body is never the whole query, and a WHEN/ELSE
        // arm follows the same body rules, part by part: in-query
        // parentheses and `YIELD *`, and a concluding call that is lone
        // and unfiltered only.
        for (query, needle) in [
            (
                "CALL () { CALL db.labels() YIELD * } RETURN 1 AS z",
                "YIELD * is not allowed",
            ),
            (
                "CALL () { CALL db.labels() YIELD * RETURN label } RETURN label",
                "YIELD * is not allowed",
            ),
            (
                "CALL () { CALL db.labels YIELD label } RETURN 1 AS z",
                "missing parentheses",
            ),
            (
                "CALL () { CALL db.labels() YIELD label WHERE label = 'A' } RETURN 1 AS z",
                "cannot conclude with CALL",
            ),
            (
                "WHEN true THEN { MATCH (n) CALL db.labels() YIELD label }",
                "cannot conclude with CALL",
            ),
            (
                "WHEN true THEN { CALL db.labels YIELD label RETURN label }",
                "missing parentheses",
            ),
            (
                "WHEN true THEN { CALL db.labels() YIELD label WHERE label = 'A' }",
                "cannot conclude with CALL",
            ),
            (
                "WHEN true THEN { CALL db.labels() YIELD * RETURN label }",
                "YIELD * is not allowed",
            ),
            (
                "CALL () { WHEN true THEN { MATCH (n) CALL db.labels() YIELD label } } RETURN 1 AS z",
                "cannot conclude with CALL",
            ),
        ] {
            rejects(query, needle);
        }
    }

    #[test]
    fn expression_bodies_follow_the_expression_rules() {
        // An EXISTS/COUNT/COLLECT body: in-query, but its call may
        // conclude it unless it is a lone filtered one.
        for (query, needle) in [
            (
                "RETURN EXISTS { CALL db.labels YIELD label } AS e",
                "missing parentheses",
            ),
            (
                "RETURN EXISTS { CALL db.labels() YIELD label WHERE label = 'A' } AS e",
                "cannot conclude with CALL",
            ),
            (
                "RETURN COUNT { CALL db.labels() YIELD label WHERE label = 'A' } AS c",
                "cannot conclude with CALL",
            ),
            (
                "RETURN EXISTS { CALL db.labels() YIELD * } AS e",
                "YIELD * is not allowed",
            ),
        ] {
            rejects(query, needle);
        }
    }

    #[test]
    fn a_stage_feeding_a_next_is_a_query_part_wherever_it_sits() {
        // The concluding leniency of a body's final stage (a lone
        // unfiltered call may conclude it) does not reach a stage that
        // feeds a NEXT — inside a `CALL { … }` body, a WHEN arm or an
        // expression body, and for its UNION arms too (live 2026.10).
        for query in [
            "CALL () { CALL db.labels() YIELD label NEXT RETURN count(*) AS c } RETURN c",
            "CALL () { MATCH (n) CALL db.labels() YIELD label NEXT RETURN count(*) AS c } \
             RETURN c",
            "WHEN true THEN { CALL db.labels() YIELD label NEXT RETURN 1 AS a }",
            "RETURN EXISTS { CALL db.labels() YIELD label NEXT RETURN 1 AS a } AS e",
            "RETURN EXISTS { MATCH (n) CALL db.labels() YIELD label NEXT RETURN 1 AS a } AS e",
            "CALL () { CALL db.labels() YIELD label UNION CALL db.labels() YIELD label \
             NEXT RETURN count(*) AS c } RETURN c",
        ] {
            rejects(query, "cannot conclude with CALL");
        }
    }

    #[test]
    fn the_valid_call_positions_stay_valid() {
        // A part that concludes properly, the unchained standalone call,
        // and a NEXT chain inside a `CALL { … }` body -- whose FINAL
        // stage may still conclude with a lone `CALL … YIELD`, while its
        // feeding stages are rejected above. So do a body's UNION arms
        // at that final stage, and a void unit call (`db.awaitIndexes()`,
        // no YIELD) concluding any stage.
        for query in [
            "RETURN 1 AS a NEXT CALL db.labels() YIELD label RETURN label",
            "CALL db.labels() YIELD label RETURN label NEXT RETURN count(*) AS c",
            "CALL db.labels() YIELD label",
            "CALL db.labels() YIELD *",
            "USE neo4j CALL db.labels() YIELD label",
            "USE neo4j CALL db.labels() YIELD *",
            "USE neo4j CALL db.labels",
            "CALL () { RETURN 1 AS a NEXT CALL db.labels() YIELD label } RETURN 1 AS z",
            "CALL () { CALL db.labels() YIELD label WHERE label = 'A' RETURN label } RETURN label",
            "CALL () { CALL db.labels() YIELD label UNION CALL db.labels() YIELD label } \
             RETURN 1 AS z",
            "CALL () { CALL db.awaitIndexes() NEXT RETURN 1 AS a } RETURN 1 AS z",
            "CALL () { MATCH (n) CALL db.awaitIndexes() NEXT RETURN 1 AS a } RETURN 1 AS z",
            "WHEN true THEN { CALL db.labels() YIELD label }",
            "WHEN true THEN { RETURN 1 AS a NEXT CALL db.labels() YIELD label }",
            "RETURN EXISTS { CALL db.labels() YIELD label } AS e",
            "RETURN EXISTS { MATCH (n) CALL db.labels() YIELD label } AS e",
            "RETURN EXISTS { MATCH (n) CALL db.labels() YIELD label WHERE label = 'A' } AS e",
            "RETURN COUNT { MATCH (n) CALL db.labels() YIELD label } AS c",
            "RETURN COLLECT { CALL db.labels() YIELD label RETURN label } AS l",
        ] {
            accepts(query);
        }
    }
}
