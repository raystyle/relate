//! `toInteger()`'s Unicode decimal digits, engine-visible: Neo4j parses
//! the string with the JDK's number parsers, which read every character
//! through `Character.digit`, so digit strings of any script — fullwidth,
//! Arabic-Indic, Devanagari, a mixed-script run — convert to the integer
//! their digit values spell, with the exact-decimal step (mantissa and
//! exponent alike) accepting them too. Only the Cypher25-literal
//! fallback's own forms stay ASCII-digit, and a non-digit in any script
//! is a parse failure — null. The per-step tables (the digit lookup, the
//! `parseLong` scan, the decimal grammar) are pinned beside the
//! executor's convert module; these pins hold the end-to-end surface with
//! the exact integers Neo4j answers for them.

use crate::common;

use common::fixtures::connection;
use common::rows::rows;
use common::values::list;
use relate::Value;

/// Digit strings of any script answer the integer their digit values
/// spell — the fullwidth and Arabic-Indic forms Neo4j converts, a
/// mixed-script run parsing per character, signs staying ASCII, and the
/// exact-decimal step's mantissa and exponent digits.
#[test]
fn to_integer_converts_unicode_decimal_digits() {
    let mut conn = connection();
    // One table, the failure test's shape: every converting row with its
    // hand-spelled answer.
    for (query, want) in [
        ("RETURN toInteger('１２３') AS v", 123),
        ("RETURN toInteger('١٢٣') AS v", 123),
        // Control: ASCII digits keep their answer.
        ("RETURN toInteger('123') AS v", 123),
        // Mixed-script runs parse per character, `Character.digit` style.
        ("RETURN toInteger('1١２') AS v", 112),
        ("RETURN toInteger('१2３') AS v", 123),
        // The sign is ASCII on every step, and the trim is chars ≤ U+0020.
        ("RETURN toInteger('-１２') AS v", -12),
        ("RETURN toInteger('+١') AS v", 1),
        ("RETURN toInteger(' １２３ ') AS v", 123),
        // The exact-decimal step truncates toward zero, its exponent
        // digits of any script included.
        ("RETURN toInteger('１２.５') AS v", 12),
        ("RETURN toInteger('1e２') AS v", 100),
    ] {
        assert_eq!(
            rows(&mut conn, query),
            vec![vec![Value::Int(want)]],
            "{query}"
        );
    }
}

/// A non-digit in any script is a parse failure — null through the plain,
/// `OrNull` and list-element spellings — and the Cypher25-literal
/// fallback's own forms (hex tokens, underscore separators) stay
/// ASCII-digit, as do the signs.
#[test]
fn unicode_digit_parse_failures_are_null() {
    let mut conn = connection();
    for input in [
        "１x",
        "x１",
        "１ 2",
        "＋１２３",
        "－１２３",
        "0x１F",
        "１_000",
        "",
    ] {
        let query = format!("RETURN toInteger('{input}') AS v");
        assert_eq!(
            rows(&mut conn, &query),
            vec![vec![Value::Null]],
            "{query}: a non-digit in any script must be null"
        );
    }
    // The OrNull spelling and the list projection follow the same string
    // rules, a Unicode digit element converting beside a failure.
    assert_eq!(
        rows(&mut conn, "RETURN toIntegerOrNull('１x') AS v"),
        vec![vec![Value::Null]]
    );
    assert_eq!(
        rows(&mut conn, "RETURN toIntegerList(['１２٣', 'x']) AS v"),
        vec![vec![list(vec![Value::Int(123), Value::Null])]]
    );
}
