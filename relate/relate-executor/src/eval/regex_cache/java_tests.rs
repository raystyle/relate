//! Java `Pattern` semantics the dialect reproduces through the cache:
//! the ASCII-default Unicode reading with its `(?u)` and `(?U)` flags,
//! and the Java syntax neither engine reads as Java does. Each answer
//! is the reference engine's.

use super::*;

/// `=~`: the whole string.
fn matches(text: &str, pattern: &str) -> bool {
    regex_is_match(text, pattern).unwrap()
}

/// `string.regexReplace`'s reading: anywhere in the string.
fn finds(text: &str, pattern: &str) -> bool {
    with_program(pattern, Mode::Search, |program| program.is_match(text)).unwrap()
}

fn refused(pattern: &str) -> bool {
    regex_is_match("a", pattern).is_err()
}

#[test]
fn case_insensitivity_is_ascii_unless_unicode_case_is_on() {
    assert!(matches("A", "(?i)a"));
    assert!(!matches("Å", "(?i)å"));
    assert!(matches("Å", "(?iu)å"));
    assert!(matches("Å", "(?i)(?u)å"));
    assert!(matches("Å", "(?iU)å"));
    assert!(!matches("É", "(?i)é"));
    // The Kelvin sign folds to `k` only under Unicode rules.
    assert!(!matches("\u{212A}", "(?i)k"));
    assert!(matches("\u{212A}", "(?iu)k"));
    // Escapes that name a letter fold like the letter.
    assert!(matches("a", r"(?i)\x41"));
    assert!(matches("a", r"(?i)\u0041"));
    assert!(matches("a", r"(?i)\0101"));
    assert!(matches("AB", r"(?i)\Qab\E"));
    // A backreference compares case-insensitively.
    assert!(matches("aA", r"(?i)(a)\1"));
    assert!(matches("aA", r"(?i)(?<n>a)\k<n>"));
    assert!(!matches("aA", r"(a)\1"));
}

#[test]
fn case_insensitivity_folds_class_members_and_ranges() {
    assert!(matches("B", "(?i)[a-c]"));
    assert!(matches("b", "(?i)[A-C]"));
    assert!(!matches("D", "(?i)[a-c]"));
    assert!(matches("Q", "(?i)[q]"));
    assert!(!matches("\u{212A}", "(?i)[k]"));
    assert!(matches("\u{212A}", "(?iu)[a-z]"));
    assert!(!matches("Å", "(?i)[å]"));
    assert!(matches("Å", "(?iu)[å]"));
    // A range spanning letters and other characters folds the letters.
    assert!(matches("z", "(?i)[0-Z]"));
    assert!(matches("Z", "(?i)[0-z]"));
}

#[test]
fn flag_scopes_end_with_their_group() {
    assert!(matches("Ab", "(?i:a)b"));
    assert!(!matches("AB", "(?i:a)b"));
    assert!(matches("aB", "(?i)a(?-i:B)"));
    assert!(!matches("ab", "(?i)a(?-i:B)"));
    assert!(matches("Åå", "(?u:(?i)å)å"));
    assert!(!matches("ÅÅ", "(?iu:å)(?-u:å)"));
    assert!(matches("aÅ", "(?i)(?:a(?u)å)"));
    assert!(!matches("aÅ", "(?i)(?:a(?u))å"));
}

#[test]
fn the_class_escapes_follow_unicode_character_class() {
    assert!(!matches("å", r"\w"));
    assert!(matches("å", r"(?U)\w"));
    assert!(matches("å", r"(?U:\w)"));
    assert!(!matches("å", r"(?U)(?-U:\w)"));
    assert!(!matches("٣", r"\d"));
    assert!(matches("٣", r"(?U)\d"));
    assert!(!matches("\u{2003}", r"\s"));
    assert!(matches("\u{2003}", r"(?U)\s"));
    assert!(matches("å", r"(?U)[\w]"));
    assert!(!matches("å", r"[\w]"));
}

#[test]
fn the_word_boundary_is_ascii_by_default() {
    assert!(matches("aéb", r".*a\b.*"));
    assert!(!matches("aéb", r"(?U).*a\b.*"));
    assert!(matches("é", r"(?U)\bé\b"));
    assert!(!matches("é", r"\bé"));
    assert!(matches("a b", r"a\b \bb"));
    assert!(matches("ab", r"a\Bb"));
    assert!(!matches("aé", r"a\Bé"));
    // On the backtracking engine too.
    assert!(matches("aéb", r"(?=a).*a\b.*"));
    assert!(!matches("aéb", r"(?=a)(?U).*a\b.*"));
    assert!(matches("ab", r"(?=a)a\Bb"));
    // The Kelvin sign is no ASCII word character under any fold.
    assert!(matches("a\u{212A}", r"(?iu)a\b."));
    assert!(matches("a\u{212A}", r"(?iu)(?=a)a\b."));
}

