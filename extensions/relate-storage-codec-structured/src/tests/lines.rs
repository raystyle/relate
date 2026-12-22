//! The lines view: a template splits each line into cells, `skip` and
//! blank lines are no rows, lines the template does not fit stay out.

use relate_core::glob::TextGlob;

use super::fixtures::{env_and_owners, ENV, OWNERS};
use super::*;
use crate::lines::{parse_template, unify};

#[test]
fn env_and_codeowners_lines_are_rows() {
    let graph = decode(
        &[file(".env", ENV), file("CODEOWNERS", OWNERS)],
        &env_and_owners(),
    );
    assert_eq!(graph.nodes.len(), 4);
    assert_eq!(
        node(&graph, ".env#DB_URL"),
        &props(&[("name", str("DB_URL")), ("value", str("postgres://x?a=b"))])
    );
    assert_eq!(
        node(&graph, ".env#EMPTY"),
        &props(&[("name", str("EMPTY"))])
    );
    assert_eq!(
        node(&graph, "CODEOWNERS#*.rs"),
        &props(&[
            ("pattern", str("*.rs")),
            ("owners", str("@rust-team @core"))
        ])
    );
    assert!(graph.nodes.iter().any(|n| n.key == "CODEOWNERS#/docs/"));
}

#[test]
fn line_spans_and_hole_spans_point_into_the_text() {
    let text = "# c\nA=1\r\nB=two=2";
    let template = parse_template("{key}={value}").unwrap();
    let skip = TextGlob::compile("#*");
    let lines = crate::lines::scan(text, &template, Some(&skip));
    let spans: Vec<(&str, Vec<&str>)> = lines
        .iter()
        .map(|l| {
            (
                &text[l.span.clone()],
                l.holes.iter().map(|h| &text[h.clone()]).collect(),
            )
        })
        .collect();
    assert_eq!(
        spans,
        [("A=1", vec!["A", "1"]), ("B=two=2", vec!["B", "two=2"])]
    );
}

#[test]
fn templates_unify_by_shortest_runs() {
    let t = parse_template("{{{a}}}: {b} ({c})").unwrap();
    let text = "{x}: y z (w)";
    let ranges = unify(&t, text).unwrap();
    let values: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
    assert_eq!(values, ["x", "y z", "w"]);
    assert!(unify(&t, "{x}: y").is_none());
    assert!(parse_template("{a").is_err());
    assert!(parse_template("a}").is_err());
    assert!(parse_template("{}").is_err());
}

#[test]
fn a_lines_template_must_be_invertible_and_cover_its_columns() {
    let files = [file(".env", "A=1\n")];
    let cases: Vec<(Value, &str)> = vec![
        (
            json!("{key}{value}"),
            "two placeholders with no text between them",
        ),
        (
            json!("{key}={nope}"),
            "the template places 'nope', which is no column",
        ),
        (json!("{key}"), "column 'value' has no template placeholder"),
        (json!("{key}={key}"), "places column 'key' twice"),
        (json!("plain"), "has no placeholder"),
    ];
    for (template, needle) in cases {
        let mut mapped = env_and_owners();
        mapped.0["extensions"]["data_source_tables"]["env"]["custom"]["relate"]["template"] =
            template;
        refused(decode_files(&files, Some(&mapped)), needle);
    }
    let mut mapped = env_and_owners();
    mapped.0["extensions"]["data_source_tables"]["env"]["custom"]["relate"]
        .as_object_mut()
        .unwrap()
        .remove("format");
    refused(
        decode_files(&files, Some(&mapped)),
        "files '.env' name no csv, json or yaml extension; set custom.relate.format",
    );
}
