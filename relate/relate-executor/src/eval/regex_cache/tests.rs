//! The compiled-pattern cache's tests, in the module's sibling file so
//! the production module stays the cache and the engine seam alone.

use super::*;

#[test]
fn matches_the_whole_string_and_keeps_alternation_anchored() {
    assert!(regex_is_match("abc", "a.c").unwrap());
    assert!(!regex_is_match("21_val", "1_.*").unwrap());
    assert!(regex_is_match("b", "a|b").unwrap());
    assert!(!regex_is_match("bx", "a|b").unwrap());
}

#[test]
fn the_search_mode_is_keyed_apart_from_the_anchored_one() {
    // The same text is two programs: whole-string for `=~`, anywhere
    // for `string.regexReplace`; each is cached under its own mode.
    assert!(!regex_is_match("xabcx", "abc").unwrap());
    for _ in 0..2 {
        assert!(with_program("abc", Mode::Search, |program| program.is_match("xabcx")).unwrap());
    }
    assert!(!regex_is_match("xabcx", "abc").unwrap());
    COMPILED.with(|c| {
        let table = &c.borrow().0;
        assert_eq!(
            table.iter().filter(|slot| &*slot.pattern == "abc").count(),
            2
        );
    });
}

#[test]
fn a_cached_pattern_answers_like_a_fresh_one() {
    for _ in 0..3 {
        assert!(regex_is_match("hello", "h.*o").unwrap());
        assert!(!regex_is_match("help", "h.*o").unwrap());
    }
}