#[test]
fn posix_classes_are_ascii_unless_unicode_character_class() {
    assert!(!matches("é", r"\p{Alpha}"));
    assert!(matches("é", r"(?U)\p{Alpha}"));
    assert!(matches("é", r"\p{IsAlpha}"));
    assert!(!matches("é", r"\p{Lower}"));
    assert!(matches("é", r"(?U)\p{Lower}"));
    assert!(matches("a", r"\p{Lower}"));
    assert!(!matches("A", r"\p{Lower}"));
    assert!(matches("A", r"(?i)\p{Lower}"));
    assert!(matches("a", r"(?i)\p{Upper}"));
    assert!(!matches("é", r"(?i)\p{Upper}"));
    assert!(matches("5", r"\p{Digit}"));
    assert!(!matches("٣", r"\p{Digit}"));
    assert!(matches("!", r"\p{Punct}"));
    assert!(matches("f", r"\p{XDigit}"));
    assert!(!matches("g", r"\p{XDigit}"));
    assert!(matches(" ", r"\p{Space}"));
    assert!(matches("\t", r"\p{Blank}"));
    assert!(matches("~", r"\p{Graph}"));
    assert!(matches(" ", r"\p{Print}"));
    assert!(matches("\x7F", r"\p{Cntrl}"));
    assert!(matches("\x7F", r"\p{ASCII}"));
    assert!(!matches("é", r"\p{ASCII}"));
    assert!(matches("é", r"\P{Alpha}"));
    assert!(matches("é", r"[\P{Alpha}]"));
    assert!(!matches("é", r"[\p{Alnum}]"));
    // A name Java does not know is refused, as in Java.
    assert!(refused(r"\p{alpha}"));
    assert!(refused(r"\p{NoSuchThing}"));
}

#[test]
fn categories_scripts_and_blocks_resolve_as_in_java() {
    assert!(matches("é", r"\p{L}"));
    assert!(matches("é", r"\pL"));
    assert!(matches("é", r"\p{IsL}"));
    assert!(matches("É", r"\p{Lu}"));
    assert!(!matches("é", r"\p{Lu}"));
    assert!(matches("é", r"(?i)\p{Lu}"));
    assert!(matches("α", r"\p{IsGreek}"));
    assert!(matches("α", r"\p{sc=Greek}"));
    assert!(matches("α", r"\p{InGreek}"));
    // The block's constant is `GREEK`; its canonical name is spaced.
    assert!(refused(r"\p{InGREEK_AND_COPTIC}"));
    assert!(matches("α", r"\p{InGreek and Coptic}"));
    assert!(matches("α", r"\p{blk=Greek}"));
    assert!(!matches("a", r"\p{InGreek}"));
    assert!(matches("a", r"\P{InGreek}"));
    assert!(matches("α", r"[\p{InGreek}x]"));
    assert!(matches("é", r"\p{L1}"));
    assert!(matches("5", r"\p{LD}"));
    assert!(matches("\u{1F600}", r"\p{all}"));
    assert!(refused(r"\p{InNoSuchBlock}"));
    assert!(refused(r"\p{Greek}"));
}

#[test]
fn java_character_classes_resolve() {
    assert!(matches("a", r"\p{javaLowerCase}"));
    assert!(!matches("A", r"\p{javaLowerCase}"));
    assert!(matches("A", r"(?i)\p{javaLowerCase}"));
    assert!(matches("A", r"\p{javaUpperCase}"));
    assert!(matches("é", r"\p{javaAlphabetic}"));
    assert!(matches("٣", r"\p{javaDigit}"));
    assert!(matches("$", r"\p{javaJavaIdentifierStart}"));
    assert!(matches("5", r"\p{javaJavaIdentifierPart}"));
    assert!(!matches("5", r"\p{javaJavaIdentifierStart}"));
    assert!(matches("_", r"\p{javaUnicodeIdentifierPart}"));
    assert!(matches("\u{200B}", r"\p{javaIdentifierIgnorable}"));
    assert!(matches("\u{A0}", r"\p{javaSpaceChar}"));
    assert!(!matches("\u{A0}", r"\p{javaWhitespace}"));
    assert!(matches("\u{2003}", r"\p{javaWhitespace}"));
    assert!(matches("\u{85}", r"\p{javaISOControl}"));
    assert!(matches("(", r"\p{javaMirrored}"));
    assert!(matches("a", r"\p{javaLetterOrDigit}"));
    assert!(matches("a", r"\p{javaDefined}"));
    assert!(refused(r"\p{javaNoSuch}"));
}

