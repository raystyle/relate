//! Source spans on expression nodes (ADR-0800): the one place that turns
//! token byte offsets into the [`Span`] an [`Expr`] carries, so no build
//! site repeats the offset arithmetic.

use super::*;
use relate_model::{Span, Spanned};

impl<'a> Parser<'a> {
    /// Where the input ends: where the last token ended, or 0 for a stream
    /// holding no token (a blank interpolation embed). The one spelling of
    /// the rule; error positions read it too.
    pub(super) fn end_of_input_offset(&self) -> u32 {
        self.tokens.last().map_or(0, |last| last.end)
    }

    /// The byte offset of the token at the cursor: where the node about to
    /// be parsed begins. Capture it before consuming the node's first token.
    ///
    /// Past the last token the cursor sits at end of input: the offset is
    /// where the last token ended, never the synthetic EOF token's 0.
    pub(super) fn start_offset(&self) -> u32 {
        match self.tokens.get(self.pos) {
            Some(tok) => tok.offset,
            // The stream carries no EOF token (the parser's `peek` answers
            // a synthetic one past the end): end of input.
            None => self.end_of_input_offset(),
        }
    }

    /// The byte offset of the last consumed token: where a node begins
    /// whose first token (a subquery's `EXISTS`/`COUNT`/`COLLECT` keyword)
    /// the caller consumed before handing over. The invariant — a token was
    /// consumed — holds at every caller; a violation is a parser bug, not a
    /// position to invent.
    pub(super) fn prev_token_start(&self) -> u32 {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map(|t| t.offset)
            .expect("a consumed token precedes the subquery brace")
    }

    /// The span from `start` (a [`Parser::start_offset`] capture) to the end
    /// of the last consumed token, or `None` for a parser over text whose
    /// offsets are not statement positions (an interpolation embed's
    /// fragment, see [`Parser::spans`]) — never a fabricated range.
    pub(super) fn span_from(&self, start: u32) -> Option<Span> {
        if !self.spans {
            return None;
        }
        let last = self.pos.checked_sub(1).and_then(|i| self.tokens.get(i))?;
        // A node's tokens are consumed after its start was captured, so the
        // last one ends at or after `start`; `Span::new` asserts it.
        Some(Span::new(start, last.end))
    }

    /// The span of one already-consumed token, under the same
    /// [`Parser::spans`] rule as [`Parser::span_from`].
    pub(super) fn token_span(&self, tok: &Token<'_>) -> Option<Span> {
        self.spans.then(|| Span::new(tok.offset, tok.end))
    }

    /// `expr`'s node re-stamped as spanning `start` to the last consumed
    /// token: the form for a node a builder synthesizes (a desugared call
    /// such as `trim(...)`) whose source text the caller knows.
    pub(super) fn respan(&self, expr: Expr, start: u32) -> Expr {
        self.node(expr.kind, start)
    }

    /// [`Parser::node`] for a node whose start may be unknown: `None` when
    /// the node's left operand is not source text adjacent to it (the
    /// simple-CASE operand a `WHEN` predicate is desugared over), so the
    /// node stays unspanned rather than claiming the gap.
    pub(super) fn node_from(&self, kind: ExprKind, start: Option<u32>) -> Expr {
        Expr::new(kind, start.and_then(|s| self.span_from(s)))
    }

    /// `node` wrapped with the span from `start` to the last consumed token
    /// (ADR-0867): the form for every non-expression AST node.
    pub(super) fn spanned<T>(&self, node: T, start: u32) -> Spanned<T> {
        Spanned::new(node, self.span_from(start))
    }

    /// An expression node of `kind` spanning `start` to the last consumed
    /// token.
    pub(super) fn node(&self, kind: ExprKind, start: u32) -> Expr {
        Expr::new(kind, self.span_from(start))
    }
}
