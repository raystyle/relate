use std::borrow::Cow;

// The token-fact vocabulary (REL8-1423): the generic kind classification
// (`ends_expression` / `introduces_operand`) the bracket classification
// derives from — a submodule of the token module with the other kind
// predicates (its file lives at `token/facts.rs`).
mod facts;
// The relationship patterns' Unicode spelling alphabet (ADR-0794): the
// production code-point tables, the one vocabulary mapping, and the
// classification predicate derived from it. `pub(crate)` so the lexer's
// fallback reader and the tests read the same table — the vocabulary's
// one home, beside the kind predicates.
pub(crate) mod pattern_symbols;

/// Token types for the Cypher lexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenType {
    // Special tokens
    EOF,
    Error,
    Identifier,
    Integer,
    Float,
    String,
    /// CIP-261 interpolated string literal `s'...'` / `s"..."`. Payload is
    /// the body between the quotes with standard escapes resolved; `\{` and
    /// `\}` stay as two characters so the parser can tell an escaped literal
    /// brace from an expression delimiter, and raw `{`/`}` are kept for the
    /// parser to split into text/expression parts.
    InterpString,
    /// The Neo4j internal obfuscated literal `******` (exactly six stars),
    /// lexed only under the `obfuscated-literals` preview gate: a dummy
    /// `false` for semantic analysis, never meant to execute. Without the
    /// gate the run lexes as ordinary `*` tokens and the query fails with
    /// the parser's own syntax error, Neo4j's disabled-form behavior.
    ObfuscatedLiteral,
    /// The CIP-281 annotation introducer `@`, lexed only under the
    /// `cypher-annotations` preview gate. Without the gate `@` is the
    /// ordinary `unexpected character: @` error token.
    At,
    Parameter, // $param

    // Punctuation
    LeftParen,    // (
    RightParen,   // )
    LeftBracket,  // [
    RightBracket, // ]
    LeftBrace,    // {
    RightBrace,   // }
    Colon,        // :
    DoubleColon,  // ::
    Comma,        // ,
    Dot,          // .
    Semicolon,    // ;
    Pipe,         // |
    DoublePipe,   // ||
    Dash,         // -
    ArrowRight,   // ->
    ArrowLeft,    // <-
    // The openCypher relationship-pattern productions' Unicode
    // alternatives, each one single-character token (the code-point
    // tables live in the lexer's one classification,
    // `lexer::unicode_pattern_symbol`): pattern spellings only — every
    // operator site matches `Dash` exactly, so the Unicode dash never
    // spells arithmetic or unary minus.
    UnicodeDash,           // the oC_Dash alternatives (– — − ‐ ‑ ‒ ― ­ ﹘ ﹣ －)
    UnicodeLeftArrowHead,  // the oC_LeftArrowHead alternatives (⟨ 〈 ﹤ ＜)
    UnicodeRightArrowHead, // the oC_RightArrowHead alternatives (⟩ 〉 ﹥ ＞)
    FatArrow,              // => (CIP-176/CIP-187 graph type declaration syntax)
    Star,                  // *
    Plus,                  // +
    Slash,                 // /
    Percent,               // %
    Caret,                 // ^
    DotDot,                // ..
    Bang,                  // ! (CIP-102 NOT NULL type shorthand; also GQL label negation, CIP-14)
    Ampersand,             // & (GQL label expression conjunction, CIP-14)

    // Comparison operators
    Equals,       // =
    NotEquals,    // <>
    LessThan,     // <
    GreaterThan,  // >
    LessEqual,    // <=
    GreaterEqual, // >=
    RegexMatch,   // =~

    // Keywords
    MATCH,
    OPTIONAL,
    CREATE,
    INSERT,
    MERGE,
    DELETE,
    DETACH,
    SET,
    REMOVE,
    RETURN,
    WITH,
    UNWIND,
    WHERE,
    ORDER,
    BY,
    ASC,
    DESC,
    LIMIT,
    SKIP,
    AS,
    DISTINCT,
    AND,
    OR,
    NOT,
    XOR,
    IN,
    STARTS,
    ENDS,
    CONTAINS,
    IS,
    NULL,
    TRUE,
    FALSE,
    CASE,
    WHEN,
    THEN,
    ELSE,
    END,
    FOREACH,
    CALL,
    YIELD,
    UNION,
    ALL,
    ON,
    INDEX,
    CONSTRAINT,
    FOR,
    REQUIRE,
    UNIQUE,
    EXISTS,
    IF,
    DROP,
    VECTOR,
    POINT,
    OPTIONS,
    NODE,
    REL,
    COUNT,
    COLLECT,
    LOAD,
    FROM,
    CSV,
    REDUCE,
    SPATIAL,
    EXPLAIN,
    PROFILE,
    INFINITY, // Infinity/Inf literal (CIP-55)
    NAN,      // NaN literal (CIP-55)
}