#[test]
fn atomic_groups_never_give_back() {
    assert!(matches("ab", "(?>a)b"));
    assert!(!matches("abc", "(?>a|ab)c"));
    assert!(matches("abc", "(?:a|ab)c"));
    assert!(finds("xaby", "(?>a)b"));
}

#[test]
fn whitespace_escapes_are_javas_sets() {
    assert!(matches(" ", r"\h"));
    assert!(matches("\u{3000}", r"\h"));
    assert!(!matches("\n", r"\h"));
    assert!(matches("a", r"\H"));
    assert!(matches("\n", r"\v"));
    assert!(matches("\u{2028}", r"\v"));
    assert!(!matches(" ", r"\v"));
    assert!(matches(" ", r"\V"));
    assert!(matches(" ", r"[\h]"));
    assert!(matches("\x0B", r"[\v]"));
    assert!(matches("a", r"[\Hx]"));
    assert!(!matches("\n", r"[\V]"));
    // A range end reads `\v` as the one character VT.
    assert!(matches("\x05", r"[\x01-\v]"));
    assert!(matches("\x0C", r"[\v-\x0D]"));
    // An escaped `-` is a literal member, never a range operator, so
    // `[\-\v]` matches `-` and Java's vertical-whitespace set.
    for ch in ["-", "\n", "\r", "\x0B", "\u{2028}"] {
        assert!(matches(ch, r"[\-\v]"), "expected match for {ch:?}");
    }
    assert!(!matches("a", r"[\-\v]"));
    assert!(matches("-", r"[-\v]"));
    assert!(matches("\n", r"[-\v]"));
    assert!(!matches("a", r"[-\v]"));
}

#[test]
fn x_is_one_grapheme_cluster() {
    assert!(matches("e", r"\X"));
    assert!(matches("e\u{301}", r"\X"));
    assert!(matches("\r\n", r"\X"));
    assert!(!matches("ab", r"\X"));
    assert!(matches("ab", r"\X\X"));
    assert!(matches("\u{1F468}\u{200D}\u{1F469}", r"\X"));
    assert!(matches("\u{1F1F8}\u{1F1EA}", r"\X"));
    assert!(refused(r"[\X]"));
}

#[test]
fn z_is_the_end_before_a_final_terminator() {
    assert!(matches("a", r"a\Z"));
    assert!(!matches("a\n", r"a\Z"));
    assert!(finds("a\n", r"a\Z"));
    assert!(finds("a\r\n", r"a\Z"));
    assert!(finds("a\u{2028}", r"a\Z"));
    assert!(!finds("a\n\n", r"a\Z"));
    assert!(!finds("a\r\r", r"a\Z"));
    assert!(finds("a", r"a\Z"));
    assert!(matches("a", r"a\z"));
    assert!(refused(r"[\Z]"));
}

#[test]
fn g_is_the_end_of_the_previous_match() {
    assert!(matches("a", r"\Ga"));
    assert!(finds("ab", r"\Ga"));
    assert!(!finds("ba", r"\Ga"));
    assert!(refused(r"[\G]"));
}

#[test]
fn octal_and_control_escapes_name_one_character() {
    assert!(matches("A", r"\0101"));
    assert!(matches("\0", r"\00"));
    assert!(matches("\x08", r"\010"));
    assert!(matches("\u{FF}", r"\0377"));
    assert!(matches(" 0", r"\0400"));
    assert!(matches("A", r"[\0101]"));
    assert!(matches("B", r"[\0101-\0103]"));
    assert!(refused(r"\0"));
    assert!(refused(r"\08"));
    assert!(matches("\u{1}", r"\cA"));
    assert!(matches("\u{1B}", r"\c["));
    assert!(matches("\u{7F}", r"\c?"));
    assert!(matches("\u{1}", r"[\cA]"));
    assert!(refused(r"a\c"));
    assert!(matches("\u{1B}", r"\e"));
}

