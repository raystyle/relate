//! Recursive-descent fulltext query parser: turns [`super::scan::Token`]s into
//! a typed [`Group`] boolean tree with Lucene `Occur` folding, field-group
//! inheritance, group boosts, and DoS caps on total clauses, opened groups,
//! and parenthesis nesting depth (ADR-0672, ADR-0805, ADR-0927).

use relate_core::{Error, Result};

use super::super::Analyzer;
use super::scan::{
    find_unescaped, lex, malformed, parse_group_boost, query_error, split_suffix, Modifier, Token,
    Word, WordKind, SUFFIX_MARKERS,
};
use super::{Group, Leaf, Node, Occur, ParsedTerm, QueryClause};

/// The most clauses one query may parse to: Lucene's default
/// `maxClauseCount`, which its boolean query enforces at build time. Each
/// fuzzy clause scans a field's whole vocabulary, each wildcard clause
/// every document's tokens, and each phrase term looks up one posting list,
/// so the clause count multiplies the work of one query; the bound is
/// checked once at parse across the entire query tree (ADR-0578, ADR-0805).
pub(super) const MAX_QUERY_CLAUSES: usize = 1024;

/// Maximum parenthesis nesting depth (`((...))`), capping recursion in both
/// the parser and the boolean-tree evaluator so hostile inputs fail cleanly
/// with a syntax error rather than overflowing the stack (ADR-0927).
pub(super) const MAX_GROUP_DEPTH: usize = 64;

/// Split a word at its first unescaped `:` — the raw `field:` prefix and the
/// term after it; a word without one is all term.
fn split_field(text: &str) -> (Option<&str>, &str) {
    match find_unescaped(text, &[':']) {
        Some(at) => (Some(&text[..at]), &text[at + 1..]),
        None => (None, text),
    }
}

/// Rejection for an unexpected second unescaped `:` inside a term or field
/// prefix.
fn stray_colon(raw_word: &str) -> Error {
    malformed(
        raw_word,
        "unexpected `:` inside a term (escape with `\\:` or quote the term)",
    )
}

/// Rejection for an operator with no operand between it and the preceding
/// operator or modifier.
fn operator_needs_term_between(word: &str) -> Error {
    malformed(
        word,
        "an operator needs a term between it and the previous operator",
    )
}

/// Shared error frame for a `+`/`-`/`!` clause modifier rejection.
fn modifier_error(modifier: Modifier, consequence: &str) -> Error {
    let mut buf = [0u8; 4];
    let sym = modifier.as_char().encode_utf8(&mut buf);
    malformed(
        sym,
        &format!(
            "a `{sym}` clause modifier {consequence} (escape with `\\{sym}` or quote the term)"
        ),
    )
}

/// Rejection for a `+`/`-`/`!` clause modifier with no operand after it.
fn modifier_needs_term(modifier: Modifier) -> Error {
    modifier_error(modifier, "needs a term after it")
}

/// Refuse misplaced leading modifiers (e.g. `title:+alpha` or `x~++beta`) and
/// unsupported `/re/` regular expressions. Every quoted or escaped syntax
/// character travels with a leading `\` from the scanner (`\+`, `\/`), so any
/// raw leading modifier or `/` is unescaped syntax.
fn refuse_leading_form(text: &str) -> Result<()> {
    if let Some((modifier, _)) = Modifier::strip_leading(text) {
        let sym = modifier.as_char();
        return Err(malformed(
            text,
            &format!(
                "unexpected `{sym}` clause modifier here (place it before any field prefix, escape with `\\{sym}`, or quote the term)"
            ),
        ));
    }
    if text.starts_with('/') {
        return Err(malformed(
            text,
            "a `/` regular-expression term is not supported (escape with `\\/` or quote the term)",
        ));
    }
    Ok(())
}

/// Validate a raw field name extracted before `:` (for both `field:term` and
/// `field:(...)`): empty names, embedded unescaped `:`, and leading `/`/modifier
/// forms are refused; `*` selects all indexed fields (`None`).
fn validate_field_name<'a>(raw_word: &str, name: &'a str) -> Result<Option<&'a str>> {
    if name.is_empty() {
        return Err(malformed(
            raw_word,
            "a `:` field prefix needs a field name before it (escape with `\\:` or quote the term)",
        ));
    }
    if find_unescaped(name, &[':']).is_some() {
        return Err(stray_colon(raw_word));
    }
    if name == "*" {
        return Ok(None);
    }
    refuse_leading_form(name)?;
    Ok(Some(name))
}

