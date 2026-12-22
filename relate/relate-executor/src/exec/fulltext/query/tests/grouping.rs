//! Parser unit tests for grouping parentheses, field groups, group boosts,
//! `+`/`-`/`!` clause modifiers, nesting/group caps, and strict syntax
//! rejections (ADR-0927).

use relate_core::Error;

use super::super::super::Analyzer;
use super::super::parser::{MAX_GROUP_DEPTH, MAX_QUERY_CLAUSES};
use super::super::{parse, Occur};
use super::{
    assert_syntax_error, assert_syntax_error_with, clauses, edits, leaf, parse_std, phrase,
    subgroup, term_of, wildcard,
};

#[test]
fn syntax_errors_name_the_offending_character() {
    for (query, offending) in [
        ("GPT-4: overview", ':'),
        (":overview", ':'),
        ("a:b:c", ':'),
        ("title::alpha", ':'),
        (":(alpha)", ':'),
        ("a:b:(alpha)", ':'),
        ("title:[b TO c]", '['),
        ("title:{a TO b}", '{'),
        ("/gam.*/", '/'),
        ("title:/gam.*/", '/'),
        (r"/re/\*", '/'),
        ("title:+alpha", '+'),
        ("title:-alpha", '-'),
        ("title:!alpha", '!'),
        ("+", '+'),
        ("-", '-'),
        ("!", '!'),
        ("++alpha", '+'),
        ("--alpha", '-'),
        ("!!alpha", '!'),
        ("(alpha", '('),
        ("alpha)", ')'),
        ("(alpha)~1", '~'),
        ("(alpha)^x", '^'),
        ("~1", '~'),
        ("^2", '^'),
        ("lamp~1.5", '~'),
        ("lamp^x", '^'),
        (r#""alpha beta"~2"#, '~'),
        ("lamp\\", '\\'),
        ("lamp \"open", '"'),
    ] {
        let msg = parse(query, Analyzer::Standard)
            .expect_err(query)
            .to_string();
        assert!(msg.contains(&format!("`{offending}`")), "{query}: {msg}");
    }
}

#[test]
fn malformed_suffixes_are_typed_syntax_errors() {
    for query in [
        "lamp^x",
        "lamp^",
        "lamp^-1",
        "lamp~1.5",
        "lamp^2~1",
        "lamp^2x",
        "~1",
        "^2",
        "title:~1",
        "AND ~1",
        "(lamp)^x",
        "(lamp)^",
        "(lamp)^-1",
        "(lamp)^2x",
        "(lamp)^2~1",
        "(lamp) ^2 ^3",
        "(lamp)~1",
        "(lamp)~",
        "(lamp) ~1",
        "+~1",
    ] {
        assert_syntax_error(query);
    }
}

#[test]
fn a_stop_word_is_still_a_term_on_the_left_of_an_operator() {
    // The english analyzer emits no clause for a stop word, but the word
    // is still a term: `the AND lamp` and `(the) AND lamp` are well-formed;
    // a leading `AND` is not (REL8-2031 review).
    assert!(parse("the AND lamp", Analyzer::English).is_ok());
    assert!(parse("(the) AND lamp", Analyzer::English).is_ok());
    assert!(parse("(the)", Analyzer::English)
        .expect("(the)")
        .clauses
        .is_empty());
    assert_syntax_error_with("AND the", Analyzer::English);
    assert_syntax_error_with("(AND the)", Analyzer::English);
}

#[test]
fn unsupported_lucene_syntax_is_a_typed_syntax_error() {
    // Every construct the parser does not implement is rejected, never
    // read as a flat OR of the words inside it (issue 43).
    for query in [
        "title:[b TO c]",
        "title:{alpha TO carrot}",
        "/gam.*/",
        "title:/gam.*/",
        r"/re/\*",
        r#"/title:"alpha""#,
        "title:(alpha OR /re/)",
        "title:+alpha",
        "title:-alpha",
        "title:!alpha",
        "title:+(alpha)",
        "\"alpha beta\"~2",
        "\"\"",
        "()",
        "(   )",
        "(( ))",
        "title:()",
        "(alpha",
        "alpha)",
        "((alpha)",
        "(alpha))",
        ":alpha",
        ":(alpha)",
        "title:",
        "title: (alpha)",
        "a:b:c",
        "title::alpha",
        "a:b:(alpha)",
        "x~+",
        "x~++beta",
        "x~/re/",
    ] {
        assert_syntax_error(query);
    }
}

#[test]
fn malformed_operator_and_empty_query_are_typed_syntax_errors() {
    for query in [
        "",
        "   ",
        "alpha AND",
        "alpha OR",
        "alpha NOT",
        "alpha +",
        "alpha -",
        "alpha !",
        "+",
        "-",
        "!",
        "(+)",
        "(-)",
        "(!)",
        "(NOT)",
        "(alpha AND)",
        "(AND alpha)",
        "alpha OR OR gamma",
        "alpha AND AND beta",
        "alpha NOT NOT beta",
        "alpha ++beta",
        "alpha --beta",
        "alpha +-beta",
        "alpha -+beta",
        "alpha !!beta",
        "alpha NOT -beta",
        "alpha -NOT beta",
        "+ AND beta",
        "NOT AND beta",
        "AND alpha",
        "OR alpha",
    ] {
        assert_syntax_error(query);
    }
    // `NOT` and `+`/`-`/`!` lead, follow `AND`/`OR`, and juxtapose cleanly.
    for query in [
        "NOT alpha",
        "+alpha",
        "-alpha",
        "!alpha",
        "alpha AND NOT beta",
        "alpha AND -beta",
        "alpha AND !beta",
        "alpha AND +beta",
        "alpha OR NOT beta",
        "alpha OR -beta",
        "alpha OR +beta",
        "alpha beta",
    ] {
        assert!(parse(query, Analyzer::Standard).is_ok(), "{query}");
    }
}

#[test]
fn clause_modifiers_apply_to_terms_phrases_fields_wildcards_fuzzy_and_groups() {
    let parsed = clauses("+alpha -beta !gamma");
    assert_eq!(
        parsed
            .iter()
            .map(|(o, l)| (*o, term_of(l)))
            .collect::<Vec<_>>(),
        [
            (Occur::Must, "alpha"),
            (Occur::MustNot, "beta"),
            (Occur::MustNot, "gamma"),
        ]
    );

    let parsed = clauses(r#"+title:"alpha beta"^2 -body:lamp* !kolleger~1"#);
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].0, Occur::Must);
    assert_eq!(parsed[0].1.property.as_deref(), Some("title"));
    assert_eq!(parsed[0].1.boost, 2.0);
    assert_eq!(parsed[0].1.target, phrase(&[("alpha", 0), ("beta", 1)]));
    assert_eq!(parsed[1].0, Occur::MustNot);
    assert_eq!(parsed[1].1.property.as_deref(), Some("body"));
    assert_eq!(parsed[1].1.target, wildcard("lamp*"));
    assert_eq!(parsed[2].0, Occur::MustNot);
    assert_eq!(edits(&parsed[2]), Some(1));

    // `AND` promotes preceding `Should` even when followed by `-` / `!` / `+`.
    let parsed = clauses("alpha AND -beta");
    assert_eq!(
        parsed.iter().map(|(o, _)| *o).collect::<Vec<_>>(),
        [Occur::Must, Occur::MustNot]
    );
    let parsed = clauses("alpha AND !beta");
    assert_eq!(
        parsed.iter().map(|(o, _)| *o).collect::<Vec<_>>(),
        [Occur::Must, Occur::MustNot]
    );
    // `-alpha AND beta` keeps `alpha` prohibited, matching Lucene.
    let parsed = clauses("-alpha AND beta");
    assert_eq!(
        parsed.iter().map(|(o, _)| *o).collect::<Vec<_>>(),
        [Occur::MustNot, Occur::Must]
    );

    // Group modifiers: `+(...)`, `-(...)`, `!(...)`, `NOT (...)`.
    let grouped = parse_std("+(a OR b) -(c d) !(e)");
    assert_eq!(grouped.clauses.len(), 3);
    assert_eq!(grouped.clauses[0].occur, Occur::Must);
    assert_eq!(subgroup(&grouped.clauses[0]).clauses.len(), 2);
    assert_eq!(grouped.clauses[1].occur, Occur::MustNot);
    assert_eq!(subgroup(&grouped.clauses[1]).clauses.len(), 2);
    assert_eq!(grouped.clauses[2].occur, Occur::MustNot);
    assert_eq!(subgroup(&grouped.clauses[2]).clauses.len(), 1);
}