#[test]
fn free_spacing_strips_whitespace_and_comments() {
    assert!(matches("a", "(?x)a # comment"));
    assert!(matches("ab", "(?x)a # comment\nb"));
    assert!(matches("ab", "(?x) a b "));
    assert!(matches("a b", r"(?x)a\ b"));
    assert!(matches("a#b", r"(?x)a\#b"));
    assert!(matches("#", r"(?x)[a\#]"));
    assert!(!matches(" ", "(?x)[a b]"));
    assert!(matches("b", "(?x)[a b]"));
    assert!(matches("ab", "(?x:a b)"));
    assert!(!matches("ab", "(?x:a) b"));
    assert!(matches("a b", "(?x:a)\\ b"));
    assert!(matches("a", "a(?x)# trailing"));
    assert!(matches("ab", "(?x)a#c\rb"));
    // A comment is a comment inside a class too, as in Java.
    assert!(matches("b", "(?x)[a#c\nb]"));
    assert!(!matches("#", "(?x)[a#c\nb]"));
    // On the search path, and the backtracking engine (including braced hex
    // whitespace from `\Q…\E` on both engines).
    assert!(finds("xay", "(?x)a # comment"));
    assert!(matches("ab", "(?x)(?=a) a b # c"));
    assert!(matches(" a", r"(?x)(?=\x{20})\Q a\E"));
    assert!(matches(" ", r"(?x)(?=\x{20})[\Q \E]"));
}

#[test]
fn the_replace_path_reads_the_same_dialect() {
    assert!(finds("xaéb", r"a\b"));
    assert!(!finds("Å", "(?i)å"));
    assert!(finds("Å", "(?iu)å"));
    assert!(finds("x α", r"\p{InGreek}"));
    assert!(finds("x\u{1}", r"\cA"));
    assert!(finds("a\tb", r"\h"));
}

#[test]
fn everything_outside_the_rewrite_keeps_its_unicode_behavior() {
    // Java's `.`, negated classes and `\p{…}` are Unicode-aware, and
    // non-ASCII literals match themselves — none of it is rewritten.
    assert!(matches("é", "."));
    assert!(matches("é", "[^a]"));
    assert!(matches("é", r"\p{L}"));
    assert!(matches("é", "é"));
    assert!(matches("日本語", "日本語"));
    assert!(!matches("é", "[^é]"));
    // Java's default `\b` is ASCII, like the class escapes: `é` is no
    // word character, so `a` before it ends a word.
    assert!(!matches("é", r"\bé\b"));
    assert!(!matches("aé", r"a\Bé"));
    assert!(matches("aé", r"a\bé"));
    // Inline flags and groups keep working.
    assert!(matches("a", "(?i)A"));
    assert!(matches("a", "(?<n>a)"));
    assert!(!matches("ab", "a|b"));
    // An escaped backslash is a literal `\`, so the `w` after it is an
    // ordinary character, never a class escape.
    assert!(matches(r"\w", r"\\w"));
    assert!(!matches("a", r"\\w"));
    // The ASCII sets survive an inline `(?x)`, which strips literal
    // whitespace from a pattern.
    assert!(matches(" ", r"(?x)\s"));
}

/// The ADR-0763 boundary, pinned: constructs the reference engine
/// accepts and neither engine below does stay errors — a change in
/// either engine's answer here is a finding, not noise.
#[test]
fn the_reference_engines_laxer_spellings_stay_refused() {
    // A backreference to a group the pattern never defines: Java
    // compiles a never-matching pattern, both engines reject.
    assert!(refused(r"a\1"));
    // A two-digit backreference past the group count: Java reads it
    // as `\1` then a literal `2`, the backtracking engine rejects.
    assert!(refused(r"(a)\12"));
    // A quantified lookaround: Java accepts, the backtracking engine
    // rejects. (Possessive quantifiers are a different story — the automata
    // engine reads `a++` as the nested repetition `(a+)+`, a
    // pre-existing reading, not a rejection.)
    assert!(refused(r"(?=a)*a"));
}

#[test]
fn unicode_flag_bitmask_matches_java_pattern() {
    // `(?U)` sets both `UNICODE_CHARACTER_CLASS` and `UNICODE_CASE`, so
    // `(?-U)` clears both (even if `(?u)` was also set explicitly).
    assert!(!matches("Ä", "(?iuU)(?-U)ä"));
    assert!(!matches("ä", r"(?iuU)(?-U)\w"));
    assert!(!matches("Ä", "(?iU)(?-U)ä"));
    // `(?-u)` clears only `UNICODE_CASE`, leaving `UNICODE_CHARACTER_CLASS` on.
    assert!(!matches("Ä", "(?iU)(?-u)ä"));
    assert!(matches("A", "(?iU)(?-u)a"));
    assert!(matches("ä", r"(?iU)(?-u)\w"));
}