/// The [`crate::error::ParseError::detail`] tag naming the
/// character-level rejection of a Unicode character no token rule
/// accepts — raised by the lexer's `read_invalid_char` for
/// unclassified characters and by the parser where a grammar position
/// surfaces one of the relationship patterns' Unicode spellings (see
/// [`TokenType::is_unicode_pattern_symbol`]). One spelling shared by
/// both sites, so the detail the openCypher TCK pins (the
/// Mathematical3 subtraction query) never drifts between them.
pub(crate) const INVALID_UNICODE_CHARACTER_DETAIL: &str = "InvalidUnicodeCharacter";

impl TokenType {
    /// The `oC_Dash` spelling family — the ASCII `-` beside its Unicode
    /// alternatives: every dash position of a relationship pattern (the
    /// plain head, the dash after a left head, the tail) takes either
    /// member, mixed freely. The one home of the pair — the head and
    /// tail sets below derive from it, and
    /// [`Parser::read_relationship_heads`]' dash positions read through
    /// it, so the next dash spelling the grammar admits lands here
    /// alone.
    pub(crate) fn is_pattern_dash(self) -> bool {
        matches!(self, Self::Dash | Self::UnicodeDash)
    }

    /// A relationship pattern's start after a node pattern's `)`: the `-`
    /// of `-[…]`/`--` or the `<-` of an incoming edge — plus their
    /// openCypher Unicode spellings, the single-character `oC_Dash` and
    /// `oC_LeftArrowHead` alternatives (a plain `–` head; the `⟨` of
    /// `⟨–`, whose dash the pattern reader consumes next) — the token
    /// pair that tells a pattern (a predicate, a comprehension) from a
    /// parenthesized expression. Consulted by the node-pattern lookahead
    /// gate and the schema reader's FOR-target discrimination; the
    /// pattern-body element loops spell the pair inside their wider
    /// element-alternations, where a standalone predicate does not fit.
    ///
    /// Three consumer classes, one deliberate split:
    ///
    /// - the expression-context gates (the pattern-predicate and
    ///   comprehension lookaheads) consult this head set only: there a
    ///   `<` after a `)` keeps its comparison meaning (`RETURN (a) < -1`
    ///   is a comparison against a negated operand), so the ASCII
    ///   spaced left head is never claimed in an expression — the
    ///   Unicode left head carries no comparison meaning and is claimed
    ///   wherever it appears;
    /// - the schema DDL FOR-target lookaheads follow this same head set:
    ///   the spaced `< -` head is the one spelling still excluded there,
    ///   a deferred acceptance — no verified behavior exists yet for it
    ///   in `CREATE INDEX/CONSTRAINT … FOR () < - [r:R] - ()`;
    /// - the pattern-body element loops admit the full set through
    ///   [`Self::is_pattern_body_relationship_start`], the documented
    ///   superset.
    pub(crate) fn is_relationship_start(self) -> bool {
        self.is_pattern_dash() || matches!(self, Self::ArrowLeft | Self::UnicodeLeftArrowHead)
    }

    /// The tokens that close a relationship pattern after its head and
    /// optional bracket body: the tail `-` (a spaced `>` may follow it)
    /// or the glued `->` — the tail dash in either of its `oC_Dash`
    /// spellings, ASCII or Unicode. The Unicode right head is not a
    /// tail: it only ever follows one (`-⟩`, `–>`), read by the head
    /// reader's spaced-right peek. `Parser::read_relationship_heads`
    /// reads the tail through this set.
    pub(crate) fn is_relationship_tail(self) -> bool {
        self.is_pattern_dash() || self == Self::ArrowRight
    }

    /// The tokens that can follow a relationship head (`-` or `<-`)
    /// inside a relationship pattern: the bracket body's `[`, or a tail
    /// ([`Self::is_relationship_tail`]). The expression-context gates
    /// consult it after [`Self::is_relationship_start`], so a `-`
    /// followed by anything else keeps its operator meaning:
    /// `RETURN (x) - 3` and `RETURN (x) - (3)` are subtractions, never
    /// the start of a relationship pattern.
    pub(crate) fn continues_relationship_head(self) -> bool {
        self == Self::LeftBracket || self.is_relationship_tail()
    }

    /// The pattern-body superset of [`Self::is_relationship_start`]:
    /// every token that opens a relationship element arm inside a
    /// pattern body -- the head set (derived, so the superset holds by
    /// construction and carries the Unicode dash and left-head
    /// spellings with it), the spaced left head `< -` (a LessThan whose
    /// head dash follows), and the stranded `->` of the single-dash
    /// form, which the loop routes into the relationship head error
    /// instead of a generic clause error. A stranded Unicode right head
    /// is deliberately absent, mirroring the stranded ASCII `>`: it
    /// answers the generic clause error. Consulted by the pattern-body
    /// element loops and the unquantified-group juxtaposition rejection;
    /// never by an expression-context gate or a DDL lookahead (see
    /// [`Self::is_relationship_start`] for the split).
    pub(crate) fn is_pattern_body_relationship_start(self) -> bool {
        matches!(self, Self::LessThan | Self::ArrowRight) || self.is_relationship_start()
    }

