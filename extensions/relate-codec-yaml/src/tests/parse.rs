use relate_model::folder_codec::CodecErrorKind;
use relate_model::CypherValue;

use super::{items, str};
use crate::parse;

#[test]
fn plain_scalars_take_core_schema_types() {
    let root = parse(
        "f",
        "i: 30\nh: 0x1f\nf: 1.5\nb: true\nn: ~\ns: '30'\nt: !!str 30\nw: words\n",
    )
    .unwrap();
    let value = |key: &str| root.get(key).unwrap().typed().expect("a scalar");
    assert_eq!(value("i"), CypherValue::Int(30));
    assert_eq!(value("h"), CypherValue::Int(31));
    assert_eq!(value("f"), CypherValue::Float(1.5));
    assert_eq!(value("b"), CypherValue::Bool(true));
    assert_eq!(value("n"), CypherValue::Null);
    assert_eq!(value("s"), str("30"));
    assert_eq!(value("t"), str("30"));
    assert_eq!(value("w"), str("words"));
}

#[test]
fn malformed_documents_are_refused_naming_the_file() {
    for text in [
        "",
        "# comment only\n",
        "a: [\n",
        "a: *missing\n",
        "a: 1\n---\nb: 2\n",
        "---\n---\n",
        "a: 1\nb: 2\na: 3\n",
        "{\"a\": 1, \"a\": 2}",
        "m:\n  k: 1\n  k: 1\n",
        "a: 99999999999999999999\n",
        "a: 0x1ffffffffffffffff\n",
        "a: 1e999\n",
        "[12345678901234567890]",
    ] {
        let error = parse("w.yml", text).unwrap_err();
        assert_eq!(error.kind, CodecErrorKind::Malformed, "{text:?}: {error}");
        assert!(error.message.starts_with("w.yml: "), "{}", error.message);
    }
}

#[test]
fn a_repeated_key_is_refused_naming_it() {
    for (text, key) in [
        ("a: 1\nb: 2\na: 3\n", "a"),
        ("{\"x\": {\"k\": 1, \"k\": 2}}", "k"),
    ] {
        let error = parse("dup.yml", text).unwrap_err();
        assert_eq!(
            error.message,
            format!("dup.yml: key '{key}' appears more than once"),
            "{text:?}"
        );
    }
    assert!(parse("f", "a: {k: 1}\nb: {k: 2}\n").is_ok());
}

/// The "billion laughs": every level aliases the one before ten times, so
/// the document stands for 10^9 nodes in a few hundred bytes. It is
/// refused at parse, before any reader walks it, and building it costs no
/// copy of any aliased node.
#[test]
fn an_alias_bomb_is_refused_by_the_node_budget() {
    let mut text = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for level in 1..10 {
        let refs = vec![format!("*a{}", level - 1); 10].join(", ");
        text.push_str(&format!("a{level}: &a{level} [{refs}]\n"));
    }
    let error = parse("bomb.yml", &text).unwrap_err();
    assert_eq!(error.kind, CodecErrorKind::Malformed, "{error}");
    assert!(
        error
            .message
            .starts_with("bomb.yml: expands to more than 1000000 nodes"),
        "{error}"
    );
}

/// Anchors nested over one big list, each aliased: the list is stored
/// once however many anchors enclose it and aliases reach it, so the
/// document parses and reads through every alias.
#[test]
fn nested_anchors_over_a_big_list_are_stored_once() {
    let big = vec!["1"; 50_000].join(", ");
    let mut text = format!("base: &l0 [{big}]\n");
    for level in 1..20 {
        text.push_str(&format!("l{level}: &l{level} {{inner: *l{}}}\n", level - 1));
    }
    text.push_str("top: [*l19, *l19]\n");
    let root = parse("big.yml", &text).unwrap();
    let mut node = items(root.get("top").unwrap())[1];
    for _ in 1..20 {
        node = node.get("inner").unwrap();
    }
    assert_eq!(items(node).len(), 50_000);
    assert!(node.aliased());
    // One copy over the budget is refused.
    let many = vec!["*l19"; 30].join(", ");
    let over = format!("{text}more: [{many}]\n");
    let error = parse("big.yml", &over).unwrap_err();
    assert!(error.message.contains("expands to more than"), "{error}");
}