#[test]
fn grouping_parentheses_field_groups_and_group_boosts_parse_recursively() {
    let g = parse_std("(gamma OR one)^2 AND beta");
    assert_eq!(g.clauses.len(), 2);
    assert_eq!(g.clauses[0].occur, Occur::Must);
    let sub = subgroup(&g.clauses[0]);
    assert_eq!(sub.boost, 2.0);
    assert_eq!(sub.clauses.len(), 2);
    assert_eq!(sub.clauses[0].occur, Occur::Should);
    assert_eq!(term_of(leaf(&sub.clauses[0])), "gamma");
    assert_eq!(sub.clauses[1].occur, Occur::Should);
    assert_eq!(term_of(leaf(&sub.clauses[1])), "one");
    assert_eq!(g.clauses[1].occur, Occur::Must);
    assert_eq!(term_of(leaf(&g.clauses[1])), "beta");

    // Detached group boost `(a OR b) ^3` and nested boosts.
    let g = parse_std("((a)^2) ^3");
    let outer = subgroup(&g.clauses[0]);
    assert_eq!(outer.boost, 3.0);
    assert_eq!(subgroup(&outer.clauses[0]).boost, 2.0);

    // Field groups distribute property and allow inner field or `*:` overrides.
    let g = parse_std("title:(alpha AND (body:beta OR *:gamma))^2.5");
    let fg = subgroup(&g.clauses[0]);
    assert_eq!(fg.boost, 2.5);
    assert_eq!(fg.clauses[0].occur, Occur::Must);
    assert_eq!(leaf(&fg.clauses[0]).property.as_deref(), Some("title"));
    assert_eq!(term_of(leaf(&fg.clauses[0])), "alpha");
    assert_eq!(fg.clauses[1].occur, Occur::Must);
    let inner = subgroup(&fg.clauses[1]);
    assert_eq!(leaf(&inner.clauses[0]).property.as_deref(), Some("body"));
    assert_eq!(leaf(&inner.clauses[1]).property, None);
}