    /// The tokens that continue a pattern body after an element: a new
    /// node or group's `(`, or any relationship head (derived). Consulted
    /// by the pattern-body element loop's continuation guard and the
    /// unquantified-group juxtaposition rejection, so "an element
    /// follows" has one home instead of two token lists.
    pub(crate) fn starts_pattern_element(self) -> bool {
        self == Self::LeftParen || self.is_pattern_body_relationship_start()
    }

    /// The tokens that can begin a CIP-28 quantifier (`*`, `+`, `{m,n}`):
    /// consulted by the two pattern-body guards that look ahead for one
    /// (the parenthesized-subpath group and the relationship pattern's
    /// postfix quantifier), and named by the quantifier reader's
    /// contract (`Parser::parse_quantifier`).
    pub(crate) fn is_quantifier_start(self) -> bool {
        matches!(self, Self::Star | Self::Plus | Self::LeftBrace)
    }

    /// The equality comparison's spelling — the one comparison with a
    /// build site that has no token to read the table from: simple-CASE's
    /// plain-value default (`parse_when_operand_element`). The table's
    /// own `Equals` row reads this constant, so the text has one owner.
    pub(crate) const EQUALS: &str = "=";

    /// The dialect's six chainable simple comparison operators and their
    /// ADR-0505 §2 spellings, ONE table at the lowest shared module (the
    /// token layer owns text policy — `quote_identifier`,
    /// `is_field_terminator_word`): the set and the spelling of every
    /// simple comparison variant live together. `=~` is deliberately not
    /// one of them — the grammar makes it an advanced comparison
    /// operator, the class of the string predicates, spelled in the
    /// parser's operator table and parsed as the comparison operand's
    /// single optional suffix, never a chain link. Its readers:
    /// `Parser::take_comparison_spelling` (the cursor's consuming read),
    /// the tokenless simple-CASE default ([`Self::EQUALS`]), and the
    /// token-fact pin, which iterates [`COMPARISON_SPELLINGS`].
    pub(crate) fn comparison_spelling(self) -> Option<&'static str> {
        COMPARISON_SPELLINGS
            .iter()
            .find(|(ty, _)| *ty == self)
            .map(|(_, spelling)| *spelling)
    }

    /// Returns true if this token type is a keyword (MATCH..PROFILE range).
    pub fn is_keyword(self) -> bool {
        matches!(
            self,
            TokenType::MATCH
                | TokenType::OPTIONAL
                | TokenType::CREATE
                | TokenType::INSERT
                | TokenType::MERGE
                | TokenType::DELETE
                | TokenType::DETACH
                | TokenType::SET
                | TokenType::REMOVE
                | TokenType::RETURN
                | TokenType::WITH
                | TokenType::UNWIND
                | TokenType::WHERE
                | TokenType::ORDER
                | TokenType::BY
                | TokenType::ASC
                | TokenType::DESC
                | TokenType::LIMIT
                | TokenType::SKIP
                | TokenType::AS
                | TokenType::DISTINCT
                | TokenType::AND
                | TokenType::OR
                | TokenType::NOT
                | TokenType::XOR
                | TokenType::IN
                | TokenType::STARTS
                | TokenType::ENDS
                | TokenType::CONTAINS
                | TokenType::IS
                | TokenType::NULL
                | TokenType::TRUE
                | TokenType::FALSE
                | TokenType::CASE
                | TokenType::WHEN
                | TokenType::THEN
                | TokenType::ELSE
                | TokenType::END
                | TokenType::FOREACH
                | TokenType::CALL
                | TokenType::YIELD
                | TokenType::UNION
                | TokenType::ALL
                | TokenType::ON
                | TokenType::INDEX
                | TokenType::CONSTRAINT
                | TokenType::FOR
                | TokenType::REQUIRE
                | TokenType::UNIQUE
                | TokenType::EXISTS
                | TokenType::IF
                | TokenType::DROP
                | TokenType::VECTOR
                | TokenType::POINT
                | TokenType::OPTIONS
                | TokenType::NODE
                | TokenType::REL
                | TokenType::COUNT
                | TokenType::COLLECT
                | TokenType::LOAD
                | TokenType::FROM
                | TokenType::CSV
                | TokenType::REDUCE
                | TokenType::SPATIAL
                | TokenType::EXPLAIN
                | TokenType::PROFILE
                | TokenType::INFINITY
                | TokenType::NAN
        )
    }

    /// Returns true if the token can be used as an identifier (variable,
    /// alias, map key, ...): `Identifier` or any keyword except the
    /// [`CLAUSE_KEYWORDS`].
    pub fn is_ident_like(self) -> bool {
        self.is_schema_name() && !CLAUSE_KEYWORDS.contains(&self)
    }

    /// Returns true if the token is `Identifier` or any keyword: openCypher's
    /// `SchemaName ::= SymbolicName | ReservedWord`, for positions where the
    /// grammar already requires a name, so no keyword there starts a clause
    /// -- property keys after `.`, the LET binding variable, and label and
    /// relationship-type names. ADR-0169: a strict superset of
    /// `is_ident_like()`, so `(o:Order)` and `-[:ORDER]->` parse unquoted
    /// with the name kept as written.
    ///
    /// This token class is unrelated to, and deliberately wider than, the
    /// narrower thing this crate also calls a schema name: the
    /// index/constraint name `ast::SchemaName` that
    /// `parse_optional_schema_name` / `parse_required_schema_name` read
    /// (the command-name readers' admissible set — see
    /// `Parser::parse_optional_schema_name` — plus a `$param`).
    pub fn is_schema_name(self) -> bool {
        self == TokenType::Identifier || self.is_keyword()
    }
}

