//! GQL `<value definition>` clauses (ADR-0811): the
//! `VALUE <binding> = <expr> [, …]` list parsed at the head of a
//! `<statement block>` — the statement-block-head grammar family beside
//! the `DEFINE` block (`definitions.rs`), parsed at the same single
//! choke point (`parse_statement_block_at_current_depth`) and nowhere
//! else.
//!
//! `VALUE` is a non-reserved word recognized by spelling on a plain
//! `Identifier` token, so `value` stays a usable variable name
//! everywhere else; the block entry owns the head-of-block splice of the
//! parsed list into the statement's `value_defs`.

use super::*;

impl<'a> Parser<'a> {
    /// True when a `<value definition>` starts at the current position:
    /// the non-reserved word `VALUE`, by spelling on a plain `Identifier`
    /// token (so `value` stays a usable variable name everywhere else).
    fn at_value_keyword(&self) -> bool {
        self.peek_is_ident("value")
    }

    /// Parses a statement block's `<value definition>` list: zero or more
    /// `VALUE` clauses, each one or more `<binding variable> = <value
    /// expression>` initializers. A non-empty list must be followed by a
    /// statement — the one refusal over the statement-boundary
    /// vocabulary ([`Self::cannot_begin_statement`], the five tokens and
    /// the contextual `NEXT` alike) this list's only call site consults,
    /// so the block entry stays pure orchestration.
    pub(super) fn parse_value_definitions(&mut self) -> ParseResult<Vec<ValueClause>> {
        let mut clauses = Vec::new();
        while self.at_value_keyword() {
            clauses.push(self.parse_value_clause()?);
        }
        if !clauses.is_empty() && self.cannot_begin_statement() {
            return Err(self.error("InvalidSyntax: VALUE must be followed by a statement"));
        }
        Ok(clauses)
    }

    /// Parses one `VALUE <binding> = <expr> [, <binding> = <expr> ...]`
    /// definition clause, the leading `VALUE` keyword consumed here.
    fn parse_value_clause(&mut self) -> ParseResult<ValueClause> {
        self.next_token();
        let mut bindings = Vec::new();
        loop {
            let name = self.parse_schema_name("a variable name after VALUE")?;
            self.expect(TokenType::Equals)?;
            let expr = self.parse_expression()?;
            bindings.push(ValueBinding { name, expr });
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        Ok(ValueClause { bindings })
    }
}
