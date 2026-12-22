//! The comparison-operand predicate productions shared by the general
//! comparison grammar and the simple-CASE `WHEN` operand: the advanced
//! comparison operators' single optional suffix, the `IS [NOT]`
//! predicate, and the composed tail that sequences both once for the
//! two positions.

use super::operators::{CONTAINS, ENDS_WITH, REGEX_MATCH, STARTS_WITH};
use super::*;

/// The outcome of one optional predicate-suffix production: it either
/// parsed (`Parsed`) or the next token starts none of its forms, in which
/// case the operand is handed back untouched for the caller's next try.
pub(super) enum Suffix {
    Parsed(Expr),
    Unmatched(Expr),
}

impl Suffix {
    /// The operand's expression, predicate or not — the composite
    /// caller's "hand me back whatever this is".
    pub(super) fn into_expr(self) -> Expr {
        match self {
            Suffix::Parsed(expr) | Suffix::Unmatched(expr) => expr,
        }
    }

    /// `Some` only when a predicate fired — the plain-value signal of a
    /// simple-CASE `WHEN` operand.
    pub(super) fn into_option(self) -> Option<Expr> {
        match self {
            Suffix::Parsed(expr) => Some(expr),
            Suffix::Unmatched(_) => None,
        }
    }
}

/// How a bare label after `IS [NOT]` (no `LABELED` keyword) is read.
///
/// The two grammar positions deliberately differ and a test pins both: in
/// the general grammar `x IS A` is the non-strict spelling (`IS NOT A` is
/// strict, the shorthand for `IS NOT LABELED`), while a simple-CASE
/// `WHEN IS A` operand is always strict.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IsLabelPolicy {
    /// `x IS [NOT] ...` in the comparison grammar; a missing label is the
    /// missing-`NULL` error.
    General,
    /// `WHEN IS [NOT] ...` of a simple CASE.
    WhenOperand,
}

impl<'a> Parser<'a> {
    /// The whole `IS [NOT] <predicate>` suffix — the one production for
    /// the IS-introduced predicates in both grammar positions (`IS` and
    /// any `NOT` already consumed by the caller): the chronological
    /// comparison, the `:: <value type>` / `TYPED <value type>` type
    /// predicate, `[<normal form>] NORMALIZED`, `NULL`, and the label
    /// tail — `LABELED <label-expr>` (always strict) or a bare
    /// `<label-expr>` whose strictness `policy` decides (`IS NOT
    /// <label-expr>` being the shorthand for `IS NOT LABELED`). After
    /// `IS [NOT]` one of these forms must follow — the general grammar
    /// reports the missing `NULL` when no label can start, a CASE
    /// operand the label-expression error — so this always builds a
    /// predicate or fails, never an [`Suffix::Unmatched`].
    pub(super) fn parse_is_suffix(
        &mut self,
        operand: Expr,
        start: Option<u32>,
        negated: bool,
        policy: IsLabelPolicy,
    ) -> ParseResult<Expr> {
        if let Some(op) = self.peek_chronological_op() {
            // a IS [NOT] BEFORE | AFTER | SAME INSTANT | SAME
            // REPRESENTATION b  (Cypher 25 chronological comparison; the
            // four words are contextual identifiers, not reserved).
            self.consume_chronological_op(op);
            let right = self.parse_add_sub()?;
            return Ok(self.node_from(
                ExprKind::ChronologicalCompare(Box::new(ChronologicalCompareExpr {
                    left: operand,
                    op,
                    right,
                    negated,
                })),
                start,
            ));
        }
        if self.peek_type() == TokenType::DoubleColon || self.peek_is_typed_keyword() {
            // IS [NOT] :: <value type> | IS [NOT] TYPED <value type>
            // (type predicate)
            self.next_token();
            let type_expr = self.parse_value_type()?;
            return Ok(self.node_from(
                ExprKind::IsType(Box::new(IsTypeExpr {
                    expr: operand,
                    type_expr,
                    negated,
                })),
                start,
            ));
        }
        if self.peek_is_normal_form_or_normalized() {
            // IS [NOT] [<normal form>] NORMALIZED
            let form = self.try_consume_normal_form_keyword();
            self.expect_keyword_ident("NORMALIZED")?;
            return Ok(self.node_from(
                ExprKind::IsNormalized(Box::new(IsNormalizedExpr {
                    expr: operand,
                    form,
                    negated,
                })),
                start,
            ));
        }
        if self.peek_type() == TokenType::NULL {
            // IS [NOT] NULL
            self.next_token();
            return Ok(self.node_from(
                ExprKind::IsNull(Box::new(IsNullExpr {
                    expr: operand,
                    negated,
                })),
                start,
            ));
        }
        // The label tail: `LABELED <label-expr>` (always strict) or a
        // bare `<label-expr>` whose strictness `policy` decides.
        let labeled = self.peek_is_labeled_keyword();
        if labeled {
            self.next_token();
        } else if policy == IsLabelPolicy::General && !self.peek_can_start_label_expr() {
            let tok = self.next_token();
            return Err(self.expected_token_error(TokenType::NULL, &tok));
        }
        let strict = labeled
            || match policy {
                IsLabelPolicy::General => negated,
                IsLabelPolicy::WhenOperand => true,
            };
        let label_expr = self.parse_label_expr_body(true, false)?.expr;
        Ok(self.node_from(
            ExprKind::HasLabel(Box::new(HasLabelExpr {
                expr: operand,
                label_expr,
                negated,
                strict,
            })),
            start,
        ))
    }