/// Peel one leading `+`/`-`/`!` modifier from a suffix remainder (`x~+beta`),
/// refusing a lone modifier with nothing after it.
fn peel_leading_modifier(text: &str) -> Result<Option<(Modifier, &str)>> {
    let Some((modifier, rest)) = Modifier::strip_leading(text) else {
        return Ok(None);
    };
    if rest.is_empty() {
        return Err(modifier_needs_term(modifier));
    }
    Ok(Some((modifier, rest)))
}

/// An uppercase boolean keyword recognized on plain words (`AND`/`&&` →
/// `Conjunction(Must)`, `OR`/`||` → `Conjunction(Should)`, `NOT` → `Not`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keyword {
    Conjunction(Occur),
    Not,
}

impl Word {
    /// The boolean keyword this word spells, when it is unquoted and
    /// unescaped — the one place keyword recognition is decided.
    fn keyword(&self) -> Option<Keyword> {
        match self.kind {
            WordKind::Plain => match self.text.as_str() {
                "AND" | "&&" => Some(Keyword::Conjunction(Occur::Must)),
                "OR" | "||" => Some(Keyword::Conjunction(Occur::Should)),
                "NOT" => Some(Keyword::Not),
                _ => None,
            },
            WordKind::Escaped | WordKind::Quoted => None,
        }
    }
}

/// Whether a pending unary modifier was spelled as the `NOT` keyword or as a
/// leading `+`/`-`/`!` symbol (each carries its own diagnostic phrasing).
enum ModifierKind<'t> {
    NotKeyword(&'t str),
    Symbol(Modifier),
}

/// Operator/modifier placement state inside one boolean group.
enum Expect<'t> {
    /// Start of the group: no atom seen yet (a conjunction here is an error).
    First,
    /// Just parsed an atom (term or parenthesized group).
    AfterAtom,
    /// Just saw `AND`/`&&` (`Occur::Must`) or `OR`/`||` (`Occur::Should`);
    /// a modifier or atom must follow.
    AfterConjunction { occur: Occur, word: &'t str },
    /// Just saw `NOT`, `+`, `-`, or `!`; an atom must follow.
    AfterModifier(ModifierKind<'t>),
}

impl<'t> Expect<'t> {
    /// Record an `AND`/`&&` or `OR`/`||` conjunction, enforcing placement.
    fn begin_conjunction(&mut self, occur: Occur, word: &'t str) -> Result<()> {
        match self {
            Self::First => Err(malformed(word, "an operator needs a term before it")),
            Self::AfterConjunction { .. } | Self::AfterModifier(_) => {
                Err(operator_needs_term_between(word))
            }
            Self::AfterAtom => {
                *self = Self::AfterConjunction { occur, word };
                Ok(())
            }
        }
    }

    /// Record a `NOT` keyword modifier, rejecting a doubled modifier.
    fn begin_not(&mut self, word: &'t str) -> Result<()> {
        if matches!(self, Self::AfterModifier(_)) {
            return Err(operator_needs_term_between(word));
        }
        *self = Self::AfterModifier(ModifierKind::NotKeyword(word));
        Ok(())
    }

    /// Record a `+`/`-`/`!` symbol modifier, rejecting a doubled modifier.
    fn begin_modifier(&mut self, modifier: Modifier) -> Result<()> {
        if matches!(self, Self::AfterModifier(_)) {
            return Err(modifier_error(
                modifier,
                "cannot follow another operator or modifier",
            ));
        }
        *self = Self::AfterModifier(ModifierKind::Symbol(modifier));
        Ok(())
    }

    /// Resolve the `Occur` for the atom starting now and transition to
    /// [`Expect::AfterAtom`].
    fn take_occur(&mut self) -> Occur {
        match std::mem::replace(self, Self::AfterAtom) {
            Self::First | Self::AfterAtom => Occur::Should,
            Self::AfterConjunction { occur, .. } => occur,
            Self::AfterModifier(ModifierKind::NotKeyword(_)) => Occur::MustNot,
            Self::AfterModifier(ModifierKind::Symbol(modifier)) => modifier.occur(),
        }
    }

    /// Reject any dangling conjunction or modifier at the end of a group,
    /// returning whether at least one syntactic atom was parsed.
    fn finish_group(self) -> Result<bool> {
        match self {
            Self::AfterConjunction { word, .. }
            | Self::AfterModifier(ModifierKind::NotKeyword(word)) => {
                Err(malformed(word, "an operator needs a term after it"))
            }
            Self::AfterModifier(ModifierKind::Symbol(modifier)) => {
                Err(modifier_needs_term(modifier))
            }
            Self::First => Ok(false),
            Self::AfterAtom => Ok(true),
        }
    }
}

/// Accumulates clauses for one boolean group and applies Lucene's backward
/// `AND` fold onto the immediately preceding clause.
#[derive(Default)]
struct GroupBuilder {
    clauses: Vec<QueryClause>,
}

impl GroupBuilder {
    /// Record an `AND`/`OR` conjunction in `expect`, folding `AND` onto the
    /// immediately preceding `Should` clause (already-prohibited clauses stay
    /// `MustNot`, and earlier tokens of an analyzer-split word stay `Should`,
    /// preserving flat-query parsing).
    fn begin_conjunction<'t>(
        &mut self,
        expect: &mut Expect<'t>,
        occur: Occur,
        word: &'t str,
    ) -> Result<()> {
        expect.begin_conjunction(occur, word)?;
        if occur == Occur::Must {
            if let Some(last) = self
                .clauses
                .last_mut()
                .filter(|last| last.occur == Occur::Should)
            {
                last.occur = Occur::Must;
            }
        }
        Ok(())
    }

    fn push(&mut self, occur: Occur, node: Node) {
        self.clauses.push(QueryClause { occur, node });
    }
}

