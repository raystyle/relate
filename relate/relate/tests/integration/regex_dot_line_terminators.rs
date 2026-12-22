//! A bare `.` in `=~` and `string.regexReplace` is Java's: outside
//! dot-all mode it matches no line terminator — `\n`, `\r`, NEL,
//! U+2028 or U+2029 — and the inline `s` flag, set or scoped, turns
//! that off.

use crate::common;

use common::fixtures::connection;
use common::rows::row_with_params;
use common::values::params;
use relate::Value;

const TERMINATORS: [&str; 5] = ["\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"];

/// The one cell `query` yields over `$subject` and `$pattern`.
fn over(c: &mut relate::Connection, query: &str, subject: &str, pattern: &str) -> Value {
    let row = row_with_params(
        c,
        query,
        params(&[
            ("subject", Value::String(subject.into())),
            ("pattern", Value::String(pattern.into())),
        ]),
    );
    match <[Value; 1]>::try_from(row) {
        Ok([cell]) => cell,
        Err(row) => panic!("{query} over {subject:?}, {pattern:?}: expected one cell, got {row:?}"),
    }
}

fn matches(c: &mut relate::Connection, subject: &str, pattern: &str) -> bool {
    match over(c, "RETURN $subject =~ $pattern", subject, pattern) {
        Value::Bool(m) => m,
        other => panic!("{subject:?} =~ {pattern:?}: expected a BOOLEAN, got {other:?}"),
    }
}

fn replaced(c: &mut relate::Connection, subject: &str, pattern: &str) -> String {
    let query = "RETURN string.regexReplace($subject, $pattern, 'X')";
    match over(c, query, subject, pattern) {
        Value::String(r) => r.to_string(),
        other => panic!("regexReplace({subject:?}, {pattern:?}): expected a STRING, got {other:?}"),
    }
}

#[test]
fn a_bare_dot_matches_no_line_terminator() {
    let mut c = connection();
    for t in TERMINATORS {
        let subject = format!("a{t}b");
        assert!(!matches(&mut c, &subject, "a.b"), "{t:?}");
        assert!(!matches(&mut c, &subject, "a.*b"), "{t:?}");
        assert!(!matches(&mut c, &subject, "(?=a)a.b"), "{t:?}");
        assert!(matches(&mut c, &subject, r"a[.\s\S]b"), "{t:?}");
    }
    assert!(matches(&mut c, "a\tb", "a.b"));
    assert!(matches(&mut c, "a.b", r"a\.b"));
    assert!(matches(&mut c, "a.b", r"a\Q.\Eb"));
    assert!(!matches(&mut c, "axb", r"a\Q.\Eb"));
}

#[test]
fn dot_all_restores_the_matching_dot() {
    let mut c = connection();
    for t in TERMINATORS {
        let subject = format!("a{t}b");
        assert!(matches(&mut c, &subject, "(?s)a.b"), "{t:?}");
        assert!(matches(&mut c, &subject, "a(?s:.)b"), "{t:?}");
        assert!(matches(&mut c, &subject, "(?s)(?=a)a.b"), "{t:?}");
        assert!(!matches(&mut c, &subject, "(?s)a(?-s:.)b"), "{t:?}");
        assert!(!matches(&mut c, &subject, "(?s)(?-s)a.b"), "{t:?}");
        assert!(!matches(&mut c, &subject, "(a(?s))..b"), "{t:?}");
    }
}

#[test]
fn regex_replace_skips_line_terminators() {
    let mut c = connection();
    assert_eq!(replaced(&mut c, "a\rb", "."), "X\rX");
    assert_eq!(
        replaced(&mut c, "a\u{2028}b\u{85}c", "."),
        "X\u{2028}X\u{85}X"
    );
    assert_eq!(replaced(&mut c, "a\rb", "(?s)."), "XXX");
}
