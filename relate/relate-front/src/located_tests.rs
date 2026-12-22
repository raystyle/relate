//! ADR-0800: a statically rejected operand reaches the caller as a
//! `Located` error whose span is exactly the offending source text, and
//! whose rendered message is the unlocated one, byte for byte.

use crate::parse_and_lower;

/// The source text a rejected statement's error points at.
fn located_text(src: &str) -> String {
    let Err(err) = parse_and_lower(src) else {
        panic!("`{src}` must be rejected");
    };
    let span = err
        .span()
        .unwrap_or_else(|| panic!("`{src}` must carry a span, got {err:?}"));
    // Display is the inner error's, whatever the span.
    assert_eq!(err.to_string(), err.unlocated().to_string());
    src[span.start() as usize..span.end() as usize].to_string()
}

#[test]
fn a_non_string_regex_operand_points_at_the_operand() {
    assert_eq!(located_text("MATCH (a) WHERE a.age =~ 13 RETURN a"), "13");
}

#[test]
fn a_non_boolean_operand_points_at_the_operand() {
    assert_eq!(located_text("RETURN 1 AND 2"), "1");
    assert_eq!(located_text("MATCH (a) WHERE a.x AND 1 RETURN a"), "1");
}

#[test]
fn a_concatenation_operand_points_at_the_operand_across_lines() {
    assert_eq!(located_text("RETURN 'a'\n  || 1"), "1");
}

#[test]
fn a_multibyte_prefix_does_not_shift_the_span() {
    let src = "RETURN 'é' || 2";
    assert_eq!(located_text(src), "2");
    let err = parse_and_lower(src).err().unwrap();
    // The column counts characters, not bytes.
    assert_eq!(err.span().unwrap().line_col(src), Some((1, 15)));
}

#[test]
fn an_unpositioned_error_stays_unlocated() {
    let err = parse_and_lower("CREATE DATABASE foo").err().unwrap();
    assert_eq!(err.span(), None);
}

#[test]
fn an_inlined_local_function_body_points_into_its_definition() {
    // `DEFINE` is part of the same statement text, so the definition's own
    // spans are valid positions in it: the rejected operand is located
    // where it is written, in the body.
    assert_eq!(
        located_text("DEFINE FUNCTION f(x) = x =~ 13 RETURN f('a')"),
        "13"
    );
}

#[test]
fn a_value_definition_operand_points_at_the_operand() {
    // A GQL `VALUE` binding's expression is checked by the same static
    // gates the clause walk runs, so its rejection carries the same
    // located contract (ADR-0800): the span is the offending operand,
    // here the `1` of a string||integer concatenation.
    let enabled = relate_core::PreviewFeatures::parse("gql-value").features();
    let src = "VALUE x = 'a' || 1 RETURN x";
    let err = match crate::parse_and_lower_statement_with_preview(src, enabled) {
        Ok(_) => panic!("`{src}` must be rejected"),
        Err(err) => err,
    };
    let span = err
        .span()
        .unwrap_or_else(|| panic!("`{src}` must carry a span, got {err:?}"));
    assert_eq!(err.to_string(), err.unlocated().to_string());
    assert_eq!(&src[span.start() as usize..span.end() as usize], "1");
}

#[test]
fn a_parse_error_points_at_the_token_the_parser_stopped_at() {
    assert_eq!(located_text("MATCH (n RETURN n"), "RETURN");
    assert_eq!(located_text("MATCH (n)\nRETURN n,\n  RETRN 2"), "2");
}

#[test]
fn an_end_of_input_parse_error_is_the_empty_range_past_the_last_token() {
    for src in ["MATCH (n) RETURN", "RETURN 1,\n  2 +"] {
        let err = parse_and_lower(src).unwrap_err();
        let span = err.span().expect("a span");
        assert_eq!(
            (span.start() as usize, span.end() as usize),
            (src.len(), src.len())
        );
        assert!(!err.to_string().contains("line 0"), "{err}");
    }
}