/// The simple comparison family's six variants and their ADR-0505 §2
/// spellings — the one enumerable home of the set:
/// [`TokenType::comparison_spelling`] consults it, and the token-fact pin
/// iterates it, so "every variant with a spelling introduces an operand"
/// is asserted over the table itself, never over a hand-copied list. The
/// regex match `=~` is deliberately absent: an advanced comparison
/// operator (the string-predicate class), it parses as the operand's
/// single optional suffix and never chains.
pub(crate) const COMPARISON_SPELLINGS: [(TokenType, &str); 6] = [
    (TokenType::Equals, TokenType::EQUALS),
    (TokenType::NotEquals, "<>"),
    (TokenType::LessThan, "<"),
    (TokenType::GreaterThan, ">"),
    (TokenType::LessEqual, "<="),
    (TokenType::GreaterEqual, ">="),
];

/// The clause keywords: keyword tokens that start or continue a clause
/// (`MATCH`, `ORDER BY`, `AS`, `DISTINCT`, ...). `is_ident_like()` rejects
/// them as variables, aliases and map keys, so `(WHERE ...)` does not read
/// `WHERE` as the element variable. ADR-0169: they are still label and
/// relationship-type names (`is_schema_name()`).
///
/// `RETURN` is not one of them. Verified
/// against live Neo4j 2026.05 (both CYPHER 5 and CYPHER 25): `RETURN` is a
/// non-reserved word usable as an ordinary variable/alias name (e.g.
/// `WITH 1 AS RETURN RETURN RETURN AS r`) -- `is_ident_like()` is only
/// checked in positions the grammar already knows unambiguously expect an
/// identifier (after AS, as a pattern/FOREACH variable, ...), so it never
/// shadows RETURN's role starting a new clause.
pub const CLAUSE_KEYWORDS: [TokenType; 22] = [
    TokenType::MATCH,
    TokenType::OPTIONAL,
    TokenType::CREATE,
    TokenType::INSERT,
    TokenType::MERGE,
    TokenType::DELETE,
    TokenType::DETACH,
    TokenType::SET,
    TokenType::REMOVE,
    TokenType::WITH,
    TokenType::UNWIND,
    TokenType::WHERE,
    TokenType::ORDER,
    TokenType::BY,
    TokenType::LIMIT,
    TokenType::SKIP,
    TokenType::AS,
    TokenType::DISTINCT,
    TokenType::FOREACH,
    TokenType::UNION,
    TokenType::REQUIRE,
    TokenType::DROP,
];

/// The contextual `FIELDTERMINATOR` word of LOAD CSV: an identifier-spelled
/// keyword the clause parser discriminates on by spelling. The one
/// constant, shared with the statement normalizer's grammar guard (a
/// `String` after this word is a literal-only position there) — the
/// spelling is a centralized fact, never re-derived at a second site.
pub(crate) const FIELDTERMINATOR_WORD: &str = "FIELDTERMINATOR";

/// Whether an identifier's literal spells the LOAD CSV
/// [`FIELDTERMINATOR_WORD`] (case-insensitively, as the clause grammar
/// reads it).
pub(crate) fn is_field_terminator_word(literal: &str) -> bool {
    literal.eq_ignore_ascii_case(FIELDTERMINATOR_WORD)
}

