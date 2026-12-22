//! A parameter as a variable-length hop bound (ADR-0869): the parser
//! resolves it from the statement's bound parameters, under the
//! `varlen-param-bounds` opt-in only.

use crate::lexer::ParseOptions;
use crate::parser::{parse_with_hop_args, parse_with_options, HopArg, ParsedStatement};
use crate::{Clause, PatternElement, Statement};

/// The opt-in open, every other gate closed.
fn on() -> ParseOptions {
    ParseOptions {
        varlen_param_bounds: true,
        ..ParseOptions::default()
    }
}

fn bounds(stmt: &Statement) -> (Option<u32>, Option<u32>) {
    let Clause::Match(clause) = &stmt.clauses[0] else {
        panic!("expected MATCH");
    };
    let rel = clause.pattern[0]
        .elements
        .iter()
        .find_map(|e| match e {
            PatternElement::Relationship(rel) => Some(rel),
            _ => None,
        })
        .expect("a relationship");
    (rel.length.min(), rel.length.max())
}

fn parse(src: &str, n: HopArg) -> Result<ParsedStatement, crate::ParseError> {
    parse_with_hop_args(src, on(), &|name| match name {
        "n" | "hi" => n.clone(),
        "lo" => HopArg::Int(2),
        _ => HopArg::Unbound,
    })
}

#[test]
fn a_parameter_bound_parses_to_the_literal_spellings_tree() {
    for (parameter, literal) in [
        (
            "MATCH (a)-[:R*1..$n]->(b) RETURN b",
            "MATCH (a)-[:R*1..3]->(b) RETURN b",
        ),
        (
            "MATCH (a)-[:R*$n]->(b) RETURN b",
            "MATCH (a)-[:R*3]->(b) RETURN b",
        ),
        (
            "MATCH (a)-[:R*$n..]->(b) RETURN b",
            "MATCH (a)-[:R*3..]->(b) RETURN b",
        ),
        (
            "MATCH (a)-[:R*..$n]->(b) RETURN b",
            "MATCH (a)-[:R*..3]->(b) RETURN b",
        ),
        (
            "MATCH (a)-[:R*$lo..$hi]->(b) RETURN b",
            "MATCH (a)-[:R*2..3]->(b) RETURN b",
        ),
    ] {
        let ParsedStatement {
            statement: stmt,
            hop_param_bounds,
        } = parse(parameter, HopArg::Int(3)).expect(parameter);
        assert!(!hop_param_bounds.is_empty(), "{parameter}");
        let literal_stmt = parse_with_options(literal, on()).expect(literal);
        assert_eq!(bounds(&stmt), bounds(&literal_stmt), "{parameter}");
    }
}

#[test]
fn a_literal_bound_reports_no_parameter_use() {
    let bounds = parse("MATCH (a)-[:R*1..3]->(b) RETURN b", HopArg::Int(3))
        .unwrap()
        .hop_param_bounds;
    assert!(bounds.is_empty());
}

#[test]
fn an_unusable_value_is_refused_with_its_class() {
    for (arg, detail) in [
        (HopArg::Unbound, "ParameterMissing"),
        (HopArg::Null, "InvalidArgumentType"),
        (HopArg::NotInteger("FLOAT".into()), "InvalidArgumentType"),
        (HopArg::Int(-1), "NegativeIntegerArgument"),
        (HopArg::Int(i64::from(u32::MAX) + 1), "IntegerOverflow"),
    ] {
        let error = parse("MATCH (a)-[:R*1..$n]->(b) RETURN b", arg.clone()).unwrap_err();
        assert_eq!(error.detail, Some(detail), "{arg:?}: {error}");
    }
}

#[test]
fn without_bound_parameters_a_parameter_bound_cannot_resolve() {
    let error = crate::parse_with_options("MATCH (a)-[:R*1..$n]->(b) RETURN b", on()).unwrap_err();
    assert_eq!(error.detail, Some("ParameterMissing"));
}

#[test]
fn the_opt_in_off_keeps_the_floor_reading() {
    // Off, `$n` after `..` is the element's property-map parameter, which
    // the front refuses; the parser itself neither resolves nor rejects it.
    let ParsedStatement {
        statement: stmt,
        hop_param_bounds,
    } = parse_with_hop_args(
        "MATCH (a)-[:R*1..$n]->(b) RETURN b",
        ParseOptions::default(),
        &|_| HopArg::Int(3),
    )
    .unwrap();
    assert!(hop_param_bounds.is_empty());
    assert_eq!(bounds(&stmt), (Some(1), None));
}
