//! The fulltext query scanner: the query text split into lexical tokens
//! (words with quotes and escapes resolved, leading `+`/`-`/`!` clause
//! modifiers, `field:(` prefixes, and grouping parentheses) and the `~N` /
//! `^B` suffix grammar. [`super::parse`] reads its tokens.

use relate_core::{Error, Result};

use super::super::analyzer::has_token;
use super::super::wildcard::Pattern;
use super::Occur;

/// Lucene's `FuzzyQuery` ceiling on edits (its Levenshtein automata stop at
/// distance 2) and the default a bare `~` selects.
pub(super) const MAX_FUZZY_EDITS: u8 = 2;

/// The fuzzy part of a `~` suffix before it meets its term's length.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Fuzz {
    /// `~N`: an edit bound (already clamped to [`MAX_FUZZY_EDITS`]).
    Edits(u8),
    /// `~x`, `0 <= x < 1`: Lucene's minimum similarity, a bound relative to
    /// the term's length.
    MinSimilarity(f64),
}

impl Fuzz {
    /// The edit bound for a term of `chars` characters (Lucene's
    /// `FuzzyQuery.floatToEdits`: similarity 0 is exact, otherwise
    /// `floor((1 - s) * len)` capped at the maximum).
    pub(super) fn edits_for(self, chars: usize) -> u8 {
        match self {
            Self::Edits(edits) => edits,
            Self::MinSimilarity(0.0) => 0,
            Self::MinSimilarity(s) => {
                // In [0, MAX_FUZZY_EDITS] after the cap, so the cast is exact.
                ((1.0 - s) * chars as f64)
                    .floor()
                    .min(f64::from(MAX_FUZZY_EDITS)) as u8
            }
        }
    }
}

/// The `~N` / `^B` tail of one query word.
#[derive(Clone, Copy)]
pub(super) struct Suffix {
    pub(super) fuzzy: Option<Fuzz>,
    pub(super) boost: f64,
}

/// A leading clause modifier (`+` required, `-` or `!` prohibited) scanned at
/// the start of a clause or group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Modifier {
    Plus,
    Minus,
    Bang,
}

impl Modifier {
    const ALL: [Self; 3] = [Self::Plus, Self::Minus, Self::Bang];

    /// The symbol character and [`Occur`] role of each modifier — one
    /// exhaustive `match`, so adding a variant is a compile-time error rather
    /// than a runtime index panic.
    const fn entry(self) -> (char, Occur) {
        match self {
            Self::Plus => ('+', Occur::Must),
            Self::Minus => ('-', Occur::MustNot),
            Self::Bang => ('!', Occur::MustNot),
        }
    }

    pub(super) fn from_char(c: char) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_char() == c)
    }

    pub(super) fn strip_leading(text: &str) -> Option<(Self, &str)> {
        Self::ALL
            .into_iter()
            .find_map(|m| text.strip_prefix(m.as_char()).map(|rest| (m, rest)))
    }

    pub(super) fn as_char(self) -> char {
        self.entry().0
    }

    pub(super) fn occur(self) -> Occur {
        self.entry().1
    }
}

/// Characters the later stages read as syntax; a literal one travels as `\c`
/// (the pattern parser unescapes it, the field splitter, leading-form guard
/// and suffix splitter skip it).
fn is_syntax(c: char) -> bool {
    matches!(c, '*' | '?' | '\\' | ':' | '/')
        || SUFFIX_MARKERS.contains(&c)
        || Modifier::from_char(c).is_some()
}

/// The Lucene construct an unsupported character belongs to, for the
/// rejection text; `None` for a character this parser reads as text.
fn unsupported(c: char) -> Option<&'static str> {
    match c {
        '[' | ']' | '{' | '}' => Some("range brackets"),
        _ => None,
    }
}

/// The markers that open a `~N` / `^B` suffix — the one spelling this
/// splitter and the parser's glue stage (`super::attach_suffixes`) share.
pub(super) const SUFFIX_MARKERS: [char; 2] = ['~', '^'];

/// The first position of one of `targets` in `text` that no backslash
/// escapes.
pub(super) fn find_unescaped(text: &str, targets: &[char]) -> Option<usize> {
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if targets.contains(&c) {
            return Some(at);
        }
    }
    None
}