/// The reserved-keyword clause-starter tokens: the keyword tokens that
/// start a new clause at clause position (`MATCH`, `CREATE`, `UNWIND`,
/// `FOR` (CIP-250), ...). The grammar authority is the clause dispatch
/// (`Parser::parse_clause_inner`); this table is the derived vocabulary
/// every *lookahead* over the same fact consults instead of re-spelling a
/// second hand-maintained list -- through [`is_clause_boundary`], by
/// `Parser::group_by_ends_clause` (whose round-5 comment records the
/// LOAD/DROP drift that motivated it) and the simple-CASE lookahead -- and
/// the dispatch-coverage pin test. A new clause-start dispatch arm
/// extends this one table. `OPTIONAL` is a member: it starts a clause
/// only immediately before `MATCH`/`CALL` (the arm that checks what
/// follows). The contextual (identifier-spelled) starters are the
/// separate [`CONTEXTUAL_CLAUSE_WORDS`] below.
pub const CLAUSE_STARTER_TOKENS: &[TokenType] = &[
    TokenType::MATCH,
    TokenType::OPTIONAL,
    TokenType::CREATE,
    TokenType::INSERT,
    TokenType::MERGE,
    TokenType::DELETE,
    TokenType::DETACH,
    TokenType::SET,
    TokenType::REMOVE,
    TokenType::UNWIND,
    // `FOR <variable> IN <expression>`.
    TokenType::FOR,
    TokenType::FOREACH,
    TokenType::CALL,
    TokenType::UNION,
    TokenType::LOAD,
    TokenType::DROP,
];

/// The one derived "this token ends the enclosing clause" predicate: a
/// reserved clause keyword ([`CLAUSE_KEYWORDS`]) or a reserved clause
/// starter ([`CLAUSE_STARTER_TOKENS`]). Every lookahead that must stop at a
/// clause boundary consults this instead of re-spelling the vocabulary —
/// `Parser::group_by_ends_clause` and the simple-CASE lookahead
/// (`ends_case_test_scan`), each adding only its own statement/item
/// terminals.
pub(crate) fn is_clause_boundary(ty: TokenType) -> bool {
    CLAUSE_KEYWORDS.contains(&ty) || CLAUSE_STARTER_TOKENS.contains(&ty)
}

/// The contextual (non-reserved, identifier-spelled) clause keywords:
/// words that start or continue a clause when they appear as a plain
/// `Identifier` at clause position, recognized by spelling -- the same
/// role as [`CLAUSE_KEYWORDS`], but these stay usable as ordinary
/// variable/label names everywhere else (`MATCH (show) RETURN show`).
/// Single-sourced here so the clause dispatcher
/// (`Parser::parse_clause_inner`) and the `SHOW SETTINGS`-style
/// filter-expression starter (`Parser::peek_starts_show_filter_expr`,
/// which excludes exactly this set so a following composed clause is not
/// swallowed as a filter expression) can never drift apart.
///
/// `NEXT` (CIP-213) and `CYPHER` (preamble) are members even though they
/// never start a clause inside `parse_clause_inner` -- they are
/// recognized at statement-block boundaries and in the pre-parser
/// preamble respectively. `START`/`STOP`/`NODETACH`/`OFFSET` are
/// deliberately *not* members: they only act clause-like before a
/// specific following word (`DATABASE`/`DELETE`/paging), so a bare
/// `SHOW SETTINGS start` still reads `start` as a name filter.
pub const CONTEXTUAL_CLAUSE_WORDS: [&str; 9] = [
    "alter",
    "cypher",
    "filter",
    "finish",
    "let",
    "next",
    "show",
    "terminate",
    "use",
];

/// True if `literal` (any case) spells one of the
/// [`CONTEXTUAL_CLAUSE_WORDS`].
pub fn is_contextual_clause_keyword(literal: &str) -> bool {
    CONTEXTUAL_CLAUSE_WORDS
        .iter()
        .any(|w| literal.eq_ignore_ascii_case(w))
}

/// A lexical token with its type, literal value, and source position.
///
/// The literal text borrows from the lexer's input (`'a`): identifiers,
/// keywords, numbers, parameters and escape-free string literals are slices
/// of the query text, and punctuation/operators and fixed error texts are
/// `&'static str` (which coerces to `'a`). Only synthesized text is owned —
/// escape-decoded string literals and `format!`-built error messages — so
/// the token stream costs no heap allocation per token beyond the
/// `Vec<Token>` itself (ADR-0505). Tokens never outlive the input: the only
/// consumer is the [`crate::parser::Parser`], built and dropped inside the
/// parse entry points.
#[derive(Debug, Clone, PartialEq)]
pub struct Token<'a> {
    pub ty: TokenType,
    pub literal: Cow<'a, str>,
    pub line: usize,
    pub col: usize,
    /// Byte offset of the token's first byte in the text the lexer was given
    /// (statement-relative, ADR-0800). `0` for a synthesized token.
    pub offset: u32,
    /// Byte offset one past the token's last byte (`offset == end` for a
    /// synthesized token).
    pub end: u32,
    /// Optional symbolic openCypher-TCK error-*detail* name carried by a
    /// [`TokenType::Error`] token (e.g. `"InvalidNumberLiteral"`,
    /// `"InvalidUnicodeLiteral"`). The parser propagates it onto the
    /// [`crate::ParseError`] it raises when it surfaces the error token, so a
    /// malformed number/unicode literal reports its specific TCK detail rather
    /// than the generic `UnexpectedSyntax`. `None` for every non-error token.
    pub detail: Option<&'static str>,
    /// Whether this token was authored backtick-quoted (e.g. `` `PATH` ``).
    /// Set by the lexer in its backtick arm so contextual unescaped-keyword
    /// checks read a token fact instead of peeking back into source bytes.
    pub(crate) quoted: bool,
}

