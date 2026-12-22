//! The parser's error-construction family: the token-expectation
//! consumers (`expect`/`expect_detail`) and the error constructors
//! (`error`/`error_at_token`/`expected_token_error`/`internal_error`)
//! every grammar site raises through — one child-module `impl Parser`
//! block, the established split of the parser hub, so the hub stays
//! under the 1k-line gate (LABS-311).

use super::Parser;
use crate::error::{ParseError, ParseResult};
use crate::token::{Token, TokenType, INVALID_UNICODE_CHARACTER_DETAIL};

impl<'a> Parser<'a> {
    pub(super) fn expect(&mut self, ty: TokenType) -> ParseResult<Token<'a>> {
        let tok = self.next_token();
        if tok.ty != ty {
            return Err(self.expected_token_error(ty, &tok));
        }
        Ok(tok)
    }

    /// The `expected <ty>, got <tok>` error at `tok`, shared by every
    /// single-token expectation.
    pub(super) fn expected_token_error(&self, ty: TokenType, tok: &Token) -> ParseError {
        self.error_at_token(
            tok,
            format!("expected {:?}, got {:?} ({:?})", ty, tok.literal, tok.ty),
        )
    }

    /// Like [`Parser::expect`] but tags the raised error with a specific
    /// openCypher-TCK error *detail* name. Used at grammar positions
    /// where a mismatch has a more precise classification than the generic
    /// `UnexpectedSyntax` — e.g. the closing `]` of a relationship pattern
    /// (`InvalidRelationshipPattern`).
    pub(super) fn expect_detail(
        &mut self,
        ty: TokenType,
        detail: &'static str,
    ) -> ParseResult<Token<'a>> {
        let tok = self.next_token();
        if tok.ty != ty {
            return Err(self.expected_token_error(ty, &tok).with_detail(detail));
        }
        Ok(tok)
    }

    pub(super) fn error(&self, msg: impl Into<String>) -> ParseError {
        let tok = self.peek();
        self.error_at_token(tok, msg)
    }

    pub(super) fn error_at_token(&self, tok: &Token, msg: impl Into<String>) -> ParseError {
        let (line, col, span) = self.error_site(tok);
        let err = ParseError::new(msg, line, col)
            .with_source(self.source)
            .with_span(span);
        // A lexer error token (malformed number/unicode literal) carries the
        // specific openCypher-TCK error *detail* it should surface — propagate
        // it so the raised parse error reports e.g. `InvalidNumberLiteral`
        // instead of the generic `UnexpectedSyntax`. Non-error
        // tokens carry no detail, so this is a no-op for the common case.
        //
        // The relationship patterns' Unicode spellings are the one
        // non-error token class that carries a detail of its own: they lex
        // as their own single-character tokens
        // (`lexer::unicode_pattern_symbol`), so an `InvalidUnicodeCharacter`
        // can no longer be raised at the lexer — it is raised here, at the
        // position where the grammar surfaces a token no rule accepts.
        // Every position but a relationship pattern's head/tail rejects
        // them (arithmetic minus, unary minus, `-=`, list-slice negatives
        // all match `TokenType::Dash` exactly), so this is the
        // character-level rejection LABS-188 authored, and the
        // Mathematical3 [1] subtraction query keeps its detail.
        let detail = if tok.ty.is_unicode_pattern_symbol() {
            Some(INVALID_UNICODE_CHARACTER_DETAIL)
        } else {
            tok.detail
        };
        match detail {
            Some(detail) => err.with_detail(detail),
            None => err,
        }
    }

    /// Where an error at `tok` points: the token's own line, column and byte
    /// range, or, for the end-of-input sentinel (which has no position of
    /// its own), the empty range just past the last token, with the line and
    /// column that offset has in the source. The span is withheld for an
    /// interpolation fragment, whose offsets are not statement positions
    /// (ADR-0800).
    fn error_site(&self, tok: &Token) -> (usize, usize, Option<relate_model::Span>) {
        let (line, col, offset, end) = if tok.ty == TokenType::EOF {
            // Past the last token. The stream carries no EOF token (it is
            // synthesized past the end), so an empty stream is offset 0.
            let past = self.end_of_input_offset();
            let (line, col) = line_col_at(self.source, past as usize);
            (line, col, past, past)
        } else {
            (tok.line, tok.col, tok.offset, tok.end)
        };
        (
            line,
            col,
            self.spans.then(|| relate_model::Span::new(offset, end)),
        )
    }

    /// A violated parser-internal invariant (e.g. the `parse_postfix`
    /// namespace-call state machine reaching a state the memoized scan's
    /// verdict rules out). The query engine's contract is typed errors,
    /// never panics, so even a "cannot happen" state surfaces as a typed
    /// parse error whose message marks it as an internal bug rather than a
    /// user-syntax problem.
    pub(super) fn internal_error(&self, msg: impl Into<String>) -> ParseError {
        self.error(format!("internal parser error: {}", msg.into()))
    }
}

/// The 1-based line and byte column of byte `offset` in `source`, the
/// convention the lexer's own tokens use.
fn line_col_at(source: &str, offset: usize) -> (usize, usize) {
    debug_assert!(offset <= source.len(), "offset {offset} past the source");
    let before = &source.as_bytes()[..offset.min(source.len())];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let line_start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    (line, before.len() - line_start + 1)
}