/// How a scanned query word was written — determines both whether it can act
/// as a boolean operator (`AND`/`OR`/`NOT`) and whether multi-token analysis
/// forms an exact phrase (matching Lucene's `autoGeneratePhraseQueries = false`
/// as used by Neo4j: only `"..."` quoted terms become phrases; unquoted
/// backslash escapes stay ordinary OR terms).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WordKind {
    /// Unquoted, unescaped word: may be an operator, wildcard, or plain terms.
    #[default]
    Plain,
    /// Unquoted word with at least one backslash escape: never an operator,
    /// and multi-token analysis emits ordinary OR terms.
    Escaped,
    /// Quoted term (`"..."`, optionally preceded by a `field:` prefix): never
    /// an operator, and multi-token analysis emits an exact phrase.
    Quoted,
}

/// One scanned query word: its text, its [`WordKind`], and whether its last
/// character was an unescaped `:` (`field:` prefix a following quoted term
/// attaches to, e.g. `title:"alpha"`). A non-plain word is never an operator,
/// a clause modifier or a regular expression — its characters are what the
/// analyzer reads.
#[derive(Debug, Default)]
pub(super) struct Word {
    pub(super) text: String,
    pub(super) kind: WordKind,
    ends_with_live_colon: bool,
}

impl Word {
    /// Push the character `chars` reads next as escaped text.
    fn push_escaped(&mut self, chars: &mut impl Iterator<Item = char>, query: &str) -> Result<()> {
        let Some(c) = chars.next() else {
            return Err(malformed(query, "a trailing `\\` escapes nothing"));
        };
        self.push_literal(c);
        Ok(())
    }

    /// Push one literal character: a syntax character keeps its backslash for
    /// the later stages, every other one is itself, and a plain word becomes
    /// [`WordKind::Escaped`].
    fn push_literal(&mut self, c: char) {
        if is_syntax(c) {
            self.text.push('\\');
        }
        self.text.push(c);
        if self.kind == WordKind::Plain {
            self.kind = WordKind::Escaped;
        }
        self.ends_with_live_colon = false;
    }

    /// Push one character written unquoted and unescaped; the word's kind is
    /// untouched.
    fn push_live(&mut self, c: char) {
        self.text.push(c);
        self.ends_with_live_colon = c == ':';
    }

    /// Append one quoted segment, up to its closing quote; an empty quote is
    /// no term at all.
    fn push_quoted(&mut self, chars: &mut impl Iterator<Item = char>, query: &str) -> Result<()> {
        let start = self.text.len();
        loop {
            let Some(c) = chars.next() else {
                return Err(malformed(query, "a `\"` is never closed"));
            };
            match c {
                '\\' => self.push_escaped(chars, query)?,
                '"' if self.text.len() == start => {
                    return Err(malformed(query, "an empty `\"\"` phrase is no term"))
                }
                '"' => {
                    self.kind = WordKind::Quoted;
                    return Ok(());
                }
                c => self.push_literal(c),
            }
        }
    }
}

/// One lexical token emitted by [`lex`]: a scanned word, a leading clause
/// modifier (`+`, `-`, `!`), or a grouping parenthesis (carrying an optional
/// `field` name when immediately preceded by a live `field:` prefix).
#[derive(Debug)]
pub(super) enum Token {
    Word(Word),
    Modifier(Modifier),
    /// Opening `(` of a boolean group; `field` holds the raw field name
    /// (without the trailing `:`) when written as `field:(`.
    LParen {
        field: Option<String>,
    },
    RParen,
}

/// Take the open word into `tokens` when it is non-empty (`Word::default`
/// starts the next one); its text is judged by the parser.
fn flush(tokens: &mut Vec<Token>, open: &mut Word) {
    if !open.text.is_empty() {
        tokens.push(Token::Word(std::mem::take(open)));
    }
}