impl<'a> Token<'a> {
    /// Whether this token is an unescaped (`!quoted`) identifier matching
    /// `word` ASCII case-insensitively.
    pub(crate) fn is_bare_ident(&self, word: &str) -> bool {
        self.ty == TokenType::Identifier && !self.quoted && self.literal.eq_ignore_ascii_case(word)
    }

    /// The `$(expr)` dynamic-opener sentinel: a Parameter token with the
    /// empty literal — the reserved encoding the lexer emits for the `(`
    /// glued to the `$`, the parser expands
    /// (`dynamic_label_quantifier_at`'s Default arm) and the normalizer
    /// declines to render (the empty literal is an encoding, never a
    /// name — see `cache_insert_eligible` for the separate
    /// dynamic-operand uncacheability rule). The one home of the
    /// encoding: no call site re-tests the raw literal. `pub(crate)`: both
    /// consumers are in-crate (the normalizer, the parser's quantifier) —
    /// widen only when a crate outside `relate-parser` must decode the
    /// sentinel.
    pub(crate) fn is_dynamic_opener_sentinel(&self) -> bool {
        matches!(self.ty, TokenType::Parameter) && self.literal.is_empty()
    }

    /// Byte offset of this token's first byte in `source` (of length `src_len`),
    /// or `None` for a synthesized token (`line == 0`) or out-of-range offset.
    pub(crate) fn source_start(&self, src_len: usize) -> Option<usize> {
        if self.line == 0 {
            return None;
        }
        let offset = self.offset as usize;
        (offset <= src_len).then_some(offset)
    }

    /// Build a token whose text is borrowed (`&'a str` / `&'static str`) or
    /// owned (`String`), per the ADR-0505 literal rule — `Into<Cow>` accepts
    /// all three without a hidden copy.
    pub fn new(ty: TokenType, literal: impl Into<Cow<'a, str>>, line: usize, col: usize) -> Self {
        Token {
            ty,
            literal: literal.into(),
            line,
            col,
            offset: 0,
            end: 0,
            detail: None,
            quoted: false,
        }
    }

    /// Mark this token as authored backtick-quoted.
    pub(crate) fn with_quoted(mut self) -> Self {
        self.quoted = true;
        self
    }

    /// The token with its source byte range set (the lexer's one place that
    /// knows where a token sits).
    pub(crate) fn with_range(mut self, offset: u32, end: u32) -> Self {
        self.offset = offset;
        self.end = end;
        self
    }

    /// Build a [`TokenType::Error`] token tagged with a TCK error-detail name
    /// (see [`Token::detail`]).
    pub fn error_with_detail(
        literal: impl Into<Cow<'a, str>>,
        line: usize,
        col: usize,
        detail: &'static str,
    ) -> Self {
        Token {
            detail: Some(detail),
            ..Self::new(TokenType::Error, literal, line, col)
        }
    }
}