/// Why [`Parser::parse_group`] stopped scanning tokens.
enum Terminator {
    Eof,
    RParen,
}

/// Output of parsing one group body before the caller validates its terminator
/// and constructs the enclosing [`Group`].
struct ParsedGroup {
    clauses: Vec<QueryClause>,
    had_atom: bool,
    terminator: Terminator,
}

struct Parser<'q, 't> {
    /// The query text, for query-level syntax diagnostics.
    query: &'q str,
    analyzer: Analyzer,
    tokens: &'t [Token],
    cursor: usize,
    /// Total leaf clause budget consumed across the whole query tree: 1 per
    /// single-term / fuzzy / wildcard leaf, and `phrase.len()` per phrase leaf.
    clause_count: usize,
    /// Total parenthesized groups opened across the query, bounded by
    /// [`MAX_QUERY_CLAUSES`] to prevent group-tree amplification.
    group_count: usize,
}

/// Parse a fulltext query string into a boolean [`Group`] tree.
///
/// `AND`/`OR`/`NOT` (uppercase only — lowercase words stay terms, so
/// `'princess AND and NOT kingdom'` requires the token `and`) and leading
/// `+`/`-`/`!` modifiers bind to their neighbours the way Lucene's `Occur`
/// flags do; juxtaposed clauses are `Should` (implicit OR); `(...)` and
/// `field:(...)` nest recursively with optional `^B` boosts. A malformed
/// `~`/`^` suffix, an operator or modifier without its operand, an empty
/// query or group, unbalanced or overly nested parentheses, and every
/// construct the module docs list as unsupported are typed syntax errors,
/// never a stray term or a flat OR.
// `pub(in super::super)` is the narrowest visibility Rust permits for
// `query/mod.rs`'s `pub(super) use parser::parse;` re-export (E0364).
pub(in super::super) fn parse(query: &str, analyzer: Analyzer) -> Result<Group> {
    let tokens = attach_suffixes(lex(query)?);
    let mut parser = Parser {
        query,
        analyzer,
        tokens: &tokens,
        cursor: 0,
        clause_count: 0,
        group_count: 0,
    };
    let parsed = parser.parse_group(None, 0)?;
    match parsed.terminator {
        Terminator::RParen => Err(query_error(
            query,
            "unexpected `)` with no matching `(` (escape with `\\)` or quote the term)",
        )),
        Terminator::Eof if !parsed.had_atom => Err(query_error(query, "the query is empty")),
        Terminator::Eof => Ok(Group {
            clauses: parsed.clauses,
            boost: 1.0,
        }),
    }
}