/// Scan the query into lexical tokens, resolving quotes and escapes. A quoted
/// character, or one after a backslash, is literal text: a syntax character
/// stays escaped for the later stages, `\"` is a quote that never toggles
/// quoting, and a separator after a backslash joins its word. Unescaped `(`
/// and `)` open and close boolean groups (attaching an immediately preceding
/// live `field:` onto [`Token::LParen`]), and leading unescaped `+`, `-`,
/// or `!` emits [`Token::Modifier`]. A trailing backslash, a quote left open
/// at the end of the query, and unsupported range brackets outside quotes are
/// typed syntax errors.
pub(super) fn lex(query: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut open = Word::default();
    let mut chars = query.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            open.push_escaped(&mut chars, query)?;
        } else if c == '"' {
            if !open.ends_with_live_colon {
                flush(&mut tokens, &mut open);
            }
            open.push_quoted(&mut chars, query)?;
            // The quoted term closes the word: a suffix right after it
            // (`title:"alpha"~2`) reattaches through the parser's glue, and
            // text glued to it is a word of its own.
            flush(&mut tokens, &mut open);
        } else if c == '(' {
            let field = if open.ends_with_live_colon {
                let mut raw = std::mem::take(&mut open).text;
                raw.pop();
                Some(raw)
            } else {
                flush(&mut tokens, &mut open);
                None
            };
            tokens.push(Token::LParen { field });
        } else if c == ')' {
            flush(&mut tokens, &mut open);
            tokens.push(Token::RParen);
        } else if let Some(modifier) = Modifier::from_char(c).filter(|_| open.text.is_empty()) {
            tokens.push(Token::Modifier(modifier));
        } else if let Some(construct) = unsupported(c) {
            return Err(query_error(
                query,
                &format!(
                    "unexpected `{c}` ({construct} are not supported; escape with `\\{c}` or quote the term)"
                ),
            ));
        } else if c.is_whitespace() {
            flush(&mut tokens, &mut open);
        } else {
            open.push_live(c);
        }
    }
    flush(&mut tokens, &mut open);
    Ok(tokens)
}

/// Split a word's text into its term, its `~N` / `^B` tail (`term~N^B`,
/// either part optional) and the text that must be read as a new word, if
/// any. A word with neither marker is returned untouched.
pub(super) fn split_suffix(text: &str) -> Result<(&str, Suffix, Option<&str>)> {
    // A bare `~` reaches the most edits Lucene allows.
    let bare_fuzz = Fuzz::Edits(MAX_FUZZY_EDITS);
    let mut suffix = Suffix {
        fuzzy: None,
        boost: 1.0,
    };
    let Some(at) = find_unescaped(text, &SUFFIX_MARKERS) else {
        return Ok((text, suffix, None));
    };
    let (term, mut rest) = text.split_at(at);
    if !Pattern::is_wildcard(term) && !has_token(term) {
        let marker = rest
            .chars()
            .next()
            .expect("split_at index came from find_unescaped on SUFFIX_MARKERS");
        return Err(malformed(
            text,
            &format!(
                "a `{marker}` suffix needs a term before it (escape with `\\{marker}` or quote the term)"
            ),
        ));
    }
    if let Some(after) = rest.strip_prefix('~') {
        let (number, tail) = take_number(after);
        if !tail.is_empty() && !tail.starts_with('^') {
            // `~` then text that is not a boost: a bare `~`, the text is its
            // own word.
            suffix.fuzzy = Some(bare_fuzz);
            return Ok((term, suffix, Some(after)));
        }
        suffix.fuzzy = Some(if number.is_empty() {
            bare_fuzz
        } else {
            fuzz_spec(number).map_err(|reason| malformed(text, reason))?
        });
        rest = tail;
    }
    if let Some(after) = rest.strip_prefix('^') {
        suffix.boost = parse_boost_tail(text, after, "term~N^B")?;
    }
    Ok((term, suffix, None))
}

/// Parse a `^B` boost suffix immediately following a closing `)` of a
/// parenthesized group (`after_caret` is the slice after `^`), sharing the
/// numeric grammar with [`split_suffix`].
pub(super) fn parse_group_boost(raw_word: &str, after_caret: &str) -> Result<f64> {
    parse_boost_tail(raw_word, after_caret, "(group)^B")
}

