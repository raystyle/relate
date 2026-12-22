//! Interpolated string literals (`s'...{expr}...'`), including the empty
//! literal and its unaliased column name.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{assert_rejected, column_strings, row, run, scalar, text};

const EMPTY_INTERP_SPELLINGS: [&str; 4] = ["s\"\"", "s''", "S\"\"", "S''"];

#[test]
fn string_interpolation_renders_embeds_and_literal_text() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN s'x{2+3}y' AS r", "x5y"),
        ("RETURN S'{7}' AS r", "7"),
        ("WITH 6 AS n RETURN s'{n}' AS r", "6"),
        (r"RETURN s'{1}\}' AS r", "1}"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
    assert_eq!(scalar(&mut c, "RETURN s'p{null}q' AS r"), Value::Null);
    assert_rejected(&mut c, "RETURN s'{[3, 4]}' AS r", "");
    assert_rejected(&mut c, "RETURN s'{ {k: 1} }' AS r", "");
}

// An escaped backslash immediately before an embed is a backslash followed
// by the embed, not an escaped literal brace; `\{` is a literal brace.
#[test]
fn string_interpolation_escapes() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN s' \\{w\\} {2}' AS r", " {w} 2"),
        (r"RETURN s'\\{3}' AS r", "\\3"),
        (r"RETURN s'\{2\}' AS r", "{2}"),
        (r"RETURN s'm\\n{4}' AS r", "m\\n4"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

// An unescaped `}` outside an embed is a syntax error.
#[test]
fn string_interpolation_refuses_an_unmatched_brace() {
    let mut c = connection();
    for query in [r#"RETURN s"{1}}" AS r"#, "RETURN s'}' AS r"] {
        assert_rejected(&mut c, query, "unmatched }");
    }
}

// Escapes inside `{...}` reach the embed's re-parse verbatim, and a
// backtick-quoted identifier inside an embed is inert.
#[test]
fn string_interpolation_embed_is_a_full_expression() {
    let mut c = connection();
    for (query, expected) in [
        (r"RETURN s'{coalesce('p\'q','r')}' AS r", "p'q"),
        (r"RETURN coalesce('p\'q','r') AS r", "p'q"),
        (r"RETURN s'{coalesce('u\{v','w')}' AS r", r"u\{v"),
        ("WITH 5 AS `k}m` RETURN s'{`k}m`}' AS r", "5"),
        ("WITH 'z' AS `v'w` RETURN s'{`v'w`}' AS r", "z"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

// Walker regression guard: the compile-time aggregation passes must see
// inside an embed. `n` is carried by the WITH so the undefined-variable
// check does not answer first.
#[test]
fn string_interpolation_embeds_reach_the_compile_time_checks() {
    let mut c = connection();
    assert_rejected(
        &mut c,
        "CREATE (n) WITH collect(n.name) AS c, n RETURN count(s'{collect(n)}') AS r",
        "NestedAggregation",
    );
    assert_rejected(
        &mut c,
        "UNWIND [1] AS x RETURN count(s'{rand()}') AS r",
        "NonConstantExpression",
    );
}

#[test]
fn empty_string_interpolation_is_empty_string() {
    let mut c = connection();

    for literal in EMPTY_INTERP_SPELLINGS {
        assert_eq!(text(&mut c, &format!("RETURN {literal} AS r")), "");
    }
    assert_eq!(text(&mut c, "RETURN s'' + 'x' AS r"), "x");
    assert_eq!(
        column_strings(&mut c, "UNWIND [1, 2] AS i RETURN s'' AS r"),
        ["", ""]
    );
    assert_eq!(
        row(&mut c, "RETURN s'' AS r, count(s'') AS n"),
        [Value::String("".into()), Value::Int(1)]
    );
}

#[test]
fn empty_string_interpolation_keeps_its_unaliased_column_name() {
    let mut c = connection();
    for literal in EMPTY_INTERP_SPELLINGS {
        let r = run(&mut c, &format!("RETURN {literal}"));
        assert_eq!(r.header.columns, [literal]);
        assert_eq!(r.rows, vec![vec![Value::String("".into())]]);
    }
}