#[test]
fn free_spacing_inside_character_classes_preserves_ranges_and_leading_caret() {
    // Whitespace and comments around `-` stay a folded range, never a
    // literal `-` next to folded single letters.
    assert!(matches("B", "(?xi)[a - c]"));
    assert!(matches("b", "(?xi)[a - c]"));
    assert!(!matches("[", "(?xi)[a - c]"));
    assert!(!matches(" ", "(?xi)[a - c]"));
    assert!(!matches("-", "(?xi)[a - c]"));
    assert!(matches("a", "(?xi)[a # comment\n - c]"));
    assert!(matches("B", "(?xi)[a # comment\n - c]"));
    assert!(!matches("[", "(?xi)[a # comment\n - c]"));
    assert!(refused("(?xi)[ a - Z ]"));
    // Leading `(?x)` whitespace after `[` prevents `^` from negating the class.
    assert!(matches("^", "(?x)[ ^ a ]"));
    assert!(matches("a", "(?x)[ ^ a ]"));
    assert!(!matches("b", "(?x)[ ^ a ]"));
    assert!(!matches(" ", "(?x)[ ^ a ]"));
    // And a literal `^` after leading `(?x)` whitespace can start a range.
    for ch in ["^", "_", "`", "a", "A"] {
        assert!(matches(ch, "(?xi)[ ^-a]"), "expected match for {ch:?}");
    }
    for ch in ["b", "z", "B"] {
        assert!(!matches(ch, "(?xi)[ ^-a]"), "unexpected match for {ch:?}");
    }
    assert!(matches("^", "(?x)[ ^-a]"));
    assert!(matches("_", "(?x)[ ^-a]"));
    assert!(matches("a", "(?x)[ ^-a]"));
    assert!(!matches("A", "(?x)[ ^-a]"));
    // Without whitespace between `[` and `^`, the class is negated as usual.
    assert!(matches("b", "(?xi)[^-a]"));
    assert!(!matches("-", "(?xi)[^-a]"));
    assert!(!matches("a", "(?xi)[^-a]"));
    assert!(!matches("A", "(?xi)[^-a]"));
    // Java's `RemoveQEQuoting` strips an empty `\Q\E` before parsing the
    // class, so `[\Q\E^a]` is negated `[^a]`, whereas a quoted `[\Q^a\E]`
    // or `(?x)` trivia before `^` keeps `^` literal.
    assert!(matches("^", r"[\Q\E^a]"));
    assert!(!matches("a", r"[\Q\E^a]"));
    assert!(matches("b", r"[\Q\E^a]"));
    assert!(matches("^", r"[\Q^a\E]"));
    assert!(matches("a", r"[\Q^a\E]"));
    assert!(!matches("b", r"[\Q^a\E]"));
    assert!(matches("^", r"(?x)[ \Q\E^a]"));
    assert!(matches("a", r"(?x)[ \Q\E^a]"));
    assert!(!matches("b", r"(?x)[ \Q\E^a]"));
}

#[test]
fn colons_inside_character_classes_match_literally_on_both_engines() {
    for prefix in ["", "(?=.)"] {
        let p = |pat: &str| format!("{prefix}{pat}");
        assert!(matches("9", &p("[9-:]")));
        assert!(matches(":", &p("[9-:]")));
        assert!(!matches("8", &p("[9-:]")));
        assert!(!matches(";", &p("[9-:]")));
        assert!(matches(":", &p("[:-@]")));
        assert!(matches("?", &p("[:-@]")));
        assert!(matches("@", &p("[:-@]")));
        assert!(!matches("9", &p("[:-@]")));
        assert!(matches(":", &p("[:alpha:]")));
        assert!(matches("a", &p("[:alpha:]")));
        assert!(!matches("A", &p("[:alpha:]")));
        assert!(matches(":", &p("[a:b]")));
        assert!(matches("a", &p("[a:b]")));
        assert!(!matches("c", &p("[a:b]")));
    }
    // Nested `[[:alpha:]]` is a literal set on the automata engine.
    assert!(matches(":", "[[:alpha:]]"));
    assert!(matches("a", "[[:alpha:]]"));
    assert!(!matches("A", "[[:alpha:]]"));
}

#[test]
fn unicode_word_predicate_matches_java_word_set() {
    assert!(matches("a", r"\p{IsWord}"));
    assert!(matches("é", r"\p{IsWord}"));
    assert!(matches("5", r"\p{IsWord}"));
    assert!(matches("_", r"\p{IsWord}"));
    assert!(matches("\u{200C}", r"\p{IsWord}"));
    assert!(!matches("!", r"\p{IsWord}"));
}
