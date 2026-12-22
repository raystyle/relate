//! The Java-dialect walk's tests, in the module's sibling file so
//! the production module stays the one walk alone.

use super::sets::{JAVA_DOT, LINEBREAK};
use super::*;

/// The shorthand for the routing half of the walk's findings.
fn engine(pattern: &str) -> Engine {
    Dialect::read(pattern, Mode::Search).unwrap().engine
}

/// The shorthand for the rewriting half: the pattern's translated
/// source.
fn source(pattern: &str) -> Cow<'_, str> {
    Dialect::read(pattern, Mode::Search).unwrap().source
}

/// The shorthand for the walk's rejection of a class spelling.
fn err(pattern: &str) -> JavaRefusal {
    Dialect::read(pattern, Mode::Search).unwrap_err()
}

#[test]
fn only_a_rewritten_pattern_allocates() {
    assert!(matches!(source("abc"), Cow::Borrowed(_)));
    assert!(matches!(source("(?s)a.c"), Cow::Borrowed(_)));
    assert!(matches!(source(r"\\w"), Cow::Borrowed(_)));
    assert!(matches!(source(""), Cow::Borrowed(_)));
    assert!(matches!(source(r"(?=a)a"), Cow::Borrowed(_)));
    assert!(matches!(source(r"(a)\1"), Cow::Borrowed(_)));
    assert!(matches!(source(r"\w"), Cow::Owned(_)));
    assert!(matches!(source("[[:alpha:]]"), Cow::Owned(_)));
    assert!(matches!(source(r"\R"), Cow::Owned(_)));
    assert!(matches!(source("a.c"), Cow::Owned(_)));
    // An empty quote still rewrote: the borrowed pattern would
    // hand the engines the `\Q` they reject.
    assert!(matches!(source(r"\Q\E"), Cow::Owned(_)));
}

#[test]
fn each_class_escape_becomes_its_java_ascii_set() {
    assert_eq!(source(r"\w+"), "[0-9A-Za-z_]+");
    assert_eq!(source(r"\W"), "[^0-9A-Za-z_]");
    assert_eq!(source(r"\d"), "[0-9]");
    assert_eq!(source(r"\D"), "[^0-9]");
    assert_eq!(source(r"\s"), r"[\x20\t\n\x0B\f\r]");
    assert_eq!(source(r"\S"), r"[^\x20\t\n\x0B\f\r]");
    // Inside a class the set splices in place, so the surrounding
    // members and any negation are kept.
    assert_eq!(source(r"[^\wx]"), "[^[0-9A-Za-z_]x]");
}