/// Parse the numeric boost after `^`, rejecting trailing non-numeric text.
fn parse_boost_tail(raw_word: &str, after_caret: &str, expected: &str) -> Result<f64> {
    let (number, tail) = take_number(after_caret);
    let boost = boost_value(number).map_err(|reason| malformed(raw_word, reason))?;
    if !tail.is_empty() {
        return Err(malformed(
            raw_word,
            &format!("unexpected text after the `^` boost (expected {expected})"),
        ));
    }
    Ok(boost)
}

/// The leading `digits[.digits]` of `s` and what follows it (the number is
/// empty when `s` does not start with a digit).
fn take_number(s: &str) -> (&str, &str) {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let mut end = digits;
    if digits > 0 && s[digits..].starts_with('.') {
        let fraction = s[digits + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if fraction > 0 {
            end = digits + 1 + fraction;
        }
    }
    s.split_at(end)
}

/// The rejection of one query word.
pub(super) fn malformed(word: &str, reason: &str) -> Error {
    Error::syntax(format!("Invalid fulltext query term '{word}': {reason}"))
}

/// The rejection of the query as a whole — the scanner's unsupported
/// constructs and the parser's operator and clause-count refusals, one
/// spelling.
pub(super) fn query_error(query: &str, reason: &str) -> Error {
    Error::syntax(format!("Invalid fulltext query '{query}': {reason}"))
}

/// What a `~N` suffix selects (`raw` is `digits[.digits]`).
///
/// Calibrated against Neo4j 2026.09-enterprise: an integer clamps to the
/// maximum of 2 (`~3` and `~99` match like `~2`), a value in `[0, 1)` is a
/// minimum similarity (`~0.8` matches like `~1` on an 8-character term), and
/// a non-integer of 1 or more (`~1.5`) is a parse error.
fn fuzz_spec(raw: &str) -> std::result::Result<Fuzz, &'static str> {
    let value: f64 = raw.parse().expect("digits[.digits] is a valid float");
    if value.is_infinite() {
        // A whole number too large for f64 is still past the cap.
        return Ok(Fuzz::Edits(MAX_FUZZY_EDITS));
    }
    if value < 1.0 {
        Ok(Fuzz::MinSimilarity(value))
    } else if value.fract() == 0.0 {
        // A whole number clamps to the maximum, however large it is spelled
        // (a 2^53-and-beyond distance is still only ever two edits).
        Ok(Fuzz::Edits(value.min(f64::from(MAX_FUZZY_EDITS)) as u8))
    } else {
        Err("a `~` fuzzy distance of 1 or more must be a whole number")
    }
}

