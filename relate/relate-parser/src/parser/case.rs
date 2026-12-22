//! The CASE expression family: the searched and simple forms, the
//! CIP-143/CIP-190 `WHEN` operand lists, and the CIP-190
//! `case`-as-variable lookahead. Split out of `expressions` so that
//! file stops growing with the CASE grammar (AGENTS.md file-size rule).

use super::operators::{OR, PLUS};
use super::BracketSet;
use super::*;
use crate::token::is_clause_boundary;

/// Tokens that end the enclosing projection item or clause at bracket depth
/// zero, so the simple-CASE lookahead can stop scanning there. The clause
/// half is the one shared boundary predicate ([`is_clause_boundary`],
/// covering `AS` and every clause keyword/starter); this adds only the
/// item-local terminals.
fn ends_case_test_scan(tok: &Token) -> bool {
    matches!(
        tok.ty,
        TokenType::EOF
            | TokenType::Semicolon
            | TokenType::Comma
            | TokenType::THEN
            | TokenType::ELSE
            | TokenType::END
            | TokenType::RETURN
            | TokenType::YIELD
    ) || is_clause_boundary(tok.ty)
}

/// Whether a simple-CASE test operand is a stable read: a variable, a
/// parameter, a literal, or a property of a stable read. Such an operand
/// evaluates to the same value every time within one CASE evaluation and
/// costs a lookup, so repeating it in each `WHEN` predicate is both correct
/// and free; every other operand (a function call, an aggregate, a
/// subquery, a comprehension, ...) is held once ([`CaseExpr::operand`]).
fn is_stable_read(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Variable(_) | ExprKind::Parameter(_) => true,
        ExprKind::Property(p) => p.static_property().is_some() && is_stable_read(&p.expr),
        ExprKind::Paren(inner) => is_stable_read(inner),
        _ => false,
    }
}

impl<'a> Parser<'a> {
    /// Whether the `CASE` at the cursor opens the CASE grammar instead of
    /// naming an ordinary variable (CIP-190 near-ambiguities): exactly when
    /// a `WHEN` follows the test expression at bracket depth zero. The scan
    /// stops at the first token that ends the enclosing item/clause (the
    /// shared boundary predicate), so a `case` variable followed by any
    /// operator, postfix form or clause keeps the identifier reading; it is
    /// exact rather than length-capped, since an over-long operand is still
    /// a valid simple-CASE test. This is what lets both
    /// `CASE [1,2] WHEN …`/`CASE -1 WHEN …` (simple-form tests) and
    /// `case[0]`/`case - 1`/`case {name: …}` (variable uses) parse.
    ///
    /// A keyword-spelled variable can open the test operand
    /// (`CASE limit WHEN …`, `CASE skip WHEN …`, `CASE order WHEN …`,
    /// ADR-0191): its token is a clause boundary, which would end the scan
    /// before the `WHEN` is seen. The operand's first token is therefore
    /// read as a variable, and the scan starts at the token after it, when
    /// that token can only continue an operand: a `WHEN`, a member access
    /// `.`, or an infix-only operator (ADR-0792's rule for keyword-spelled
    /// names). `case LIMIT 1` keeps the clause reading.
    pub(super) fn case_grammar_entered(&self) -> bool {
        let first = self.peek_at(1);
        let next = self.peek_at(2).ty;
        let skip_first_name = first.ty.is_schema_name()
            && (next == TokenType::WHEN || next == TokenType::Dot || next.is_infix_only_operator());
        let scan_from = self.pos + if skip_first_name { 2 } else { 1 };
        let mut depth = 0usize;
        for tok in &self.tokens[scan_from..] {
            if BracketSet::AllBrackets.opens(tok.ty) {
                depth += 1;
            } else if BracketSet::AllBrackets.closes(tok.ty) {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            } else if depth == 0 {
                if tok.ty == TokenType::WHEN {
                    return true;
                }
                if ends_case_test_scan(tok) {
                    return false;
                }
            }
        }
        false
    }

    pub(super) fn parse_case_expr(&mut self) -> ParseResult<Expr> {
        let start = self.start_offset();
        self.next_token(); // consume CASE

        // The simple form's test operand is lowered into each `WHEN` here
        // (`parse_simple_when_operand`), so no consumer downstream has to
        // carry a comparison-vs-truthy mode. A stable operand is repeated in
        // each predicate; any other operand is held once and the predicates
        // read it through `Expr::CaseOperand` (see `CaseExpr`).
        let operand = if self.peek_type() != TokenType::WHEN {
            Some(self.parse_expression()?)
        } else {
            None
        };
        let (shared_operand, operand) = match operand {
            Some(op) if !is_stable_read(&op) => {
                let placeholder = Expr::new(ExprKind::CaseOperand, op.span);
                (Some(op), Some(placeholder))
            }
            other => (None, other),
        };

        let mut whens = Vec::new();
        while self.peek_type() == TokenType::WHEN {
            self.next_token();
            let condition = match &operand {
                Some(operand) => self.parse_simple_when_operand(operand)?,
                None => self.parse_expression()?,
            };
            self.expect(TokenType::THEN)?;
            let result = self.parse_expression()?;
            whens.push(WhenClause { condition, result });
        }

        let else_expr = if self.peek_type() == TokenType::ELSE {
            self.next_token();
            Some(self.parse_expression()?)
        } else {
            None
        };

        self.expect(TokenType::END)?;
        Ok(self.node(
            ExprKind::Case(Box::new(CaseExpr {
                operand: shared_operand,
                whens,
                else_expr,
            })),
            start,
        ))
    }