#[test]
fn an_escape_that_is_not_a_class_escape_is_left_alone() {
    // `\p{L}` and an escaped backslash pass through; in
    // `\\w` the escape consumes both characters, so the `w` after it
    // is never read as `\w`.
    assert_eq!(source(r"\p{L}"), r"\p{L}");
    assert_eq!(source(r"\\w"), r"\\w");
    assert_eq!(source(r"\\\w"), r"\\[0-9A-Za-z_]");
    // A trailing lone backslash is left to the compile, which
    // rejects it as before.
    assert_eq!(source(r"a\"), r"a\");
    assert_eq!(source(r"\w\"), r"[0-9A-Za-z_]\");
    // Lookaround, backreferences and their `(?` groups pass through
    // verbatim — the walk classifies them without rewriting them.
    assert_eq!(source(r"(?=a)a"), r"(?=a)a");
    assert_eq!(source(r"a(?!b)"), r"a(?!b)");
    assert_eq!(source(r"(?<=a)b"), r"(?<=a)b");
    assert_eq!(source(r"(a)\1"), r"(a)\1");
    assert_eq!(source(r"(?<n>a)\k<n>"), r"(?<n>a)\k<n>");
    assert_eq!(source(r"\1(a)"), r"\1(a)");
}

#[test]
fn every_colon_inside_a_class_is_escaped() {
    assert_eq!(source("[[:alpha:]]"), r"[[\:alpha\:]]");
    assert_eq!(source("[:alpha:]"), r"[\:alpha\:]");
    assert_eq!(source("[a:b]"), r"[a\:b]");
    assert_eq!(source("[9-:]"), r"[9-\:]");
    assert_eq!(source("[:-@]"), r"[\:-@]");
    assert_eq!(source("[abc]"), "[abc]");
    assert_eq!(source("a:b"), "a:b");
    assert_eq!(source(r"[[\Q\E:alpha:]]"), r"[[\:alpha\:]]");
    assert_eq!(source(r"[\Qa\E:]"), r"[a\:]");
}

#[test]
fn r_becomes_javas_linebreak_alternation() {
    assert_eq!(source(r"\R"), LINEBREAK);
    // The group keeps the alternation local: a quantifier or a
    // surrounding alternation binds the whole construct.
    assert_eq!(source(r"\R+"), format!("{LINEBREAK}+"));
    assert_eq!(source(r"a|\R"), format!("a|{LINEBREAK}"));
    assert_eq!(source(r"a\Rb"), format!("a{LINEBREAK}b"));
    // In a class Java refuses the escape, and so does the dialect.
    assert_eq!(err(r"[\R]"), JavaRefusal::InClass('R'));
    assert_eq!(err(r"[a\R]"), JavaRefusal::InClass('R'));
}

#[test]
fn a_digit_or_named_backreference_in_a_class_is_rejected() {
    // Java reports "Illegal/unsupported escape sequence" for both
    // inside a class; the rejection keeps every engine on that
    // answer.
    assert_eq!(err(r"[\1]"), JavaRefusal::InClass('1'));
    assert_eq!(err(r"[a\9]"), JavaRefusal::InClass('9'));
    assert_eq!(err(r"[\k<n>]"), JavaRefusal::InClass('k'));
    assert_eq!(err(r"[a\k]"), JavaRefusal::InClass('k'));
    // Outside a class both stay verbatim, routed to the
    // backtracking engine.
    assert_eq!(source(r"(a)\12"), r"(a)\12");
    assert_eq!(source(r"\k<n>"), r"\k<n>");
}

#[test]
fn a_quoted_span_becomes_escaped_literals() {
    // Every metacharacter of the span is escaped; the letters and
    // other plain characters stand as themselves.
    assert_eq!(source(r"\Q.*\E"), r"\.\*");
    assert_eq!(source(r"\Q(a)*$\E"), r"\(a\)\*\$");
    assert_eq!(source(r"\Q[]\E"), r"\[\]");
    assert_eq!(source(r"\Qa.c\E"), r"a\.c");
    // An empty quote is the empty string.
    assert_eq!(source(r"\Q\E"), "");
    // Text after the closing `\E` is ordinary pattern again: the `.`
    // outside the quote keeps its metacharacter meaning.
    assert_eq!(source(r"\Qab\Ec"), r"abc");
    assert_eq!(source(r"\Qa\E.c"), format!("a{JAVA_DOT}c"));
    // A nested `\Q` and a `\R` are span text, not a second opening
    // or a linebreak: only the `\E` pair closes the quote.
    assert_eq!(source(r"\Qa\Qb\E"), r"a\\Qb");
    assert_eq!(source(r"\Q\R\E"), r"\\R");
    // A backslash before anything but `E` is span text.
    assert_eq!(source(r"\Q\\E"), r"\\");
    assert_eq!(source(r"\Qa\n\E"), r"a\\n");
    // Non-ASCII text is copied as itself.
    assert_eq!(source(r"\Qé*\E"), r"é\*");
    // A leading digit takes the non-capturing group, so it cannot merge
    // with a preceding backreference into a two-digit one — Java reads
    // `(a)\1\Q1x\E` as \1 then the literal `1x`.
    assert_eq!(source(r"(a)\1\Q1x\E"), r"(a)\1(?:1x)");
    // The wrap is unconditional for a leading digit — a backreference
    // preceding is the known merger, and the wrapper is semantically
    // inert for any other preceding text — while a digit elsewhere in
    // the span stays bare.
    assert_eq!(source(r"\Qx1\E"), r"x1");
    assert_eq!(source(r"\Q1x\E"), r"(?:1x)");
}

#[test]
fn an_unterminated_quote_runs_to_the_end() {
    // Java quotes an unterminated `\Q` to the end of the pattern.
    assert_eq!(source(r"\Qabc"), r"abc");
    assert_eq!(source(r"\Q"), "");
    assert_eq!(source(r"\Qa.c*"), r"a\.c\*");
    // A lone `\E` — one no quote opened — is left to the compile,
    // which rejects it exactly as Java does.
    assert_eq!(source(r"\E"), r"\E");
    assert_eq!(source(r"a\Eb"), r"a\Eb");
}

#[test]
fn quoted_whitespace_is_spelled_in_hex() {
    // An inline `(?x)` strips literal whitespace — inside a
    // character class too — so every whitespace character of a
    // quoted span is spelled as braced hex via `push_hex`, which
    // survives free-spacing mode on both engines.
    assert_eq!(source(r"\Q a\E"), r"\x{20}a");
    assert_eq!(source(r"\Qa b\E"), r"a\x{20}b");
    assert_eq!(source("\\Qa\tb\\E"), r"a\x{9}b");
    assert_eq!(source("\\Q\n\x0B\\E"), r"\x{A}\x{B}");
    assert_eq!(source("\\Q\u{85}\\E"), r"\x{85}");
    assert_eq!(source("\\Q\u{2028}\u{2029}\\E"), r"\x{2028}\x{2029}");
}

#[test]
fn a_quoted_span_inside_a_class_escapes_only_class_syntax() {
    // Inside a class the span's members escape exactly the
    // class-syntax punctuation — the one set
    // [`CLASS_MEMBER_ESCAPES`] names, with its `(?x)`-comment and
    // set-operator rationale — because the escaped spelling of other
    // punctuation (the top-level set's `\<`, `\>`) is not accepted
    // there. The assertions below are the examples, one per class
    // operator or bracket; the constant owns the enumeration.
    assert_eq!(source(r"[\Q]\E]"), r"[\]]");
    assert_eq!(source(r"[\Q^\E]"), r"[\^]");
    assert_eq!(source(r"[\Qab\E]"), r"[ab]");
    assert_eq!(source(r"[\Qa.c\E]"), r"[a.c]");
    // A quoted `[` and a quoted backslash are members like any
    // other: the span `a[` is the two members `a` and `[`, the
    // span `a\` the members `a` and `\`.
    assert_eq!(source(r"[\Qa[\E]"), r"[a\[]");
    assert_eq!(source(r"[\Qa\\E]"), r"[a\\]");
    assert_eq!(source(r"[\Qa-b\E]"), r"[a\-b]");
    // The three set operators are escaped members too: a quoted `~~`
    // is two literal `~`s, never the symmetric difference.
    assert_eq!(source(r"[\Qa~~b\E]"), r"[a\~\~b]");
    assert_eq!(source(r"[\Qa&b\E]"), r"[a\&b]");
    // And the `(?x)` comment marker.
    assert_eq!(source(r"[\Qa#b\E]"), r"[a\#b]");
    // The narrower member set keeps the quote's brackets from
    // opening or closing a class: `[\Q[\E` quotes the `[` as a
    // member and leaves the class unclosed, which the engines
    // reject exactly as Java does.
    assert_eq!(source(r"[\Q[\E"), r"[\[");
}

#[test]
fn the_rewrites_compose_across_one_pattern() {
    assert_eq!(
        source(r"\w[[:alpha:]]\s"),
        r"[0-9A-Za-z_][[\:alpha\:]][\x20\t\n\x0B\f\r]"
    );
    assert_eq!(source(r"\Qab\E\R\w"), format!(r"ab{LINEBREAK}[0-9A-Za-z_]"));
    // Non-ASCII text around a rewrite is copied verbatim, byte ranges
    // intact.
    assert_eq!(source(r"é\wé"), "é[0-9A-Za-z_]é");
    assert_eq!(source(r"日本\s語"), r"日本[\x20\t\n\x0B\f\r]語");
}

#[test]
fn lookaround_and_backreferences_need_the_backtracking_engine() {
    for pattern in [
        "(?=a)a",
        "a(?!b)",
        "(?<=a)b",
        "a(?<!b)c",
        r"(a)\1",
        r"(a)\12",
        r"\1(a)",
        r"(?<n>a)\k<n>",
        r"\k<n>",
        r"a\1?",
        r"(?i)(a)\1",
    ] {
        assert!(
            matches!(engine(pattern), Engine::Backtrack),
            "{pattern:?} should route to the backtracking engine"
        );
    }
}

#[test]
fn everything_else_stays_on_the_automata_engine() {
    for pattern in [
        "a.c",
        "a|b",
        r"\w+",
        "[[:alpha:]]",
        "[[:alpha:]]|(?i)a",
        "(?i)A",
        "(?<n>a)",
        r"(?P<n>a)",
        "(?:ab)+",
        r"\bword\b",
        r"\p{L}+",
        "é.*",
        r"\\w",
        r"\\1",
        r"\Q(?=a)\E",
        r"\Q(a)\1\E",
        r"\R",
        r"\Q.*\E",
        "a{2,4}",
    ] {
        assert!(
            matches!(engine(pattern), Engine::Automata),
            "{pattern:?} should stay on the automata engine"
        );
    }
}

#[test]
fn a_group_open_inside_a_class_is_a_member_not_syntax() {
    // The classification must not read class members as groups.
    assert!(matches!(engine(r"[(?=]"), Engine::Automata));
    assert!(matches!(engine(r"[a(?!b)]"), Engine::Automata));
    assert!(matches!(engine(r"[(]"), Engine::Automata));
    assert!(matches!(engine(r"[[a](?=b)]"), Engine::Automata));
    // A nested class is still a class.
    assert!(matches!(engine(r"[[\x20]]"), Engine::Automata));
    // An escaped bracket closes nothing: the class in `[\]]` ends
    // at its second `]`, so what follows it is top-level again.
    assert!(matches!(engine(r"[\]]\1"), Engine::Backtrack));
    assert!(matches!(engine(r"[\]](?=a)x"), Engine::Backtrack));
    // An escaped backslash hides the digit after it — `\\1` is a
    // literal backslash and the character `1`.
    assert!(matches!(engine(r"\\1"), Engine::Automata));
    // A class-internal backreference never routes: the dialect
    // rejects it before any engine sees the pattern.
    assert_eq!(err(r"[\1]x"), JavaRefusal::InClass('1'));
    assert_eq!(err(r"[\k<n>]x"), JavaRefusal::InClass('k'));
}

#[test]
fn a_bare_dot_excludes_javas_line_terminators() {
    assert_eq!(source("a.c"), format!("a{JAVA_DOT}c"));
    assert_eq!(source(".*"), format!("{JAVA_DOT}*"));
    // An escaped dot, a dot in a class and a dot in a quote are
    // literals, never the wildcard.
    assert_eq!(source(r"a\.c"), r"a\.c");
    assert_eq!(source("[.]"), "[.]");
    assert_eq!(source("[a[.]]"), "[a[.]]");
    assert_eq!(source(r"\Q.\E"), r"\.");
    // The rewrite is a class, so a quantifier after it and an
    // alternation around it read the same.
    assert_eq!(source("a|.+"), format!("a|{JAVA_DOT}+"));
}

#[test]
fn dot_all_keeps_the_bare_dot() {
    assert_eq!(source("(?s)a.c"), "(?s)a.c");
    // Java's ASCII `(?i)` is the rewrite's: the letters fold, the
    // engine's flag stays off.
    assert_eq!(source("(?is)a.c"), "(?s)[aA].[cC]");
    assert_eq!(source("(?s-i)a.c"), "(?s)a.c");
    // `(?-s)` turns it back off for the rest of the group.
    assert_eq!(source("(?s).(?-s)."), format!("(?s).(?-s){JAVA_DOT}"));
    assert_eq!(source("(?i-s)."), format!("(?-s){JAVA_DOT}"));
    // A flag that is not `s` leaves the dot alone.
    assert_eq!(source("(?i)."), JAVA_DOT);
    assert_eq!(source("(?iu)."), format!("(?i){JAVA_DOT}"));
}

#[test]
fn a_group_scopes_the_dot_all_flag() {
    // A scoped flag group covers its own body only.
    assert_eq!(source("(?s:.)."), format!("(?s:.){JAVA_DOT}"));
    assert_eq!(source("(?s)(?-s:.)."), format!("(?s)(?-s:{JAVA_DOT})."));
    // A bare flag setting inside a group ends at the group's `)`.
    assert_eq!(source("((?s).)."), format!("((?s).){JAVA_DOT}"));
    assert_eq!(source("(?:(?s).)."), format!("(?:(?s).){JAVA_DOT}"));
    assert_eq!(source("(?<n>(?s).)."), format!("(?<n>(?s).){JAVA_DOT}"));
    // Nested groups restore one level at a time.
    assert_eq!(
        source("(?s:(?-s:.).)."),
        format!("(?s:(?-s:{JAVA_DOT}).){JAVA_DOT}")
    );
    // A bare flag setting at the top reaches into later groups.
    assert_eq!(source("(?s)(a.)"), "(?s)(a.)");
    // A lookaround's body inherits and restores like any group.
    assert_eq!(source("(?s)(?=.)."), "(?s)(?=.).");
    assert_eq!(source("(?=(?s).)."), format!("(?=(?s).){JAVA_DOT}"));
    // A parenthesis in a class or a quote opens no group.
    assert_eq!(source("[(](?s)."), "[(](?s).");
    assert_eq!(source(r"\Q(\E(?s)."), r"\((?s).");
    assert_eq!(source(r"\((?s).\)."), r"\((?s).\).");
}

#[test]
fn the_dot_rewrite_matches_on_both_engines() {
    use crate::eval::regex_cache::regex_is_match;
    for terminator in ["\r", "\u{85}", "\u{2028}", "\u{2029}", "\n"] {
        let subject = format!("a{terminator}b");
        for pattern in ["a.b", "(?=a)a.b", "(?-s:a.b)", "(?s:a).b"] {
            assert!(
                !regex_is_match(&subject, pattern).unwrap(),
                "{pattern:?} on {subject:?}"
            );
        }
        for pattern in ["(?s)a.b", "(?s)(?=a)a.b", "(?s:a.b)", "(?s)(a)\\1?.b"] {
            assert!(
                regex_is_match(&subject, pattern).unwrap(),
                "{pattern:?} on {subject:?}"
            );
        }
    }
    assert!(regex_is_match("a\u{b}b", "a.b").unwrap());
    assert!(regex_is_match("a\u{c}b", "a.b").unwrap());
}

#[test]
fn backtracking_only_java_constructs_route_to_the_backtracking_engine() {
    assert!(matches!(engine("(?>a)b"), Engine::Backtrack));
    assert!(matches!(engine(r"\Ga"), Engine::Backtrack));
    assert!(matches!(engine(r"a\Z"), Engine::Backtrack));
    assert!(matches!(engine(r"\X"), Engine::Backtrack));
    // The rest of the Java syntax stays on the automata engine.
    for pattern in [
        r"\h",
        r"[\v]",
        r"\0101",
        r"\cA",
        "(?x)a # c",
        r"\p{InGreek}",
        r"\p{javaLowerCase}",
        r"a\b",
        "(?i)a",
        "(?U)\\w",
    ] {
        assert!(matches!(engine(pattern), Engine::Automata), "{pattern}");
    }
}

#[test]
fn the_ascii_boundary_is_spelled_for_the_engine_the_pattern_needs() {
    assert_eq!(source(r"a\b"), r"a(?-u:\b)");
    assert_eq!(source(r"(?U)a\b"), r"a\b");
    // A backtracking pattern cannot carry the automata engine's
    // inline ASCII mode, so its boundary is lookaround — including when
    // the boundary precedes the backtracking construct.
    for pattern in [r"(?=a)a\b", r"\b(?=a)a", r"\B(?=a)a"] {
        let backtracking = source(pattern);
        assert!(!backtracking.contains("(?-u"), "{pattern}: {backtracking}");
        assert!(
            backtracking.contains("(?<=[0-9A-Za-z_])"),
            "{pattern}: {backtracking}"
        );
    }
}

#[test]
fn class_range_tracking_distinguishes_literal_dashes_from_range_operators() {
    // An escaped `-` or a leading `-` is a literal member, never a range
    // operator, so a following `\v` stays Java's vertical-whitespace set.
    assert_eq!(source(r"[\-\v]"), r"[\-[\n\x0B\f\r\x{85}\x{2028}\x{2029}]]");
    assert_eq!(source(r"[-\v]"), r"[-[\n\x0B\f\r\x{85}\x{2028}\x{2029}]]");
    assert_eq!(source(r"[^-\v]"), r"[^-[\n\x0B\f\r\x{85}\x{2028}\x{2029}]]");
    assert_eq!(
        source(r"[a-z-\v]"),
        r"[a-z-[\n\x0B\f\r\x{85}\x{2028}\x{2029}]]"
    );
    // An unescaped `-` after a member IS a range operator, so `\v`
    // becomes VT (`\x0B`).
    assert_eq!(source(r"[\x01-\v]"), r"[\x01-\x0B]");
    assert_eq!(source(r"[a-\v]"), r"[a-\x0B]");
    assert_eq!(source(r"[\v-\x0D]"), r"[\x0B-\x0D]");
    assert_eq!(source(r"[\v-\v]"), r"[\x0B-\x0B]");
    // When `-` is not followed by a class member (closing bracket, nested
    // class, or set escape), `\v` stays Java's vertical-whitespace set.
    assert_eq!(source(r"[\v-]"), r"[[\n\x0B\f\r\x{85}\x{2028}\x{2029}]-]");
    assert_eq!(
        source(r"[\v-[a]]"),
        r"[[\n\x0B\f\r\x{85}\x{2028}\x{2029}]-[a]]"
    );
    assert_eq!(
        source(r"[\v-\d]"),
        r"[[\n\x0B\f\r\x{85}\x{2028}\x{2029}]-[0-9]]"
    );
}

#[test]
fn the_dialects_own_flags_never_reach_an_engine() {
    assert_eq!(source("(?u)a"), "a");
    assert_eq!(source("(?U)a"), "a");
    assert_eq!(source("(?x)a b"), "ab");
    assert_eq!(source("(?iu)a"), "(?i)a");
    assert_eq!(source("(?i)a"), "[aA]");
    assert_eq!(source("(?iu)a(?-u)b"), "(?i)a(?-i)[bB]");
    assert_eq!(source("(?m)a"), "(?m)a");
    assert_eq!(source("(?U:a)"), "(?:a)");
    assert_eq!(source("(?iu:a)b"), "(?i:a)b");
}

#[test]
fn ascii_case_folds_class_members_and_ranges() {
    assert_eq!(source("(?i)[a]"), "[aA]");
    assert_eq!(source("(?i)[a-c]"), r"[\x{61}-\x{63}\x{41}-\x{43}]");
    assert_eq!(source("(?i)[0-9]"), "[0-9]");
    assert_eq!(source("(?iu)[a]"), "(?i)[a]");
}

#[test]
fn single_character_escapes_java_reads_differently_are_hex() {
    assert_eq!(source(r"\0101"), r"\x{41}");
    assert_eq!(source(r"\0400"), r"\x{20}0");
    assert_eq!(source(r"\cA"), r"\x{1}");
    assert_eq!(source(r"\e"), r"\x{1B}");
    assert_eq!(source(r"[\0101]"), r"[\x{41}]");
    assert_eq!(source(r"\x41"), r"\x41");
}

#[test]
fn spellings_java_refuses_are_typed_rejections() {
    assert_eq!(err(r"\0"), JavaRefusal::Octal);
    assert_eq!(err(r"\08"), JavaRefusal::Octal);
    assert_eq!(err(r"a\c"), JavaRefusal::Control);
    assert_eq!(err(r"\p{alpha}"), JavaRefusal::Property);
    assert_eq!(err(r"\p{Greek}"), JavaRefusal::Property);
    assert_eq!(err(r"\p{InNoSuchBlock}"), JavaRefusal::Property);
    assert_eq!(err(r"\p{L"), JavaRefusal::Property);
    for escape in ['b', 'B', 'A', 'z', 'Z', 'G', 'X'] {
        let pattern = format!(r"[\{escape}]");
        assert_eq!(err(&pattern), JavaRefusal::InClass(escape), "{pattern}");
    }
}

#[test]
fn free_spacing_comments_end_at_any_line_terminator() {
    for terminator in ["\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"] {
        let pattern = format!("(?x)a#c{terminator}b");
        assert_eq!(source(&pattern), "ab", "{terminator:?}");
    }
    assert_eq!(source("(?x)a#c"), "a");
    assert_eq!(source(r"(?x)a\ b\#"), r"a\ b\#");
    assert_eq!(source("(?x)[a b#c\n]"), "[ab]");
    assert_eq!(source("(?x)\\Q a\\E"), r"\x{20}a");
    assert_eq!(source("(?xi)[a - c]"), r"[\x{61}-\x{63}\x{41}-\x{43}]");
    assert_eq!(
        source("(?xi)[a # comment\n - c]"),
        r"[\x{61}-\x{63}\x{41}-\x{43}]"
    );
    assert_eq!(source("(?x)[ ^ a ]"), r"[\^a]");
    assert_eq!(source("(?xi)[ ^-a]"), r"[\x{5E}-\x{61}\x{41}-\x{41}]");
    assert_eq!(source("(?xi)[^-a]"), "[^-aA]");
}

#[test]
fn anchored_mode_wraps_rewritten_source_in_non_capturing_anchors() {
    let plain = Dialect::read("a|b", Mode::Anchored).unwrap();
    assert_eq!(plain.source, "^(?:a|b)$");
    assert_eq!(plain.engine, Engine::Automata);

    let backtracking = Dialect::read(r"(a)\1", Mode::Anchored).unwrap();
    assert_eq!(backtracking.source, r"^(?:(a)\1)$");
    assert_eq!(backtracking.engine, Engine::Backtrack);

    let rewritten = Dialect::read(r"\w", Mode::Anchored).unwrap();
    assert_eq!(rewritten.source, "^(?:[0-9A-Za-z_])$");
    assert_eq!(rewritten.engine, Engine::Automata);

    // Anchoring fuses with boundary splicing in one buffer too.
    let boundary = Dialect::read(r"a\b", Mode::Anchored).unwrap();
    assert_eq!(boundary.source, r"^(?:a(?-u:\b))$");
    assert_eq!(boundary.engine, Engine::Automata);
}

#[test]
fn rewrite_amplification_is_capped_before_allocating() {
    let repeated_grapheme = r"\X".repeat(5_000);
    let backtrack_boundaries_prefix = format!("(?=a){}", r"\b".repeat(20_000));
    let backtrack_boundaries_suffix = format!("{}(?=a)", r"\b".repeat(20_000));
    let oversized_quote = format!(r"\Q{}\E", " ".repeat(300_000));
    let oversized_plain = "a".repeat(MAX_REWRITTEN_PATTERN_BYTES + 1);
    for mode in Mode::ALL {
        assert_eq!(
            Dialect::read(&repeated_grapheme, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "grapheme amplification in {mode:?}"
        );
        assert_eq!(
            Dialect::read(&backtrack_boundaries_prefix, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "backtrack boundary amplification (prefix) in {mode:?}"
        );
        assert_eq!(
            Dialect::read(&backtrack_boundaries_suffix, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "backtrack boundary amplification (suffix) in {mode:?}"
        );
        assert_eq!(
            Dialect::read(&oversized_quote, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "quoted whitespace amplification in {mode:?}"
        );
        let oversized_class_quote = format!(r"[\Q{}\E]", " ".repeat(300_000));
        assert_eq!(
            Dialect::read(&oversized_class_quote, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "in-class quoted whitespace amplification in {mode:?}"
        );
        assert_eq!(
            Dialect::read(&oversized_plain, mode).unwrap_err(),
            JavaRefusal::PatternTooLarge,
            "plain pattern over cap in {mode:?}"
        );
        // An ordinary pattern well under the cap still succeeds.
        assert!(Dialect::read(r"(?=a)\X\b", mode).is_ok());
    }
    // Just over the cap only once anchored (`^(?:` + `)$` adds 6 bytes).
    let near_cap = "a".repeat(MAX_REWRITTEN_PATTERN_BYTES - 2);
    assert!(Dialect::read(&near_cap, Mode::Search).is_ok());
    assert_eq!(
        Dialect::read(&near_cap, Mode::Anchored).unwrap_err(),
        JavaRefusal::PatternTooLarge
    );
}

#[test]
fn quoted_and_escaped_class_members_fold_ranges_honestly() {
    // Quoted class members abutting `-` under `(?i)` fold as true ranges
    // rather than expanding to two bare letters before `-`.
    assert_eq!(source(r"(?i)[\Qb\E-c]"), r"[\x{62}-\x{63}\x{42}-\x{43}]");
    assert_eq!(source(r"(?i)[a-\Qb\E]"), r"[\x{61}-\x{62}\x{41}-\x{42}]");
    assert_eq!(
        source(r"(?i)[\Qb\E-\Qc\E]"),
        r"[\x{62}-\x{63}\x{42}-\x{43}]"
    );
    assert_eq!(source(r"(?i)[\Qab\E-z]"), r"[aA\x{62}-\x{7A}\x{42}-\x{5A}]");
    assert_eq!(source(r"(?i)[a-\Qcd\E]"), r"[\x{61}-\x{63}\x{41}-\x{43}dD]");
    assert_eq!(
        source(r"(?i)[a-\Qcd\E-e]"),
        r"[\x{61}-\x{63}\x{41}-\x{43}\x{64}-\x{65}\x{44}-\x{45}]"
    );
    assert_eq!(source(r"(?i)[a\Q-\Ec]"), r"[aA\-cC]");
    assert_eq!(source(r"(?i)[\Qa-\Ec]"), r"[aA\-cC]");
    assert_eq!(source(r"(?i)[a\Q\E-c]"), r"[\x{61}-\x{63}\x{41}-\x{43}]");
    assert_eq!(source(r"(?i)[a-\Q\Ec]"), r"[\x{61}-\x{63}\x{41}-\x{43}]");
    assert_eq!(source(r"(?i)[\Qz\E-a]"), r"[\x{7A}-\x{61}]");
    // Escaped ASCII punctuation, `\v`, and a leading literal `-` as range endpoints.
    assert_eq!(source(r"(?i)[A-\[]"), r"[\x{41}-\x{5B}\x{61}-\x{7A}]");
    assert_eq!(source(r"(?i)[a-\~]"), r"[\x{61}-\x{7E}\x{41}-\x{5A}]");
    assert_eq!(source(r"(?i)[a-\]]"), r"[\x{61}-\x{5D}]");
    assert_eq!(source(r"(?i)[\v-C]"), r"[\x{B}-\x{43}\x{61}-\x{63}]");
    assert_eq!(source(r"(?i)[--B]"), r"[\x{2D}-\x{42}\x{61}-\x{62}]");
    // Quoted `:` inside a nested class is escaped; empty `\Q\E` preserves leading `^` negation.
    assert_eq!(source(r"[[\Q:\Ealpha\Q:\E]]"), r"[[\:alpha\:]]");
    assert_eq!(source(r"[\Q\E^a]"), "[^a]");
    assert_eq!(source(r"(?i)[\Q\E^-a]"), "[^-aA]");
}

#[test]
fn unterminated_name_and_hex_openers_walk_in_linear_time() {
    // Repeated unterminated `(?<`, `(?P<`, `(?'`, `\k<`, and `\x{` must
    // stop at the first non-name / non-hex byte rather than scanning to
    // the end of the pattern on each opener (quadratic DoS guard).
    for opener in ["(?<", "(?P<", "(?'", r"\k<", r"\x{"] {
        let repeated = opener.repeat(20_000);
        let start = std::time::Instant::now();
        assert_eq!(source(&repeated), repeated);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "quadratic scan suspected for repeated {opener:?}: {:?}",
            start.elapsed()
        );
    }
}
