//! The relationship patterns' Unicode spelling alphabet (ADR-0794): the
//! `oC_Dash`, `oC_LeftArrowHead` and `oC_RightArrowHead` code-point
//! tables and their one classification into the single-character token
//! types. A grammar-production module of the token layer — the
//! vocabulary's home, beside the kind predicates in `token/facts.rs` —
//! so the classification predicate below derives from the same table
//! the lexer's fallback reader consults.

use super::TokenType;

/// The `oC_Dash` production's 11 Unicode spellings (the twelfth member
/// is the ASCII `-`, which stays [`TokenType::Dash`]): the alternatives
/// the openCypher grammar admits for every dash of a relationship
/// pattern — and nowhere else, the grammar's expression productions
/// spell their operators as the literal ASCII `-`.
const OC_DASH: [char; 11] = [
    '\u{00AD}', // soft hyphen
    '\u{2010}', // hyphen
    '\u{2011}', // non-breaking hyphen
    '\u{2012}', // figure dash
    '\u{2013}', // en dash
    '\u{2014}', // em dash
    '\u{2015}', // horizontal bar
    '\u{2212}', // minus sign
    '\u{FE58}', // small em dash
    '\u{FE63}', // small hyphen-minus
    '\u{FF0D}', // fullwidth hyphen-minus
];

/// The `oC_LeftArrowHead` production's four Unicode spellings (beside
/// the ASCII `<`, which keeps its comparison tokens and fuses into
/// `<-`).
const OC_LEFT_ARROW_HEAD: [char; 4] = ['\u{27E8}', '\u{3008}', '\u{FE64}', '\u{FF1C}'];

/// The `oC_RightArrowHead` production's four Unicode spellings (beside
/// the ASCII `>`, which keeps its comparison tokens and fuses into
/// `->`).
const OC_RIGHT_ARROW_HEAD: [char; 4] = ['\u{27E9}', '\u{3009}', '\u{FE65}', '\u{FF1E}'];

/// The one mapping of code-point table to token type — the single home
/// of the production alphabet, iterated by the classification and by
/// the tests that pin it, so a production change is a table edit.
pub(crate) const PATTERN_SYMBOLS: [(&[char], TokenType); 3] = [
    (&OC_DASH, TokenType::UnicodeDash),
    (&OC_LEFT_ARROW_HEAD, TokenType::UnicodeLeftArrowHead),
    (&OC_RIGHT_ARROW_HEAD, TokenType::UnicodeRightArrowHead),
];

/// The one classification of the relationship patterns' Unicode
/// spellings: the single-character token type a decoded code point
/// carries, or `None` when it is none of the `oC_Dash` /
/// `oC_LeftArrowHead` / `oC_RightArrowHead` alternatives. The lexer's
/// fallback arm consults this before the one-character invalid report,
/// so a dash- or arrowhead-like code point outside the productions
/// (U+1806, U+2039, …) still errors as `InvalidUnicodeCharacter`. The
/// new token types are admitted only where a relationship pattern can
/// appear — every operator site matches [`TokenType::Dash`] exactly, so
/// arithmetic minus, unary minus, `-=` and list-slice negatives reject
/// the Unicode spellings without an edit (the grammar's own split: its
/// expression productions spell their operators as the literal ASCII
/// `-`).
pub(crate) fn unicode_pattern_symbol(c: char) -> Option<TokenType> {
    PATTERN_SYMBOLS
        .iter()
        .find_map(|(table, ty)| table.contains(&c).then_some(*ty))
}

impl TokenType {
    /// Whether this token is one of the relationship patterns' Unicode
    /// spellings — derived from [`PATTERN_SYMBOLS`], the one vocabulary
    /// table, so a production family added or moved there lands here
    /// without a second list. A grammar position that surfaces such a
    /// token reports it through
    /// [`crate::token::INVALID_UNICODE_CHARACTER_DETAIL`], the
    /// character-level rejection every non-pattern position gives these
    /// spellings (arithmetic minus, unary minus, `-=`, list-slice
    /// negatives all match [`TokenType::Dash`] exactly).
    pub(crate) fn is_unicode_pattern_symbol(self) -> bool {
        PATTERN_SYMBOLS.iter().any(|(_, ty)| *ty == self)
    }
}