    /// The `IN` / `STARTS WITH` / `ENDS WITH` / `CONTAINS` / `=~` suffix
    /// of the comparison grammar and of a simple-CASE `WHEN` operand.
    /// All five are the grammar's advanced comparison operators — a
    /// single optional suffix that never chains, so a second one
    /// directly after (`'ab' =~ 'a' =~ 'b'`, `'ab' ENDS WITH 'b'
    /// =~ 'a'`) is left for the caller's ordinary unexpected-token
    /// error, exactly like a doubled string predicate. `start` is the
    /// byte offset where `left` begins, or `None` when `left` is not text
    /// adjacent to the suffix (the CASE operand of a `WHEN` predicate),
    /// which leaves the built node unspanned. `rhs` parses the
    /// right operand: every caller supplies its own position's operand
    /// grammar (the general comparison grammar its add-or-subtract
    /// level, the WHEN position the string predicates' predicate-level
    /// rhs and a full expression for `=~`).
    pub(super) fn parse_in_or_string_match_suffix(
        &mut self,
        left: Expr,
        start: Option<u32>,
        rhs: fn(&mut Self) -> ParseResult<Expr>,
    ) -> ParseResult<Suffix> {
        // The node is anchored at its operator token, where the reference
        // engine reports it (and stays unspanned when `start` is unknown).
        let start = start.map(|_| self.start_offset());
        let op = match self.peek_type() {
            TokenType::IN => {
                self.next_token();
                let list =
                    self.with_stack_charge(crate::stack_budget::COMPARISON_RHS_WEIGHT, rhs)?;
                return Ok(Suffix::Parsed(self.node_from(
                    ExprKind::In(Box::new(InExpr { expr: left, list })),
                    start,
                )));
            }
            TokenType::RegexMatch => {
                // `=~`'s one grammar home: this production owns the
                // advanced comparison operators as a class — the chain
                // loop's simple-comparison table never lists the token —
                // so it fires as this one optional suffix, and the AST
                // stays the `Comparison` every `=~` consumer already
                // reads.
                self.next_token();
                let right =
                    self.with_stack_charge(crate::stack_budget::COMPARISON_RHS_WEIGHT, rhs)?;
                return Ok(Suffix::Parsed(self.node_from(
                    ExprKind::Comparison(Box::new(ComparisonExpr {
                        left,
                        op: REGEX_MATCH,
                        right,
                    })),
                    start,
                )));
            }
            TokenType::STARTS => STARTS_WITH,
            TokenType::ENDS => ENDS_WITH,
            TokenType::CONTAINS => CONTAINS,
            _ => return Ok(Suffix::Unmatched(left)),
        };
        if self.next_token().ty != TokenType::CONTAINS {
            self.expect(TokenType::WITH)?;
        }
        let right = self.with_stack_charge(crate::stack_budget::COMPARISON_RHS_WEIGHT, rhs)?;
        Ok(Suffix::Parsed(self.node_from(
            ExprKind::StringMatch(Box::new(StringMatchExpr { left, op, right })),
            start,
        )))
    }

