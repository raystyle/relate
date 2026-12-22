//! `.mode cypher` emission: the scalar-only restriction (8.8) and the
//! LABS-84 hardening (comment/identifier newline break-out, control-char
//! round-trips).

use super::*;
use crate::escape::{control_escape, ControlEscape};
use relate_core::is_unsafe_output_char;

// ---- 8.8: `.mode cypher` scalar-only restriction ----

#[test]
fn test_cypher_mode_scalar_columns_parse() {
    let cols = vec!["name".to_string(), "score".to_string()];
    let s = render(
        Mode::Cypher,
        &cols,
        &[vec![
            CypherValue::Str("Ada".into()),
            CypherValue::Float(1.0),
        ]],
    );
    // Float type preserved and the whole statement re-parses.
    assert!(s.contains("score: 1.0"), "{s}");
    assert!(relate_parser::parse(s.trim()).is_ok(), "unparseable: {s}");
}

#[test]
fn test_cypher_mode_node_column_is_commented_not_garbage() {
    let node = CypherValue::Node {
        id: 0,
        labels: vec!["Person".into()],
        properties: IndexMap::new(),
    };
    let cols = vec!["name".to_string(), "n".to_string()];
    let s = render(
        Mode::Cypher,
        &cols,
        &[vec![CypherValue::Str("Ada".into()), node]],
    );
    // The NODE column is dropped with a clear comment, never emitted as an
    // unparseable `{n: (:Person) [id=0]}`.
    assert!(s.contains("// column n (NODE) NOT WRITTEN, skipped"), "{s}");
    assert!(!s.contains("[id=0]"), "leaked node display form: {s}");
    assert!(s.contains("CREATE ({name: 'Ada'})"), "{s}");
    // Every emitted line is valid Cypher (comments included).
    assert!(relate_parser::parse(s.trim()).is_ok(), "unparseable: {s}");
}

#[test]
fn test_cypher_mode_backticks_weird_column_key() {
    let cols = vec!["odd key".to_string()];
    let s = render(Mode::Cypher, &cols, &[vec![CypherValue::Int(7)]]);
    assert!(s.contains("CREATE ({`odd key`: 7})"), "{s}");
    assert!(relate_parser::parse(s.trim()).is_ok(), "unparseable: {s}");
}

// ---- LABS-84: `.mode cypher` hardening ----

#[test]
fn test_cypher_string_literal_escapes_esc_and_roundtrips() {
    let original = "a\u{1b}b";
    let lit = cypher_literal(&CypherValue::Str(original.into()));
    assert!(lit.contains("\\u001B"), "{lit}");
    assert!(!lit.contains('\u{1b}'), "raw ESC leaked: {lit:?}");
    let toks = relate_parser::lexer::tokenize(&lit);
    assert_eq!(toks[0].ty, relate_parser::TokenType::String);
    assert_eq!(toks[0].literal, original);
}

#[test]
fn test_cypher_string_literal_escapes_all_controls() {
    // Every C0 control plus DEL and a C1 char must be neutralized and
    // round-trip through the lexer.
    let original: String = (0u32..=0x1f)
        .chain([0x7f, 0x85])
        .filter_map(char::from_u32)
        .collect();
    let lit = cypher_literal(&CypherValue::Str(original.clone()));
    assert!(
        !lit.chars().any(char::is_control),
        "control leaked: {lit:?}"
    );
    let toks = relate_parser::lexer::tokenize(&lit);
    assert_eq!(toks[0].ty, relate_parser::TokenType::String);
    assert_eq!(toks[0].literal, original);
}

#[test]
fn test_cypher_mode_comment_alias_newline_cannot_break_out() {
    let node = CypherValue::Node {
        id: 0,
        labels: vec!["Person".into()],
        properties: IndexMap::new(),
    };
    let alias = "a\nb";
    let cols = vec![alias.to_string()];
    let s = render(Mode::Cypher, &cols, &[vec![node]]);
    // The comment (plus the empty `CREATE ()`) is all that is emitted; the
    // newline inside the alias must not have produced an extra line.
    assert_eq!(s.lines().count(), 2, "comment broke out: {s:?}");
    assert!(s.contains("a\\u{A}b"), "{s}");
    assert!(s.starts_with("// column "), "{s}");
}

