//! `=~` and `string.regexReplace` read patterns as Java's `Pattern`
//! does: case-insensitivity, the class escapes, `\b` and the POSIX
//! classes are ASCII unless `(?u)` (Unicode case) or `(?U)` (Unicode
//! classes) says otherwise, and the Java constructs neither engine
//! reads natively — atomic groups, `\h`, `\v`, `\X`, `\Z`, `\G`, octal
//! and control escapes, `(?x)` comments, blocks and the `java*`
//! classes — answer as Java does.

use crate::common;

use common::fixtures::connection;
use common::rows::{scalar_one, text};
use relate::Value;

/// The one BOOLEAN `RETURN <expr>` yields.
fn truth(c: &mut relate::Connection, expr: &str) -> bool {
    match scalar_one(c, &format!("RETURN {expr}")) {
        Value::Bool(b) => b,
        other => panic!("{expr}: expected a BOOLEAN, got {other:?}"),
    }
}

#[test]
fn unicode_semantics_need_their_flags() {
    let mut c = connection();
    for (expr, expected) in [
        (r"'Å' =~ '(?i)å'", false),
        (r"'é' =~ '\\p{Alpha}'", false),
        (r"'é' =~ '\\p{Lower}'", false),
        (r"'å' =~ '(?U)\\w'", true),
        (r"'aéb' =~ '.*a\\b.*'", true),
        (r"'aéb' =~ '(?U).*a\\b.*'", false),
        (r"'é' =~ '(?U)\\p{Alpha}'", true),
        (r"'å' =~ '\\w'", false),
        (r"'å' =~ '(?U:\\w)'", true),
        (r"'å' =~ '(?U)(?-U:\\w)'", false),
        // Java's flag bitmask: `(?-U)` clears `u`; `(?-u)` keeps `U`.
        (r"'Ä' =~ '(?iuU)(?-U)ä'", false),
        (r"'Ä' =~ '(?iU)(?-u)ä'", false),
        (r"'ä' =~ '(?iU)(?-u)\\w'", true),
        // Free-spacing inside character classes: ranges and leading `^`.
        (r"'B' =~ '(?xi)[a - c]'", true),
        (r"'[' =~ '(?xi)[a - c]'", false),
        ("'a' =~ '(?xi)[a # comment\n - c]'", true),
        ("'[' =~ '(?xi)[a # comment\n - c]'", false),
        (r"'^' =~ '(?x)[ ^ a ]'", true),
        (r"'a' =~ '(?x)[ ^ a ]'", true),
        (r"'b' =~ '(?x)[ ^ a ]'", false),
        (r"' ' =~ '(?x)[ ^ a ]'", false),
        (r"'^' =~ '(?xi)[ ^-a]'", true),
        (r"'A' =~ '(?xi)[ ^-a]'", true),
        (r"'b' =~ '(?xi)[ ^-a]'", false),
        (r"'b' =~ '(?xi)[^-a]'", true),
        (r"'-' =~ '(?xi)[^-a]'", false),
        (r"'A' =~ '(?xi)[^-a]'", false),
        // Quoted and escaped class members abutting `-` under ASCII `(?i)`.
        (r"'B' =~ '(?i)[\\Qb\\E-c]'", true),
        (r"'D' =~ '(?i)[\\Qb\\E-c]'", false),
        (r"'_' =~ '(?i)[\\Qb\\E-c]'", false),
        (r"'B' =~ '(?i)[a-\\Qb\\E]'", true),
        (r"'_' =~ '(?i)[a-\\Qb\\E]'", false),
        (r"'B' =~ '(?i)[\\Qb\\E-\\Qc\\E]'", true),
        (r"'D' =~ '(?i)[\\Qb\\E-\\Qc\\E]'", false),
        (r"'M' =~ '(?i)[\\Qab\\E-z]'", true),
        (r"'_' =~ '(?i)[\\Qab\\E-z]'", false),
        (r"'B' =~ '(?i)[a-\\Qcd\\E]'", true),
        (r"'D' =~ '(?i)[a-\\Qcd\\E]'", true),
        (r"'_' =~ '(?i)[a-\\Qcd\\E]'", false),
        (r"'E' =~ '(?i)[a-\\Qcd\\E-e]'", true),
        (r"'-' =~ '(?i)[a-\\Qcd\\E-e]'", false),
        (r"'b' =~ '(?i)[a\\Q-\\Ec]'", false),
        (r"'-' =~ '(?i)[a\\Q-\\Ec]'", true),
        (r"'b' =~ '(?i)[A-\\[]'", true),
        (r"'[' =~ '(?i)[A-\\[]'", true),
        (r"'B' =~ '(?i)[a-\\~]'", true),
        (r"'[' =~ '(?i)[a-\\~]'", false),
        (r"'a' =~ '(?i)[\\v-C]'", true),
        (r"'d' =~ '(?i)[\\v-C]'", false),
        (r"'a' =~ '(?i)[--B]'", true),
        (r"'a' =~ '[\\Q\\E^a]'", false),
        (r"'b' =~ '[\\Q\\E^a]'", true),
        (r"'A' =~ '(?i)[\\Q\\E^-a]'", false),
        (r"'b' =~ '(?i)[\\Q\\E^-a]'", true),
        // The controls.
        (r"'A' =~ '(?i)a'", true),
        (r"'Å' =~ '(?iu)å'", true),
        (r"'ab' =~ '(?:a)b'", true),
        (r"'a' =~ 'a\\z'", true),
        (r"'a' =~ '(?i)A'", true),
    ] {
        assert_eq!(truth(&mut c, expr), expected, "{expr}");
    }
}