#[test]
fn an_invalid_pattern_is_never_cached() {
    for _ in 0..3 {
        assert!(regex_is_match("x", "(").is_err());
    }
    // A trailing lone backslash is one the dialect rewrite leaves to
    // the compile, which rejects it as before.
    assert!(regex_is_match("a", r"a\").is_err());
    COMPILED.with(|c| assert!(c.borrow().0.iter().all(|slot| &*slot.pattern != "(")));
}

/// A lookaround or backreference pattern compiles on the second
/// engine and answers from the cache like any other: three rounds
/// over the same pattern, all true, one program.
#[test]
fn a_backtracking_pattern_is_cached_and_answers_like_a_fresh_one() {
    for _ in 0..3 {
        assert!(regex_is_match("a", r"(?=a)a").unwrap());
        assert!(regex_is_match("aa", r"(a)\1").unwrap());
        assert!(regex_is_match("aa", r"(?<n>a)\k<n>").unwrap());
    }
    // A parse failure on the second engine is never cached either.
    assert!(regex_is_match("a", "(?=a").is_err());
    COMPILED.with(|c| {
        assert!(c.borrow().0.iter().all(|slot| &*slot.pattern != "(?=a"));
        assert!(c
            .borrow()
            .0
            .iter()
            .filter(|slot| &*slot.pattern == r"(a)\1")
            .all(|slot| matches!(slot.entry, Entry::Compiled(_))));
    });
}

#[test]
fn an_over_budget_program_answers_uncached_from_the_default_limits() {
    // `a{100000}`'s compiled program is past the cached budget but
    // under the crate default, so it answers exactly as before; the
    // table remembers it as over budget, never as a program.
    let pattern = "a{100000}";
    let text = "a".repeat(100_000);
    for _ in 0..2 {
        assert!(regex_is_match(&text, pattern).unwrap());
    }
    COMPILED.with(|c| {
        let table = &c.borrow().0;
        assert!(table
            .iter()
            .filter(|slot| &*slot.pattern == pattern)
            .all(|slot| matches!(slot.entry, Entry::OverBudget)));
        assert_eq!(
            table
                .iter()
                .filter(|slot| &*slot.pattern == pattern)
                .count(),
            1
        );
    });
}

#[test]
fn a_long_pattern_matches_but_is_never_cached() {
    let long = format!("{}x", "a".repeat(MAX_CACHED_PATTERN_BYTES));
    let text = format!("{}x", "a".repeat(MAX_CACHED_PATTERN_BYTES));
    for _ in 0..3 {
        assert!(regex_is_match(&text, &long).unwrap());
    }
    COMPILED.with(|c| {
        assert!(c
            .borrow()
            .0
            .iter()
            .all(|slot| slot.pattern.len() <= MAX_CACHED_PATTERN_BYTES))
    });
}

#[test]
fn a_hit_pattern_is_not_the_next_eviction_victim() {
    // Prime a full table with "a|b" sunk to the front: the next
    // eviction victim. The hit that follows refreshes it to the back,
    // so the one distinct insert evicts the oldest primed pattern
    // instead — without the refresh, "a|b" itself would be gone.
    assert!(regex_is_match("b", "a|b").unwrap());
    for i in 0..(CACHED_PATTERNS - 1) {
        assert!(regex_is_match("a", &format!("a|p{i}")).unwrap());
    }
    assert!(regex_is_match("b", "a|b").unwrap());
    assert!(regex_is_match("a", "a|q").unwrap());
    COMPILED.with(|c| {
        let table = &c.borrow().0;
        assert!(table.iter().any(|slot| &*slot.pattern == "a|b"));
        assert!(table.iter().all(|slot| &*slot.pattern != "a|p0"));
        assert_eq!(table.len(), CACHED_PATTERNS);
    });
}

/// Every assertion below is the answer `java.util.regex.Pattern`
/// gives, which is the dialect `=~` documents.
#[test]
fn the_class_escapes_are_ascii_as_in_java() {
    // The Unicode letters a Unicode-aware `\w` would take.
    assert!(!regex_is_match("é", r"\w+").unwrap());
    assert!(!regex_is_match("日本語", r"\w+").unwrap());
    assert!(!regex_is_match("١", r"\w").unwrap());
    // ASCII word characters still match: `[a-zA-Z_0-9]`.
    assert!(regex_is_match("a", r"\w+").unwrap());
    assert!(regex_is_match("_", r"\w").unwrap());
    assert!(regex_is_match("5", r"\w").unwrap());
    // `\s` is the six ASCII whitespace characters, so U+00A0 is out
    // and U+000B is in.
    assert!(!regex_is_match("\u{a0}", r"\s").unwrap());
    assert!(regex_is_match(" ", r"\s").unwrap());
    assert!(regex_is_match("\u{b}", r"\s").unwrap());
    assert!(!regex_is_match("\u{1c}", r"\s").unwrap());
    // `\d` is `[0-9]`, not every Unicode decimal digit.
    assert!(regex_is_match("1", r"\d").unwrap());
    assert!(!regex_is_match("١", r"\d").unwrap());
    // The negations are the exact complements, so a Unicode letter is
    // `\W`, `\S` and `\D` at once.
    assert!(regex_is_match("é", r"\W").unwrap());
    assert!(!regex_is_match("a", r"\W").unwrap());
    assert!(regex_is_match("é", r"\S").unwrap());
    assert!(!regex_is_match(" ", r"\S").unwrap());
    assert!(regex_is_match("é", r"\D").unwrap());
    assert!(!regex_is_match("0", r"\D").unwrap());
}

#[test]
fn a_class_escape_reads_the_same_inside_a_character_class() {
    // The ASCII set is spliced, so it carries into a class, a negated
    // class and an intersection exactly as Java's does.
    assert!(!regex_is_match("é", r"[\w]").unwrap());
    assert!(regex_is_match("a", r"[\w]").unwrap());
    assert!(regex_is_match("é", r"[^\w]").unwrap());
    assert!(!regex_is_match("a", r"[^\w]").unwrap());
    assert!(regex_is_match("é", r"[\W]").unwrap());
    assert!(!regex_is_match("é", r"[^\W]").unwrap());
    assert!(!regex_is_match("é", r"[\w\s]").unwrap());
    assert!(regex_is_match("é", r"[\S]").unwrap());
    assert!(regex_is_match("é", r"[\D]").unwrap());
    assert!(regex_is_match("é", r"[^\wx]").unwrap());
    assert!(!regex_is_match("x", r"[^\wx]").unwrap());
    assert!(regex_is_match("b", r"[\w&&[^ac]]").unwrap());
    assert!(!regex_is_match("a", r"[\w&&[^ac]]").unwrap());
    // A quantified or alternated escape keeps its shape: the splice is
    // one class, never a bare sequence an operator could split.
    assert!(regex_is_match("a_9", r"\w{3}").unwrap());
    assert!(regex_is_match("é", r"\w|\W").unwrap());
}

#[test]
fn a_posix_bracket_class_is_the_literal_set_java_reads() {
    // Java has no POSIX bracket classes: `[[:alpha:]]` is a nested set
    // of `:`, `a`, `l`, `p`, `h`.
    assert!(!regex_is_match("A", "[[:alpha:]]").unwrap());
    assert!(!regex_is_match("x", "[[:alpha:]]").unwrap());
    assert!(regex_is_match("a", "[[:alpha:]]").unwrap());
    assert!(regex_is_match("h", "[[:alpha:]]").unwrap());
    assert!(regex_is_match(":", "[[:alpha:]]").unwrap());
    // Same for a name the engines would otherwise take, and for
    // one they would reject outright.
    assert!(!regex_is_match("0", "[[:digit:]]").unwrap());
    assert!(regex_is_match("d", "[[:digit:]]").unwrap());
    assert!(regex_is_match("b", "[[:bogus:]]").unwrap());
    assert!(!regex_is_match("a", "[[:bogus:]]").unwrap());
    // Negated, nested deeper, or beside another member — still the
    // literal reading.
    assert!(regex_is_match("^", "[[:^alpha:]]").unwrap());
    assert!(!regex_is_match("x", "[[:^alpha:]]").unwrap());
    assert!(regex_is_match("a", "[[[:alpha:]]]").unwrap());
    assert!(!regex_is_match("x", "[[[:alpha:]]]").unwrap());
    assert!(regex_is_match("x", "[[:alpha:]x]").unwrap());
    // A single bracket pair is the same set without the nesting.
    assert!(regex_is_match("a", "[:alpha:]").unwrap());
    assert!(!regex_is_match("A", "[:alpha:]").unwrap());
}

/// Lookaround on the backtracking engine: every answer below is
/// `java.util.regex.Pattern`'s, including the whole-string reading
/// of `=~` — a lookbehind at position 0 fails exactly as the
/// reference engine's `matches()` does.
#[test]
fn lookaround_answers_as_java_does() {
    // The ticket's own scenarios.
    assert!(regex_is_match("a", r"(?=a)a").unwrap());
    assert!(regex_is_match("a", r"a(?!b)").unwrap());
    assert!(!regex_is_match("ab", r"a(?!b)").unwrap());
    assert!(regex_is_match("aa", r"(a)\1").unwrap());
    assert!(!regex_is_match("a", r"\R").unwrap());
    assert!(regex_is_match(".*", r"\Q.*\E").unwrap());
    // Lookbehind: at position 0 there is nothing behind, so the
    // whole-string match fails; with a character consumed first it
    // holds.
    assert!(!regex_is_match("ab", r"(?<=a)b").unwrap());
    assert!(!regex_is_match("aa", r"(?<=a)a").unwrap());
    assert!(regex_is_match("ab", r"a(?<=a)b").unwrap());
    assert!(regex_is_match("b", r"(?<!a)b").unwrap());
    assert!(!regex_is_match("ab", r"a(?<!a)b").unwrap());
    assert!(!regex_is_match("cb", r"a(?<!a)b").unwrap());
    // Java's variable-length lookbehind, negative and alternation
    // forms.
    assert!(regex_is_match("ab", r"a(?<=a+)b").unwrap());
    assert!(!regex_is_match("aab", r"a(?<=a+)b").unwrap());
    assert!(regex_is_match("aab", r"aa(?<=a+)b").unwrap());
    // Lookahead with a capture, and inline flags in front.
    assert!(regex_is_match("a", r"(?=(a))a").unwrap());
    assert!(regex_is_match("a", r"(?i)(?=A)a").unwrap());
    // Backreferences: numbered, named, optional, nested, and a
    // forward reference that never matches.
    assert!(!regex_is_match("ab", r"(a)\1").unwrap());
    assert!(regex_is_match("aa", r"(?<n>a)\k<n>").unwrap());
    assert!(regex_is_match("a", r"(a)\1?").unwrap());
    assert!(regex_is_match("aa", r"((a))\2").unwrap());
    assert!(!regex_is_match("aa", r"\1(a)").unwrap());
    assert!(!regex_is_match("aA", r"(a)\1").unwrap());
}

/// `\R` translated onto both engines: the eight linebreaks Java
/// names, the `\r\n` pair one arm, and the backtracking that lets
/// `\R\R` still cover `"\r\n"` (ADR-0763).
#[test]
fn r_is_javas_linebreak() {
    for linebreak in [
        "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
    ] {
        assert!(regex_is_match(linebreak, r"\R").unwrap(), "{linebreak:?}");
    }
    assert!(!regex_is_match("a", r"\R").unwrap());
    assert!(!regex_is_match("a\n", r"\R").unwrap());
    // The pair is one arm first: `\R\R` covers `"\r\n"` only by the
    // first `\R` taking just the `\r`, which preference-order
    // backtracking finds — Java's answer. A string of linebreaks is
    // that many `\R`s, however the pairs and singles fall.
    assert!(regex_is_match("\r\n", r"\R\R").unwrap());
    assert!(regex_is_match("\r\n\n", r"\R\R").unwrap());
    assert!(regex_is_match("\n\r\n", r"\R\R").unwrap());
    assert!(regex_is_match("\r\n\r", r"\R\R").unwrap());
    assert!(regex_is_match("\r\n\n\r", r"\R+").unwrap());
    assert!(!regex_is_match("\r\na", r"\R\R").unwrap());
    assert!(regex_is_match("a\r\nb", r"a\Rb").unwrap());
    // Inside a character class Java refuses the escape, and so does
    // the dialect, on either engine.
    assert!(regex_is_match("\n", r"[\R]").is_err());
    assert!(regex_is_match("\n", r"[a\R]").is_err());
    assert!(regex_is_match("a", r"(?=a)[\R]").is_err());
}

/// `\Q…\E` translated onto both engines: the span is literal, an
/// unterminated quote runs to the end, and flags around it keep
/// their Java reading (ADR-0763).
#[test]
fn q_e_is_javas_literal_quote() {
    assert!(regex_is_match("a.c", r"\Qa.c\E").unwrap());
    assert!(!regex_is_match("abc", r"\Qa.c\E").unwrap());
    assert!(regex_is_match("(a)*$", r"\Q(a)*$\E").unwrap());
    assert!(regex_is_match("$", r"\Q$\E").unwrap());
    assert!(regex_is_match("", r"\Q\E").unwrap());
    assert!(regex_is_match("|", r"\Q|\E").unwrap());
    // Unterminated: quoted to the end.
    assert!(regex_is_match("abc", r"\Qabc").unwrap());
    assert!(regex_is_match("a.c*", r"\Qa.c*").unwrap());
    // After the closing `\E` the pattern is ordinary again.
    assert!(regex_is_match("abc", r"\Qab\Ec").unwrap());
    assert!(regex_is_match("axc", r"\Qa\E.c").unwrap());
    // A nested `\Q` and a `\R` are span text.
    assert!(regex_is_match(r"a\Qb", r"\Qa\Qb\E").unwrap());
    // A quoted span's leading digit is a literal, never the second
    // digit of a two-digit backreference: Java reads `(a)\1\Q1x\E`
    // as \1 then the literal `1x`.
    assert!(regex_is_match("aa1x", r"(a)\1\Q1x\E").unwrap());
    assert!(!regex_is_match("aax", r"(a)\1\Q1x\E").unwrap());
    assert!(regex_is_match(r"\R", r"\Q\R\E").unwrap());
    assert!(!regex_is_match("a", r"\Q\R\E").unwrap());
    // Inline flags before the quote still reach the span's letters;
    // an inline `(?x)` does not strip the span's whitespace.
    assert!(regex_is_match("a", r"(?i)\QA\E").unwrap());
    assert!(regex_is_match(" a", r"(?x)\Q a\E").unwrap());
    assert!(!regex_is_match("a", r"(?x)\Q a\E").unwrap());
    // Inside a character class the span is escaped members, which is
    // Java's reading of a quoted class.
    assert!(regex_is_match("]", r"[\Q]\E]").unwrap());
    assert!(regex_is_match("^", r"[\Q^\E]").unwrap());
    assert!(regex_is_match("b", r"[\Qab\E]").unwrap());
    assert!(regex_is_match(".", r"[\Qa.c\E]").unwrap());
    assert!(regex_is_match("[", r"[\Q\[\E]").unwrap());
    // A lone `\E`, one no quote opened, stays refused — Java's own
    // rejection.
    assert!(regex_is_match("a", r"\E").is_err());
    assert!(regex_is_match("ab", r"a\Eb").is_err());
}

/// The backtracking budget's refusal: the pattern is valid, the
/// answer is an execution error naming the bound — never the
/// invalid-pattern error (ADR-0763).
#[test]
fn a_backtracking_budget_refusal_is_an_execution_error() {
    // Every match of this pattern backtracks quadratically before
    // concluding false: short input answers, long input passes the
    // budget. (A pure alternation explosion does not reach the
    // budget — the engine's state memoization answers those fast —
    // which is why the refuser needs the backreference.)
    let pattern = r"(?:(a+)(?=\1))+";
    assert!(!regex_is_match("aaaa", pattern).unwrap());
    let text = "a".repeat(1000);
    let error = regex_is_match(&text, pattern).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("regex backtracking limit exceeded"),
        "wrong refusal text: {message}"
    );
    assert!(!message.contains("invalid regular expression"));
}

#[test]
fn every_mode_carries_the_same_defaults() {
    // The dialect is applied at the seam both modes compile through,
    // so `string.regexReplace`'s `\w` is as ASCII as `=~`'s, and its
    // POSIX-looking brackets as literal. Stated over the enum's own
    // table, so a new mode is covered here the moment it is declared.
    for mode in Mode::ALL {
        assert!(with_program("é", mode, |program| program.is_match("é")).unwrap());
        assert!(with_program(r"\w+", mode, |program| program.is_match("abc")).unwrap());
        assert!(!with_program(r"\w+", mode, |program| program.is_match("é")).unwrap());
        assert!(!with_program("[[:alpha:]]", mode, |program| program.is_match("A")).unwrap());
        assert!(with_program("[[:alpha:]]", mode, |program| program.is_match("a")).unwrap());
        // The second engine serves both modes with the same dialect.
        assert!(with_program(r"(?=a)a", mode, |program| program.is_match("a")).unwrap());
        assert!(with_program(r"(a)\1", mode, |program| program.is_match("aa")).unwrap());
        assert!(with_program(r"\Q.*\E", mode, |program| program.is_match(".*")).unwrap());
        assert!(with_program(r"\R", mode, |program| program.is_match("\n")).unwrap());
    }
}

#[test]
fn the_table_stays_bounded_under_distinct_patterns() {
    for i in 0..(CACHED_PATTERNS * 4) {
        assert!(regex_is_match("a", &format!("a|b{i}")).unwrap());
    }
    COMPILED.with(|c| assert_eq!(c.borrow().0.len(), CACHED_PATTERNS));
    // The first pattern was evicted and still answers correctly.
    assert!(regex_is_match("a", "a|b0").unwrap());
}

#[test]
fn with_program_releases_cache_borrow_before_callback() {
    // Prime a cached hit, then re-enter `with_program` from inside the
    // callback: no `RefMut` borrow is held across `use_program`.
    assert!(regex_is_match("a", "reentrant_outer").is_ok());
    let matched = with_program("reentrant_outer", Mode::Anchored, |outer| {
        let inner = regex_is_match("b", "reentrant_inner")?;
        Ok(outer.is_match("reentrant_outer")? && !inner)
    })
    .unwrap();
    assert!(matched);
}