/// Every name class the dump must carry or refuse: each C0 control, DEL, each
/// C1 control, a bidi override, a zero-width mark, a tag format character,
/// and the ordinary names (space, backtick, backslash, the text `\u{A}`,
/// non-ASCII, empty) that must replay exactly.
fn hostile_names() -> Vec<String> {
    let mut names: Vec<String> = (0u32..=0x1f)
        .chain(0x7f..=0x9f)
        .chain([0x200b, 0x202e, 0xfeff, 0xe0001])
        .filter_map(char::from_u32)
        .flat_map(|c| [format!("a{c}b"), c.to_string(), format!("{c}tail")])
        .collect();
    names.extend(
        [
            "odd key", "a`b", "a\\b", "a\\u{A}b", "naïve", "名前", "", "``", "a\\nb",
        ]
        .map(String::from),
    );
    names
}

/// The key the lexer reads back from the first `{key: …}` of a `CREATE` line.
fn replayed_key(create: &str) -> String {
    let toks = relate_parser::lexer::tokenize(create);
    let at = toks
        .iter()
        .position(|t| t.ty == relate_parser::TokenType::Colon)
        .expect("a key: value pair");
    toks[at - 1].literal.to_string()
}

#[test]
fn test_cypher_mode_replay_never_stores_a_different_key() {
    for name in hostile_names() {
        let s = render(
            Mode::Cypher,
            std::slice::from_ref(&name),
            &[vec![CypherValue::Int(1)]],
        );
        if let Some(c) = name.chars().find(|c| is_unsafe_output_char(*c)) {
            assert_eq!(s.lines().count(), 2, "{name:?} split the dump: {s:?}");
            // Refused: no pair is written, and the comment says so by name.
            assert_eq!(s.lines().nth(1), Some("CREATE ()"), "{name:?}: {s}");
            let comment = s.lines().next().unwrap();
            assert!(comment.starts_with("// column "), "{name:?}: {s}");
            assert!(comment.contains("NOT WRITTEN, skipped"), "{name:?}: {s}");
            assert!(
                comment.contains(&control_escape(c, ControlEscape::Braced)),
                "{name:?} not named in the comment: {s}"
            );
            assert!(!comment.chars().any(is_unsafe_output_char), "{s:?}");
        } else {
            assert_eq!(s.lines().count(), 1, "{name:?} split the dump: {s:?}");
            let create = s.lines().next().unwrap();
            assert!(create.starts_with("CREATE ({"), "{name:?}: {s}");
            assert_eq!(replayed_key(create), name, "{name:?} replayed differently");
        }
    }
}

#[test]
fn test_cypher_mode_skips_only_the_unwritable_column() {
    let cols = vec!["ok".to_string(), "c\nx".to_string(), "fine".to_string()];
    let s = render(
        Mode::Cypher,
        &cols,
        &[vec![
            CypherValue::Int(1),
            CypherValue::Int(2),
            CypherValue::Int(3),
        ]],
    );
    assert!(s.contains("NOT WRITTEN, skipped"), "{s}");
    assert!(s.contains("CREATE ({ok: 1, fine: 3})"), "{s}");
    assert!(relate_parser::parse(s.trim()).is_ok(), "unparseable: {s}");
}

#[test]
fn test_cypher_mode_refuses_a_nested_map_key_with_a_control_char() {
    let mut m = IndexMap::new();
    m.insert("k\u{1b}v".to_string(), CypherValue::Int(1));
    let cols = vec!["m".to_string()];
    for val in [
        CypherValue::Map(m.clone()),
        CypherValue::List(vec![CypherValue::Map(m)]),
    ] {
        let s = render(Mode::Cypher, &cols, &[vec![val]]);
        assert!(s.starts_with("// column m ("), "{s}");
        assert!(s.contains("NOT WRITTEN, skipped"), "{s}");
        assert!(s.contains("CREATE ()"), "{s}");
        assert!(
            !s.lines().any(|l| l.chars().any(is_unsafe_output_char)),
            "{s:?}"
        );
    }
}

#[test]
fn test_map_key_with_control_char_stays_on_one_line() {
    // Map keys ride the same CREATE statement, so they get the same guard.
    let mut m = IndexMap::new();
    m.insert("k\nv".to_string(), CypherValue::Int(1));
    let lit = cypher_literal(&CypherValue::Map(m));
    assert!(!lit.contains('\n'), "raw newline leaked: {lit:?}");
    assert!(lit.contains("\\u{A}"), "{lit}");
}
