// ADR-0191: the tail of the binding group's lookahead pins (split from
// `keyword_variables` to keep that file under the size cap): a failed
// `=`-probe leaves no clause flags behind, a keyword path variable after a
// mode prefix stays rejected, and the spaced left head composes with a
// `WHERE`-named variable.

use super::keyword_variables::{first_node, second_rel};
use super::*;
use relate_names::SmallName;

/// A speculative `=`-probe that does not commit (the pattern parses but no
/// `|`/`WHERE` follows, so the list-literal reading wins) must leave no
/// parser state behind: the clause-level `label_saw_*`/`quantifier_saw_*`
/// flags it set while reading the pattern are restored
/// (`restore_pattern_side_effect_flags`). If they leaked, the clause-end
/// mixing checks in `parse_clause_at_current_depth` would fire on a later
/// label expression in the same clause. The colon-predicate fallback
/// (`true = (n:A|B)` read as `true = (n : A|B)`) sets none of those flags
/// itself, so a clean parse proves the probe was rolled back.
#[test]
fn test_failed_pattern_probe_leaves_no_clause_flags_behind() {
    // The probe reads `(n:A|B)` as a node pattern with a GQL `|` label
    // expression (setting `label_saw_gql_symbol`) before the missing `|`
    // sends it back; the second item's legacy `:A:B` colon-conjunction must
    // not then trip the InvalidLabelExpression mixing check.
    let stmt = parse_ok("RETURN [true = (n:A|B)], [q = (m:A:B)-->() | q] AS r");
    match &return_expr(&stmt).kind {
        ExprKind::List(items) => {
            assert_eq!(items.len(), 1, "{items:?}");
            assert!(
                matches!(&items[0].kind, ExprKind::Comparison(_)),
                "{items:?}"
            );
        }
        other => panic!("expected a list literal, got {other:?}"),
    }

    // Same rollback for `(n IS A)`, whose probe sets
    // `label_saw_is_introducer` (the expression-level `IS` fallback does
    // not): a leak would trip MixedIsAndColonConjunction on the `:A:B`.
    assert!(
        matches!(
            return_expr(&parse_ok(
                "RETURN [true = (n IS A)], [q = (m:A:B)-->() | q] AS r"
            )),
            Expr {
                kind: ExprKind::List(_),
                ..
            }
        ),
        "expected a list literal"
    );

    // The commit path is not over-restored either: two comprehensions that
    // really parse in one clause still apply their quantifier flags, so the
    // legacy `[*1..2]` and the GPM `->+` mix is rejected.
    assert!(parse("RETURN [p = (a)-->+(b) | a], [q = (c)-[*1..2]->(d) | c] AS r").is_err());
}

/// ADR-0191 widened the named-path readers, so the CIP-51 "the path
/// variable declaration must precede the mode/selector prefix" check must
/// reject a keyword path variable after a mode prefix exactly like an
/// identifier one.
#[test]
fn test_keyword_path_variable_after_mode_prefix_still_rejected() {
    assert!(parse("MATCH WALK p = ()-->() RETURN p").is_err());
    assert!(parse("MATCH WALK WHERE = ()-->() RETURN `WHERE`").is_err());
}

/// The spaced left head composes with a `WHERE`-named variable: the
/// variable reading is decided inside the element (`(WHERE)` closes
/// before the head), so `MATCH (WHERE) < - [:R] - (b)` binds `WHERE` as
/// the node variable and reads the relationship as incoming — the same
/// reading live Neo4j 2026.10 gives it. The spaced head never reaches the
/// WHERE lookahead itself (see `peek_pattern_name_is_variable`); the
/// Unicode left-head spellings compose the same way — the
/// `oC_LeftArrowHead` character, and the ASCII `<` spaced from a
/// `oC_Dash` head dash.
#[test]
fn spaced_left_head_composes_with_a_where_named_variable() {
    for (q, want) in [
        ("MATCH (WHERE) < - [:R] - (b) RETURN b", Direction::Left),
        ("MATCH (WHERE) ⟨ – [:R] - (b) RETURN b", Direction::Left),
        ("MATCH (WHERE) < – [:R] – (b) RETURN b", Direction::Left),
        ("MATCH (WHERE) ⟨–[r]–(b) RETURN b", Direction::Left),
    ] {
        let stmt = parse_ok(q);
        assert_eq!(
            first_node(&stmt).variable.as_ref(),
            Some(&SmallName::from_name("WHERE")),
            "{q}"
        );
        assert_eq!(second_rel(&stmt).direction, want, "{q}");
    }
}