    /// The operand-level comparison-suffix grammar the general
    /// comparison grammar and the simple-CASE `WHEN` operand share: the
    /// advanced comparison operators first
    /// ([`Self::parse_in_or_string_match_suffix`]), then — only when
    /// none of them fired, the two token sets being disjoint — the
    /// IS-suffix ([`Self::parse_is_suffix`]), the bare type predicate,
    /// the colon label predicate. At most one of all these forms fires;
    /// an [`Suffix::Unmatched`] hands the operand back for the caller's
    /// next try (the general grammar's bare operand, the WHEN position's
    /// plain value). `rhs` is the advanced operators' right-operand
    /// grammar and `policy` how a bare label after `IS [NOT]` is read —
    /// the two caller positions differ exactly there.
    pub(super) fn parse_advanced_comparison_suffix(
        &mut self,
        left: Expr,
        start: Option<u32>,
        rhs: fn(&mut Self) -> ParseResult<Expr>,
        policy: IsLabelPolicy,
    ) -> ParseResult<Suffix> {
        let left = match self.parse_in_or_string_match_suffix(left, start, rhs)? {
            Suffix::Parsed(predicate) => return Ok(Suffix::Parsed(predicate)),
            Suffix::Unmatched(operand) => operand,
        };
        // Anchored at the operator token (the `IS`, `::` or `:`).
        let start = start.map(|_| self.start_offset());

        let expr = match self.peek_type() {
            TokenType::IS => {
                self.next_token();
                let negated = if self.peek_type() == TokenType::NOT {
                    self.next_token();
                    true
                } else {
                    false
                };

                self.parse_is_suffix(left, start, negated, policy)?
            }
            TokenType::DoubleColon => {
                // x :: <value type>  (CIP-87 bare shorthand for IS ::)
                self.next_token();
                let type_expr = self.parse_value_type()?;
                self.node_from(
                    ExprKind::IsType(Box::new(IsTypeExpr {
                        expr: left,
                        type_expr,
                        negated: false,
                    })),
                    start,
                )
            }
            TokenType::Colon => {
                // x:<label-expr>  (CIP-14, colon spelling of the label
                // predicate, interchangeable with `IS <label-expr>`).
                // CIP-190 moves this from `<postfix operator>` (tighter than
                // `+`) to here, `<advanced comparison predicate part 2>`
                // (looser than `+`): `[1,'abc',3] + n:A` now parses as
                // `([1,'abc',3] + n):A`, not `[1,'abc',3] + (n:A)`
                // (label-expression-precedence.feature [1]/[3]). Unlike the
                // pre-CIP-190 postfix version, `left` here is a whole
                // `<add or subtract expression>`, not necessarily a bare
                // variable -- but that's fine: SET/REMOVE's own `n:Label`
                // grammar is parsed by its own bespoke logic before ever
                // reaching general expression parsing, and
                // `parse_general_property_target` (SET's complex-target
                // fallback) calls `parse_postfix` directly, which no longer
                // handles `:` at all, so there's still no conflict.
                let label_expr = self.parse_label_spec(true)?.expr;
                self.node_from(
                    ExprKind::HasLabel(Box::new(HasLabelExpr {
                        expr: left,
                        label_expr,
                        negated: false,
                        strict: false,
                    })),
                    start,
                )
            }
            _ => return Ok(Suffix::Unmatched(left)),
        };
        Ok(Suffix::Parsed(expr))
    }
}