#[test]
fn nesting_depth_and_clause_caps_hold_across_nested_groups() {
    let nested = |depth: usize| format!("{}alpha{}", "(".repeat(depth), ")".repeat(depth));
    assert!(parse(&nested(MAX_GROUP_DEPTH), Analyzer::Standard).is_ok());
    let err = parse(&nested(MAX_GROUP_DEPTH + 1), Analyzer::Standard)
        .expect_err("over max nesting depth");
    assert!(matches!(err, Error::Syntax(_)), "{err:?}");
    assert!(err.to_string().contains("`(`"), "{err}");

    // Clause cap applies across all nested groups combined.
    let make_grouped = |n: usize| {
        (0..n)
            .map(|i| format!("(t{i})"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert!(parse(&make_grouped(MAX_QUERY_CLAUSES), Analyzer::Standard).is_ok());
    assert_syntax_error(&make_grouped(MAX_QUERY_CLAUSES + 1));

    // Total parenthesized groups are capped too, even when leaves are within
    // budget (e.g. repeated deep wrappers or stop-word-only groups).
    let deep_repeat = format!("{} ", "((((a))))".repeat(MAX_QUERY_CLAUSES / 4 + 1));
    assert_syntax_error(&deep_repeat);
    let stop_groups = "(the) ".repeat(MAX_QUERY_CLAUSES + 1);
    assert_syntax_error_with(&stop_groups, Analyzer::English);
}