/// The multiplier a `^B` suffix selects (`raw` is `digits[.digits]`, empty
/// when nothing numeric followed the caret).
///
/// Calibrated against Neo4j 2026.09-enterprise: `^0` is legal (the clause
/// still matches and contributes 0), `^1.5` scales by 1.5, and `^`, `^x`
/// and `^-1` are parse errors.
fn boost_value(raw: &str) -> std::result::Result<f64, &'static str> {
    if raw.is_empty() {
        return Err("a `^` boost needs a non-negative number");
    }
    let boost: f64 = raw.parse().expect("digits[.digits] is a valid float");
    if boost.is_finite() {
        Ok(boost)
    } else {
        Err("the `^` boost is out of range")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One query's words, text only — for word-only scanner tests.
    fn lexed(query: &str) -> Vec<String> {
        lexed_words(query)
            .into_iter()
            .map(|word| word.text)
            .collect()
    }

    /// One query's scanned words (expecting only `Token::Word`).
    fn lexed_words(query: &str) -> Vec<Word> {
        lex(query)
            .expect("a well-formed query")
            .into_iter()
            .map(|token| match token {
                Token::Word(word) => word,
                other => panic!("expected Word token, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn lex_keeps_escapes_strict_inside_and_outside_quotes() {
        // A quoted escaped wildcard stays one literal character, not a
        // literal backslash followed by a live wildcard.
        assert_eq!(lexed(r#""foo\*bar""#), [r"foo\*bar"]);
        // An escaped quote never toggles quoting: the `*` after it is live.
        assert_eq!(lexed(r#"foo\"*bar"#), [r#"foo"*bar"#]);
        // Quoted syntax characters are escaped; a quoted backslash is text.
        assert_eq!(lexed(r#""a*b""#), [r"a\*b"]);
        assert_eq!(lexed(r#""a\\b""#), [r"a\\b"]);
        // Outside quotes `\\` is a literal backslash and the `*` stays live.
        assert_eq!(lexed(r"a\\*"), [r"a\\*"]);
        // An escaped separator joins its word as an escaped (unquoted) word.
        let escaped = lexed_words(r"a\ b");
        assert_eq!(escaped.len(), 1);
        assert_eq!(escaped[0].text, "a b");
        assert_eq!(escaped[0].kind, WordKind::Escaped);
    }

    #[test]
    fn an_unterminated_quote_is_a_typed_syntax_error() {
        let err = lex(r#"lamp "post"#).expect_err("the quote never closes");
        assert!(err.to_string().contains("never closed"), "{err}");
    }

    #[test]
    fn a_quoted_term_attaches_to_its_field_prefix_and_is_its_own_word() {
        // The quoted term closes the word: text glued after it is a word of
        // its own, and a suffix reattaches through the parser's glue.
        assert_eq!(lexed(r#"foo"bar"baz"#), ["foo", "bar", "baz"]);
        let prefixed = lexed_words(r#"title:"alpha""#);
        assert_eq!(prefixed.len(), 1);
        assert_eq!(prefixed[0].text, "title:alpha");
        assert_eq!(prefixed[0].kind, WordKind::Quoted);
        // An escaped `:` is literal text, so no prefix attaches: `a\:"b"`
        // is the escaped word `a\:` and the quoted word `b`.
        let split = lexed_words(r#"a\:"b""#);
        assert_eq!(
            split
                .iter()
                .map(|w| (w.text.as_str(), w.kind))
                .collect::<Vec<_>>(),
            [(r"a\:", WordKind::Escaped), ("b", WordKind::Quoted)]
        );
    }

    #[test]
    fn a_quoted_word_is_quoted_and_distinguished_from_escaped_and_plain() {
        // A quoted word keeps its characters and is marked `Quoted`; quoted
        // syntax characters (`+`, `/`) travel escaped for later stages.
        let words = lexed_words(r#""AND" "+alpha" "/re/" \AND plain"#);
        assert_eq!(
            words
                .iter()
                .map(|w| (w.text.as_str(), w.kind))
                .collect::<Vec<_>>(),
            [
                ("AND", WordKind::Quoted),
                (r"\+alpha", WordKind::Quoted),
                (r"\/re\/", WordKind::Quoted),
                ("AND", WordKind::Escaped),
                ("plain", WordKind::Plain),
            ]
        );
    }

    #[test]
    fn grouping_field_prefixes_and_leading_modifiers_tokenize_distinctly() {
        let tokens = lex(r"+title:(a OR -b)^2 !c foo-bar").expect("well-formed");
        let summary: Vec<String> = tokens
            .iter()
            .map(|t| match t {
                Token::Word(w) => format!("W({})", w.text),
                Token::Modifier(m) => format!("M({})", m.as_char()),
                Token::LParen { field: Some(f) } => format!("{f}:("),
                Token::LParen { field: None } => "(".into(),
                Token::RParen => ")".into(),
            })
            .collect();
        assert_eq!(
            summary,
            [
                "M(+)",
                "title:(",
                "W(a)",
                "W(OR)",
                "M(-)",
                "W(b)",
                ")",
                "W(^2)",
                "M(!)",
                "W(c)",
                "W(foo-bar)",
            ]
        );
    }

    #[test]
    fn unsupported_characters_name_the_offending_char_and_escape() {
        for (query, offending) in [
            ("title:[a TO b]", '['),
            ("title:a]", ']'),
            ("title:{a TO b}", '{'),
            ("title:a}", '}'),
        ] {
            let msg = lex(query).expect_err(query).to_string();
            assert!(msg.contains(&format!("`{offending}`")), "{query}: {msg}");
            assert!(msg.contains(&format!("`\\{offending}`")), "{query}: {msg}");
        }
    }

    #[test]
    fn a_trailing_backslash_is_a_typed_syntax_error() {
        let err = lex("lamp\\").expect_err("nothing to escape");
        assert!(err.to_string().contains("trailing"), "{err}");
    }
}