/// Glue a detached suffix word (`term ~1`, `term ^2`, which Lucene reads
/// like `term~1`) onto the word before it. A suffix following `)`, `(`, a
/// modifier, an operator, or at the start of input stays its own token:
/// after `)` the group parser reads a `^B` boost (and rejects `~`), while
/// elsewhere it fails as a suffix missing a term.
fn attach_suffixes(tokens: Vec<Token>) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    for token in tokens {
        if let Token::Word(word) = &token {
            if word.text.starts_with(SUFFIX_MARKERS) {
                if let Some(Token::Word(last)) = out.last_mut() {
                    if last.keyword().is_none() {
                        last.text.push_str(&word.text);
                        continue;
                    }
                }
            }
        }
        out.push(token);
    }
    out
}

impl<'t> Parser<'_, 't> {
    /// Parse one group's body until either `)` or EOF, returning the parsed
    /// clauses alongside the terminator so the caller (`parse` vs
    /// `push_paren_group`) applies its own boundary and empty-group policy.
    fn parse_group(&mut self, default_field: Option<&str>, depth: usize) -> Result<ParsedGroup> {
        let mut group = GroupBuilder::default();
        let mut expect = Expect::First;

        let terminator = loop {
            let Some(token) = self.tokens.get(self.cursor) else {
                break Terminator::Eof;
            };
            self.cursor += 1;
            match token {
                Token::RParen => break Terminator::RParen,
                Token::Modifier(modifier) => expect.begin_modifier(*modifier)?,
                Token::LParen { field } => {
                    let group_field = match field {
                        Some(name) => validate_field_name(name, name)?,
                        None => default_field,
                    };
                    let occur = expect.take_occur();
                    self.push_paren_group(&mut group, occur, group_field, depth + 1)?;
                }
                Token::Word(word) => match word.keyword() {
                    Some(Keyword::Conjunction(conj_occur)) => {
                        group.begin_conjunction(&mut expect, conj_occur, &word.text)?;
                    }
                    Some(Keyword::Not) => expect.begin_not(&word.text)?,
                    None => {
                        let occur = expect.take_occur();
                        self.parse_word(&mut group, occur, default_field, word)?;
                    }
                },
            }
        };

        let had_atom = expect.finish_group()?;
        Ok(ParsedGroup {
            clauses: group.clauses,
            had_atom,
            terminator,
        })
    }

    /// Parse a parenthesized group after its opening `(` has been consumed,
    /// enforcing [`MAX_GROUP_DEPTH`] and total-group caps, reading any
    /// trailing `^B` boost (while rejecting `~`), and pushing the [`Group`]
    /// into `group` when non-empty after analysis.
    fn push_paren_group(
        &mut self,
        group: &mut GroupBuilder,
        occur: Occur,
        default_field: Option<&str>,
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_GROUP_DEPTH {
            return Err(query_error(
                self.query,
                &format!("grouping parentheses `(` nested deeper than {MAX_GROUP_DEPTH} levels"),
            ));
        }
        self.group_count += 1;
        if self.group_count > MAX_QUERY_CLAUSES {
            return Err(query_error(
                self.query,
                &format!("more than {MAX_QUERY_CLAUSES} parenthesized groups"),
            ));
        }
        let parsed = self.parse_group(default_field, depth)?;
        match parsed.terminator {
            Terminator::Eof => {
                return Err(query_error(
                    self.query,
                    "an unclosed `(` is missing its matching `)` (escape with `\\(` or quote the term)",
                ));
            }
            Terminator::RParen if !parsed.had_atom => {
                return Err(query_error(
                    self.query,
                    "an empty `()` group is no term (escape with `\\(` and `\\)` or quote the term)",
                ));
            }
            Terminator::RParen => {}
        }
        let boost = self.consume_group_boost()?;
        if !parsed.clauses.is_empty() {
            group.push(
                occur,
                Node::Group(Group {
                    clauses: parsed.clauses,
                    boost,
                }),
            );
        }
        Ok(())
    }

    /// Consume an optional `^B` boost suffix right after `)`, or reject a `~`
    /// suffix on a parenthesized group; returns `1.0` when no boost follows.
    fn consume_group_boost(&mut self) -> Result<f64> {
        let Some(Token::Word(suffix)) = self.tokens.get(self.cursor) else {
            return Ok(1.0);
        };
        if let Some(after_caret) = suffix.text.strip_prefix('^') {
            self.cursor += 1;
            parse_group_boost(&suffix.text, after_caret)
        } else if suffix.text.starts_with('~') {
            Err(malformed(
                &suffix.text,
                "a `~` suffix is not supported on a parenthesized group (escape with `\\~` or quote the term)",
            ))
        } else {
            Ok(1.0)
        }
    }

    /// Parse one non-keyword word (optional `field:` prefix, term/phrase/
    /// wildcard/fuzzy, optional `~N`/`^B` suffixes and any post-tilde
    /// remainder) and append its leaf clause(s) to `group`.
    fn parse_word(
        &mut self,
        group: &mut GroupBuilder,
        mut occur: Occur,
        default_field: Option<&str>,
        word: &'t Word,
    ) -> Result<()> {
        let (explicit_field, mut text) = split_field(&word.text);
        let mut property = match explicit_field {
            Some(name) => validate_field_name(&word.text, name)?,
            None => default_field,
        };
        // `split_suffix` never returns an empty term, so only a `field:` with
        // nothing after it can reach the loop empty.
        if text.is_empty() {
            return Err(malformed(
                &word.text,
                "a `:` field prefix needs a term after it (escape with `\\:` or quote the term)",
            ));
        }
        // A second unescaped `:` inside the same word (e.g. `a:b:c`,
        // `title::alpha`) is malformed syntax rather than silently split.
        if find_unescaped(text, &[':']).is_some() {
            return Err(stray_colon(&word.text));
        }
        // Read the text once: the term and its `~N`/`^B` suffix, then any
        // remainder as its own word. Text left after a fuzzy suffix that is
        // not a `^` boost starts a new word (`term~1x` is a bare `~` plus the
        // term `1x`, as Lucene's lexer reads it): it is its own clause,
        // inheriting `default_field`, unquoted (the quoted segment ended
        // before the `~` suffix), and may open with a `+`/`-`/`!` modifier.
        let mut quoted = word.kind == WordKind::Quoted;
        loop {
            refuse_leading_form(text)?;
            let (term, suffix, remainder) = split_suffix(text)?;
            let parsed = ParsedTerm {
                raw: text,
                text: term,
                quoted,
                suffix,
            };
            self.push_target(group, occur, property, parsed)?;
            let Some(rest) = remainder else { return Ok(()) };
            let (next_occur, next_text) = match peel_leading_modifier(rest)? {
                Some((modifier, after)) => (modifier.occur(), after),
                None => (Occur::Should, rest),
            };
            occur = next_occur;
            property = default_field;
            quoted = false;
            text = next_text;
        }
    }

    /// Append one parsed leaf clause after checking the `MAX_QUERY_CLAUSES`
    /// cap across the entire query tree.
    fn push_leaf(&mut self, group: &mut GroupBuilder, occur: Occur, leaf: Leaf) -> Result<()> {
        let cost = leaf.target.clause_cost();
        if self.clause_count + cost > MAX_QUERY_CLAUSES {
            return Err(query_error(
                self.query,
                &format!("more than {MAX_QUERY_CLAUSES} clauses"),
            ));
        }
        self.clause_count += cost;
        group.push(occur, Node::Leaf(leaf));
        Ok(())
    }

    /// Push one term's targets, bounded by the clause cap.
    fn push_target(
        &mut self,
        group: &mut GroupBuilder,
        occur: Occur,
        property: Option<&str>,
        term: ParsedTerm<'_>,
    ) -> Result<()> {
        let boost = term.suffix.boost;
        term.emit_targets(self.analyzer, |target| {
            self.push_leaf(
                group,
                occur,
                Leaf {
                    property: property.map(str::to_string),
                    target,
                    boost,
                },
            )
        })
    }
}