    /// The right operand of a `WHEN <operand> CONTAINS/STARTS WITH/ENDS WITH
    /// <expr>` predicate: a leading `+` is the unary plus that renders the
    /// keyword reading of the source's `CONTAINS + 1` as `CONTAINS (+1)`
    /// (Neo4j `KeywordPriority`, the "CONTAINS +" example). Unary `+` stays
    /// out of the general expression grammar: `RETURN NOT + 1` and
    /// `RETURN DISTINCT + 1` are pinned syntax errors (ADR-0191's reference
    /// rows), so the completion is scoped to the predicate operand that needs
    /// it rather than widening the grammar.
    fn parse_string_match_rhs(&mut self) -> ParseResult<Expr> {
        if self.peek_type() != TokenType::Plus {
            return self.parse_add_sub();
        }
        let start = self.start_offset();
        self.next_token();
        let expr = self.parse_add_sub()?;
        Ok(self.node(
            ExprKind::Unary(Box::new(UnaryExpr { op: PLUS, expr })),
            start,
        ))
    }

    /// Parses a simple-CASE `WHEN`'s `<when operand>` (the `WHEN` already
    /// consumed): a comma-separated `<when operand list>` (CIP-143/CIP-190)
    /// whose elements each lower to a predicate on the CASE operand — a
    /// plain value to `operand = value`, a predicate form to itself. A list
    /// of two-or-more elements folds into one OR-ed predicate. Lowering every
    /// element (not just list members) is what lets the model store the
    /// searched form only.
    fn parse_simple_when_operand(&mut self, operand: &Expr) -> ParseResult<Expr> {
        let mut acc = self.parse_when_operand_element(operand)?;
        while self.peek_type() == TokenType::Comma {
            self.next_token();
            let predicate = self.parse_when_operand_element(operand)?;
            // A desugared fold over the operand list: no source text of its
            // own, so it stays unspanned.
            acc = Expr::unspanned(ExprKind::Binary(Box::new(BinaryExpr {
                left: acc,
                op: OR,
                right: predicate,
            })));
        }
        Ok(acc)
    }

    /// One element of a simple-CASE `WHEN` operand list: a leading simple
    /// comparison operator (`WHEN < 1`) or an IS/`:`/`::` predicate, or
    /// one of the advanced comparison operators the shared suffix
    /// production owns (`IN`, the string predicates, `=~`), becomes a
    /// predicate over the CASE operand; anything else is a plain value,
    /// lowered here to the equality comparison the executor would
    /// otherwise build at evaluation time.
    fn parse_when_operand_element(&mut self, operand: &Expr) -> ParseResult<Expr> {
        // Decide the operator first — the leading comparison form consumes
        // its token, the plain-value form defaults to equality — then build
        // the comparison node once for both.
        let op = match self.take_comparison_spelling() {
            Some((op, _)) => op,
            None => match self.parse_when_operand_predicate(operand)? {
                Some(predicate) => return Ok(predicate),
                // A plain value lowers to the equality comparison.
                None => TokenType::EQUALS,
            },
        };
        // The desugared `operand <op> value`: the operand is not adjacent to
        // the value, so the node carries no span (its children keep theirs).
        Ok(Expr::unspanned(ExprKind::Comparison(Box::new(
            ComparisonExpr {
                left: operand.clone(),
                op,
                right: self.parse_expression()?,
            },
        ))))
    }

    /// Parses a simple-CASE WHEN operand that is a predicate on the CASE
    /// `operand` (the `WHEN` already consumed), or returns `None` without
    /// consuming anything when the WHEN operand is a plain value compared
    /// for equality with it.
    pub(super) fn parse_when_operand_predicate(
        &mut self,
        operand: &Expr,
    ) -> ParseResult<Option<Expr>> {
        // `=~` takes this position's full-expression right operand —
        // the operand grammar the leading comparison operators and the
        // plain values below have always had here — not the string
        // predicates' predicate-level rhs: an operator's right-operand
        // grammar is a property of the position, and the suffix
        // production still owns how `=~` parses.
        let suffix = match self.peek_type() {
            TokenType::RegexMatch => {
                self.parse_in_or_string_match_suffix(operand.clone(), None, Self::parse_expression)?
            }
            // The `<when operand>` completion: every other token is
            // offered to the shared comparison-suffix production — it
            // owns the advanced operators' and IS-tails' vocabulary —
            // and an `Unmatched` is the plain-value WHEN operand.
            _ => self.parse_advanced_comparison_suffix(
                operand.clone(),
                None,
                Self::parse_string_match_rhs,
                IsLabelPolicy::WhenOperand,
            )?,
        };
        Ok(suffix.into_option())
    }
}
