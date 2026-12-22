//! The hostile-name corpus every identifier round-trip test shares
//! (plan item 1.18): labels, relationship types, property keys and
//! index or constraint names reach Cypher text through one escaper per
//! language surface, and each generator proves `parse(generate(name)) ==
//! name` over this one list instead of a private sample.
//!
//! The list is a fixed set of shapes that broke or could break a quoting
//! rule (backticks, controls, line separators, bidi overrides, keywords,
//! the empty name, statement and comment break-outs) followed by
//! [`RANDOM_NAMES`] names drawn from a small hostile alphabet with the
//! workspace's seeded [`Rng`](crate::rng::Rng), so a failure names a name
//! that reproduces. Lone surrogates are not here: a Rust `&str` cannot
//! hold one, so no generator that takes `&str` can be handed one; the JSON
//! wire's handling of them is the wire tests' business.

use crate::rng::Rng;

/// How many seeded names follow the fixed set.
const RANDOM_NAMES: usize = 300;

/// The seed that fixes the random tail.
const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Shapes picked by hand: each broke, or could break, a quoting rule.
const FIXED: &[&str] = &[
    "a",
    "A b",
    "a`b",
    "`",
    "``",
    "a``b",
    "`a",
    "a`",
    "",
    "MATCH",
    "match",
    "null",
    "true",
    "DETACH",
    "1x",
    "é",
    "日本",
    "😀",
    "a\nb",
    "a\rb",
    "a\tb",
    "a\u{0}b",
    "a\u{1b}b",
    "a\u{7f}b",
    "a\u{85}b",
    "a\u{2028}b",
    "a\u{2029}b",
    "a\u{202e}b",
    "a\u{200d}b",
    "a\u{feff}b",
    "a\\b",
    "a\\`b",
    "a'b",
    "a\"b",
    "a;b",
    "a//b",
    "a/*b*/c",
    "`) MATCH (x) DETACH DELETE x //",
    "a`) RETURN 1 //",
    "\\u0060",
    "\\u{60}",
    "$p",
    "a.b",
    "a:b",
    "a{b}",
    "a(b)",
    "a[b]",
];

/// The alphabet the seeded tail draws from.
const ALPHABET: &[&str] = &[
    "a", "b", "`", "`", " ", "\n", "\r", "\t", "\\", "'", "\"", ";", "/", "*", "0", "A", "Z", "_",
    "é", "😀", "\u{202e}", "\u{2028}", "\u{85}", "\u{0}", "\u{1b}", "\u{7f}", ".", ":", "{", "}",
    "(", ")", "[", "]", "$", "-", "MATCH", "ON", "FOR", "null",
];

/// Every name of the corpus, fixed shapes first, deterministic.
pub fn hostile_names() -> Vec<String> {
    let mut names: Vec<String> = FIXED.iter().map(|s| (*s).to_string()).collect();
    let mut rng = Rng(SEED);
    for _ in 0..RANDOM_NAMES {
        let len = 1 + rng.below(8);
        names.push((0..len).map(|_| *rng.pick(ALPHABET)).collect());
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_corpus_is_deterministic_and_covers_the_hard_shapes() {
        let names = hostile_names();
        assert_eq!(names, hostile_names());
        assert_eq!(names.len(), FIXED.len() + RANDOM_NAMES);
        for must in ["", "`", "a\nb", "a\u{202e}b", "MATCH"] {
            assert!(names.iter().any(|n| n == must), "{must:?}");
        }
        assert!(names[FIXED.len()..].iter().any(|n| n.contains('`')));
    }
}