#[test]
fn java_syntax_is_accepted() {
    let mut c = connection();
    for expr in [
        r"'ab' =~ '(?>a)b'",
        r"' ' =~ '\\h'",
        r"'e' =~ '\\X'",
        r"'a' =~ 'a\\Z'",
        r"'a' =~ '\\Ga'",
        r"'A' =~ '\\0101'",
        "'\u{1}' =~ '\\\\cA'",
        r"'a' =~ '(?x)a # comment'",
        r"'α' =~ '\\p{InGreek}'",
        r"'a' =~ '\\p{javaLowerCase}'",
        r"' ' =~ '[\\h]'",
        r"'A' =~ '[\\0101]'",
        r"'-' =~ '[\\-\\v]'",
        "'\n' =~ '[\\\\-\\\\v]'",
        "'\u{2028}' =~ '[\\\\-\\\\v]'",
        r"'α' =~ '\\p{IsGreek}'",
        r"'a' =~ '\\P{InGreek}'",
    ] {
        assert!(truth(&mut c, expr), "{expr}");
    }
    for expr in [
        r"'abc' =~ '(?>a|ab)c'",
        "'a\n' =~ 'a\\\\Z'",
        r"'\n' =~ '\\h'",
        r"'a' =~ '[\\-\\v]'",
    ] {
        assert!(!truth(&mut c, expr), "{expr}");
    }
}

#[test]
fn the_replace_path_reads_the_same_dialect() {
    let mut c = connection();
    for (call, expected) in [
        (r"string.regexReplace('aéb', 'a\\b', 'X')", "Xéb"),
        (r"string.regexReplace('Åå', '(?i)å', 'X')", "ÅX"),
        (r"string.regexReplace('Åå', '(?iu)å', 'X')", "XX"),
        (r"string.regexReplace('a b', '\\h', '_')", "a_b"),
        ("string.regexReplace('a\n', 'a\\\\Z', 'X')", "X\n"),
        (r"string.regexReplace('aaba', '\\Ga', 'X')", "XXba"),
        (r"string.regexReplace('xαy', '\\p{InGreek}', '-')", "x-y"),
        (r"string.regexReplace('abc', '(?x) b # c', 'X')", "aXc"),
        (r"string.regexReplace('abc', '(?>a)b', 'X')", "Xc"),
        (r"string.regexReplace('é é', '\\b', '|')", "é é"),
    ] {
        assert_eq!(text(&mut c, &format!("RETURN {call}")), expected, "{call}");
    }
}

#[test]
fn spellings_java_refuses_stay_errors() {
    let mut c = connection();
    for query in [
        r"RETURN 'a' =~ '\\0' AS r",
        r"RETURN 'a' =~ 'a\\c' AS r",
        r"RETURN 'a' =~ '\\p{alpha}' AS r",
        r"RETURN 'a' =~ '\\p{Greek}' AS r",
        r"RETURN 'a' =~ '[\\X]' AS r",
        r"RETURN 'a' =~ '[\\Z]' AS r",
        r"RETURN 'a' =~ '[\\b]' AS r",
        r"RETURN 'a' =~ '(?xi)[ a - Z ]' AS r",
        r"RETURN 'a' =~ '(?i)[\\Qz\\E-a]' AS r",
        r"RETURN 'a' =~ '(?i)[a-\\]]' AS r",
    ] {
        let text = common::rows::err_text(c.execute(query));
        assert!(
            text.contains("invalid regular expression"),
            "{query}: {text}"
        );
    }
}