/// The one declaration of the keyword vocabulary [`lookup_keyword`]
/// accepts: each `spelling => variant` pair (aliases included) generates
/// the stack-buffer match cascade, the derived [`LONGEST_KEYWORD_BYTES`]
/// bound, the test's spelling table and the [`keyword_spellings`]
/// iterator over it, so the cascade, the bound, the table and the
/// iterator can never drift apart — a spelling added here is classified,
/// bounded and exercised in the same change, and a spelling forgotten
/// cannot exist (there is no second list to forget it from).
macro_rules! declare_keywords {
    ($( $spelling:literal => $variant:expr ),+ $(,)?) => {
        /// The longest keyword spelling accepted by [`lookup_keyword`] in
        /// bytes (`CONSTRAINT`, `DESCENDING`) — derived from the one
        /// vocabulary declaration below, never re-spelled at the
        /// short-circuit or the stack buffer size, so no arm can fall
        /// outside the bound.
        const LONGEST_KEYWORD_BYTES: usize = {
            let lengths = [$($spelling.len()),+];
            let mut longest = 0;
            let mut i = 0;
            while i < lengths.len() {
                if lengths[i] > longest {
                    longest = lengths[i];
                }
                i += 1;
            }
            longest
        };

        const SHORTEST_KEYWORD_BYTES: usize = {
            let lengths = [$($spelling.len()),+];
            let mut shortest = usize::MAX;
            let mut i = 0;
            while i < lengths.len() {
                if lengths[i] < shortest {
                    shortest = lengths[i];
                }
                i += 1;
            }
            shortest
        };

        const _: () = assert!(LONGEST_KEYWORD_BYTES < 32);

        /// Per-first-letter bitmask of valid keyword byte lengths, derived
        /// from the one vocabulary declaration below: bit `len` of
        /// `KEYWORD_LEN_MASK[first_upper - b'A']` is set iff a keyword
        /// begins with `first_upper` and has byte length `len`. Rejects
        /// non-keyword identifiers (variables, labels, property keys) in
        /// one shift-and-mask before copying or uppercasing into the stack
        /// buffer.
        const KEYWORD_LEN_MASK: [u32; 26] = {
            let spellings: &[&[u8]] = &[$($spelling),+];
            let mut masks = [0u32; 26];
            let mut i = 0;
            while i < spellings.len() {
                let s = spellings[i];
                let first = s[0];
                assert!(first >= b'A' && first <= b'Z');
                masks[(first - b'A') as usize] |= 1u32 << s.len();
                i += 1;
            }
            masks
        };

        /// Look up a keyword from an identifier string (case-insensitive
        /// uppercase).
        ///
        /// No heap copy (ADR-0505): identifiers outside
        /// `[SHORTEST_KEYWORD_BYTES, LONGEST_KEYWORD_BYTES]` or whose
        /// `(first_ascii_letter, len)` bit is unset in [`KEYWORD_LEN_MASK`]
        /// short-circuit to `Identifier`; remaining candidates are
        /// ASCII-uppercased into a fixed stack buffer and matched against
        /// byte literals. Non-ASCII bytes pass through untouched (only
        /// `make_ascii_uppercase` is applied), so a Unicode identifier
        /// (ADR-0182) never matches a keyword — the same behavior
        /// `to_ascii_uppercase` gave.
        pub fn lookup_keyword(ident: &str) -> TokenType {
            let bytes = ident.as_bytes();
            let len = bytes.len();
            if !(SHORTEST_KEYWORD_BYTES..=LONGEST_KEYWORD_BYTES).contains(&len) {
                return TokenType::Identifier;
            }
            let first = bytes[0].to_ascii_uppercase();
            if !first.is_ascii_uppercase()
                || (KEYWORD_LEN_MASK[(first - b'A') as usize] & (1u32 << len)) == 0
            {
                return TokenType::Identifier;
            }
            let mut buf = [0u8; LONGEST_KEYWORD_BYTES];
            buf[..len].copy_from_slice(bytes);
            buf[..len].make_ascii_uppercase();
            match &buf[..len] {
                $( $spelling => $variant, )+
                _ => TokenType::Identifier,
            }
        }

        /// Every `(spelling, variant)` pair of the vocabulary, aliases
        /// included — generated from the same declaration as the cascade,
        /// so the test below pins the cascade itself, not a hand-copied
        /// twin of it. The tests' one spelling iterator
        /// ([`keyword_spellings`], directly below) derives from this same
        /// single vocabulary home; the const itself stays private to the
        /// module, so every consumer goes through the iterator and no
        /// site decodes the byte-literal table inline.
        #[cfg(test)]
        const KEYWORD_SPELLINGS: &[(&[u8], TokenType)] = &[$(($spelling, $variant)),+];

        /// [`KEYWORD_SPELLINGS`] as `&'static str` spellings — the one
        /// decode of the byte-literal table, kept beside the table it
        /// iterates so no test site converts inline. The declaration's
        /// match patterns force byte-literal spellings, so every one is
        /// ASCII by construction and the conversion is infallible.
        /// `pub(crate)`: the token module's own tests and the parser's
        /// schema tests share it.
        #[cfg(test)]
        pub(crate) fn keyword_spellings() -> impl Iterator<Item = (&'static str, TokenType)> {
            KEYWORD_SPELLINGS.iter().map(|&(spelling, ty)| {
                (
                    std::str::from_utf8(spelling).expect("keyword spellings are ASCII"),
                    ty,
                )
            })
        }
    };
}

declare_keywords! {
    b"MATCH" => TokenType::MATCH,
    b"OPTIONAL" => TokenType::OPTIONAL,
    b"CREATE" => TokenType::CREATE,
    b"INSERT" => TokenType::INSERT,
    b"MERGE" => TokenType::MERGE,
    b"DELETE" => TokenType::DELETE,
    b"DETACH" => TokenType::DETACH,
    b"SET" => TokenType::SET,
    b"REMOVE" => TokenType::REMOVE,
    b"RETURN" => TokenType::RETURN,
    b"WITH" => TokenType::WITH,
    b"UNWIND" => TokenType::UNWIND,
    b"WHERE" => TokenType::WHERE,
    b"ORDER" => TokenType::ORDER,
    b"BY" => TokenType::BY,
    b"ASC" => TokenType::ASC,
    b"ASCENDING" => TokenType::ASC,
    b"DESC" => TokenType::DESC,
    b"DESCENDING" => TokenType::DESC,
    b"LIMIT" => TokenType::LIMIT,
    b"SKIP" => TokenType::SKIP,
    b"AS" => TokenType::AS,
    b"DISTINCT" => TokenType::DISTINCT,
    b"AND" => TokenType::AND,
    b"OR" => TokenType::OR,
    b"NOT" => TokenType::NOT,
    b"XOR" => TokenType::XOR,
    b"IN" => TokenType::IN,
    b"STARTS" => TokenType::STARTS,
    b"ENDS" => TokenType::ENDS,
    b"CONTAINS" => TokenType::CONTAINS,
    b"IS" => TokenType::IS,
    b"NULL" => TokenType::NULL,
    b"TRUE" => TokenType::TRUE,
    b"FALSE" => TokenType::FALSE,
    b"CASE" => TokenType::CASE,
    b"WHEN" => TokenType::WHEN,
    b"THEN" => TokenType::THEN,
    b"ELSE" => TokenType::ELSE,
    b"END" => TokenType::END,
    b"FOREACH" => TokenType::FOREACH,
    b"CALL" => TokenType::CALL,
    b"YIELD" => TokenType::YIELD,
    b"UNION" => TokenType::UNION,
    b"ALL" => TokenType::ALL,
    b"ON" => TokenType::ON,
    b"INDEX" => TokenType::INDEX,
    b"CONSTRAINT" => TokenType::CONSTRAINT,
    b"FOR" => TokenType::FOR,
    b"REQUIRE" => TokenType::REQUIRE,
    b"UNIQUE" => TokenType::UNIQUE,
    b"EXISTS" => TokenType::EXISTS,
    b"IF" => TokenType::IF,
    b"DROP" => TokenType::DROP,
    b"VECTOR" => TokenType::VECTOR,
    b"POINT" => TokenType::POINT,
    b"OPTIONS" => TokenType::OPTIONS,
    b"NODE" => TokenType::NODE,
    b"REL" => TokenType::REL,
    b"COUNT" => TokenType::COUNT,
    b"COLLECT" => TokenType::COLLECT,
    b"LOAD" => TokenType::LOAD,
    b"FROM" => TokenType::FROM,
    b"CSV" => TokenType::CSV,
    b"REDUCE" => TokenType::REDUCE,
    b"SPATIAL" => TokenType::SPATIAL,
    b"EXPLAIN" => TokenType::EXPLAIN,
    b"PROFILE" => TokenType::PROFILE,
    b"INFINITY" => TokenType::INFINITY,
    b"INF" => TokenType::INFINITY,
    b"NAN" => TokenType::NAN,
}

/// True when `name` must be backtick-quoted to round-trip as a Cypher name.
///
/// The DDL / canonical identifier-quoting policy: a name is bare only when it
/// has the plain identifier shape
/// ([`relate_model::identifier::has_plain_identifier_shape`]) **and**
/// [`lookup_keyword`] does not classify it as a keyword.
///
/// Keyword names need quotes even in positions that accept them bare (a
/// property key after `.`, a label or relationship type per ADR-0169) because
/// the same spelling is a keyword in the positions that call
/// [`TokenType::is_ident_like`] — a variable, alias, map key, or the
/// `ON (n.prop)` property name of `CREATE INDEX` — so the unquoted form
/// would not parse everywhere. Quoting every keyword keeps one rendered
/// statement runnable in every position instead of deciding per site.
pub fn identifier_needs_quotes(name: &str) -> bool {
    !relate_model::identifier::has_plain_identifier_shape(name) || lookup_keyword(name).is_keyword()
}

/// Renders `name` as a Cypher identifier for generated Cypher text: bare
/// when [`identifier_needs_quotes`] is false, otherwise through
/// [`relate_model::identifier::quote_identifier_always`] (the one
/// spelling of the quoting escape).
pub fn quote_identifier(name: &str) -> String {
    if identifier_needs_quotes(name) {
        relate_model::identifier::quote_identifier_always(name)
    } else {
        name.to_string()
    }
}

/// Byte offset of the first byte of each 1-based line; O(source) once.
/// The one spelling of the line table, shared by the parser's
/// `token_byte_offset` and the statement normalizer (ADR-0503).
#[cfg(test)]
pub(crate) fn line_starts_of(source: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// The byte offset of `tok`'s first byte in its source, given that
/// source's [`line_starts_of`] table and its byte length: the lexer
/// counts columns in bytes (`Lexer::advance` does `col += 1` per byte),
/// so `line_start + col - 1` is exactly the token's byte offset — no
/// per-token source rescan, and no char/byte-column mismatch after
/// non-ASCII text. `None` when the position does not land inside the
/// source — the one spelling of that half of the contract, so no caller
/// re-checks it.
#[cfg(test)]
pub(crate) fn token_start_byte(
    tok: &Token<'_>,
    line_starts: &[usize],
    source_len: usize,
) -> Option<usize> {
    let line_idx = tok.line.checked_sub(1)?;
    let col_bytes = tok.col.checked_sub(1)?;
    let offset = line_starts.get(line_idx)? + col_bytes;
    (offset <= source_len).then_some(offset)
}

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
