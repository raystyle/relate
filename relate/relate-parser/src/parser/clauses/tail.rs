use super::*;

/// Which page stage a paging introducer starts (CIP-168).
#[derive(Clone, Copy)]
pub(in crate::parser) enum PageStageStart {
    OrderBy,
    Skip,
    Limit,
}

impl<'a> Parser<'a> {
    /// `USE <graph-expr>` (CIP-141 feature-interaction scenarios). `USE`
    /// is not a reserved keyword -- recognized by spelling at clause
    /// position, same technique as `SHOW`.
    pub(in crate::parser) fn parse_use(&mut self) -> ParseResult<UseClause> {
        self.next_token(); // consume USE
        let graph_expr = self.parse_expression()?;
        Ok(UseClause { graph_expr })
    }

    /// `LET <var> = <expr> ("," <var> = <expr>)*` (CIP-206) -- sugar for
    /// `WITH *, <expr> AS <var>, ...`, desugared directly into a
    /// `WithClause` (tagged `WithOrigin::Let`) so it reuses the engine's
    /// existing WITH execution and scope-analysis machinery; the extra
    /// restrictions LET has that plain `WITH *` doesn't (no shadowing, no
    /// sibling/forward/self reference, no aggregation) are enforced on the
    /// lowered IR by `relate-planner`'s binding pass (the
    /// `VariableAlreadyBound`/`InvalidAggregation` checks there), keyed on
    /// that tag.
    pub(in crate::parser) fn parse_let(&mut self) -> ParseResult<Clause> {
        self.next_token(); // consume LET
        let mut items = vec![ReturnItem {
            expr: Expr::unspanned(ExprKind::Star),
            alias: None,
            alias_span: SourceSpan::default(),
            all: true,
            source_text: None,
        }];
        loop {
            // LET's grammar has no modifier position after the keyword
            // (unlike `WITH DISTINCT`/`RETURN ... AS`), so accepting any
            // word-shaped token -- including normally-reserved ones like
            // DISTINCT/AS -- as the binding variable is unambiguous.
            // CIP-206 relies on exactly this (`LET DISTINCT = 1`,
            // `LET AS = 1` are both valid).
            let name_at = self.start_offset();
            let name = self.parse_schema_name("a variable name after LET")?;
            let name_span = self.span_from(name_at);
            self.expect(TokenType::Equals)?;
            let expr = self.parse_expression()?;
            items.push(ReturnItem {
                expr,
                alias: Some(name),
                alias_span: SourceSpan(name_span),
                all: false,
                source_text: None,
            });
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        Ok(Clause::With(Spanned::synthetic(WithClause {
            group_by: None,
            distinct: false,
            items,
            order_by: Vec::new(),
            skip: None,
            limit: None,
            where_expr: None,
            origin: WithOrigin::Let,
        })))
    }

    /// `FILTER [WHERE] <search condition>` (CIP-203) -- sugar for `WITH *
    /// WHERE <search condition>`, desugared directly into a `WithClause`
    /// (tagged `WithOrigin::Filter`) for the same reason `LET` is: reuse
    /// WITH's execution/scope machinery, with the extra Boolean-declared-
    /// type check (Rule 3) enforced on the lowered IR by
    /// `relate-planner`'s predicate binding (`check_pred`: a statically
    /// non-Boolean search condition is `InvalidArgumentType`). `FILTER` is a
    /// non-reserved word -- recognized by spelling at clause position,
    /// same technique as `LET`/`FINISH`/`SHOW`/`USE`. A bare `WHERE` with
    /// no `FILTER` keyword (NE1) is already rejected: `WHERE` has no
    /// clause-start dispatch of its own.
    pub(in crate::parser) fn parse_filter(&mut self) -> ParseResult<Clause> {
        self.next_token(); // consume FILTER
        if self.peek_type() == TokenType::WHERE {
            self.next_token();
        }
        let where_expr = self.parse_expression()?;
        Ok(Clause::With(Spanned::synthetic(WithClause {
            group_by: None,
            distinct: false,
            items: vec![ReturnItem {
                expr: Expr::unspanned(ExprKind::Star),
                alias: None,
                alias_span: SourceSpan::default(),
                all: true,
                source_text: None,
            }],
            order_by: Vec::new(),
            skip: None,
            limit: None,
            where_expr: Some(where_expr),
            origin: WithOrigin::Filter,
        })))
    }

    /// CIP-168: `OFFSET` is a synonym for `SKIP`, usable everywhere SKIP
    /// is (standalone paging clause, WITH, RETURN, YIELD). Not a reserved
    /// keyword -- recognized by spelling, same technique as `SHOW`/`USE`,
    /// so existing uses like the property access `d.offset` (TCK
    /// Temporal5) keep working.
    pub(in crate::parser) fn peek_is_offset(&self) -> bool {
        self.peek_is_ident("offset")
    }

    /// The paging-offset word: `SKIP` or its `OFFSET` synonym (CIP-168).
    pub(in crate::parser) fn peek_is_skip_or_offset(&self) -> bool {
        self.peek_type() == TokenType::SKIP || self.peek_is_offset()
    }

    /// An optional `<introducer> <expression>` slot: when `present` (the
    /// caller's own peek of the introducer token), consumes the introducer
    /// and parses the expression. The one primitive behind the fixed-order
    /// `SKIP`/`LIMIT` slots and the SEARCH offset.
    pub(in crate::parser) fn parse_optional_keyword_expr(
        &mut self,
        present: bool,
    ) -> ParseResult<Option<Expr>> {
        if !present {
            return Ok(None);
        }
        self.next_token();
        Ok(Some(self.parse_expression()?))
    }

    /// The `ORDER BY`/`SKIP`/`LIMIT` paging sub-grammar: loops consuming
    /// one stage per iteration until none of the three introducer tokens
    /// are next, so `LIMIT 3 OFFSET 1` and `ORDER BY x SKIP 1 LIMIT 2`
    /// both parse fully, in any combination and (per Neo4j's observed
    /// behavior, not the CIP's own fixed grammar order -- see `PageStage`)
    /// any order. Shared by the standalone paging clause (CIP-168,
    /// `parse_standalone_order_by_page`) and the SHOW family's YIELD
    /// paging (CIP-46/CIP-74) -- the one place
    /// the SKIP/OFFSET policy is decided: OFFSET is accepted everywhere
    /// SKIP is (`peek_is_skip_or_offset`, CIP-168), including inside SHOW paging.
    pub(in crate::parser) fn parse_page_stages(&mut self) -> ParseResult<Vec<PageStage>> {
        let mut stages = Vec::new();
        while let Some(start) = self.peek_page_stage_start() {
            self.next_token();
            stages.push(match start {
                PageStageStart::OrderBy => {
                    self.expect(TokenType::BY)?;
                    PageStage::OrderBy(self.parse_order_by()?)
                }
                PageStageStart::Skip => PageStage::Skip(self.parse_expression()?),
                PageStageStart::Limit => PageStage::Limit(self.parse_expression()?),
            });
        }
        Ok(stages)
    }

    /// The page stage the next token introduces (`ORDER BY`, `SKIP`/`OFFSET`,
    /// `LIMIT`): the one classifier of paging introducers, read by
    /// `parse_page_stages`, the standalone-paging clause dispatch and the
    /// annotation placement check. `parse_order_page` is the fixed-order
    /// WITH/RETURN tail and matches the same tokens by position.
    pub(in crate::parser) fn peek_page_stage_start(&self) -> Option<PageStageStart> {
        if self.peek_type() == TokenType::ORDER {
            Some(PageStageStart::OrderBy)
        } else if self.peek_is_skip_or_offset() {
            Some(PageStageStart::Skip)
        } else if self.peek_type() == TokenType::LIMIT {
            Some(PageStageStart::Limit)
        } else {
            None
        }
    }

    /// CIP-168: a standalone `<order by and page statement>` at clause
    /// start -- `ORDER BY ...`, `SKIP|OFFSET ...`, or `LIMIT ...`; the
    /// stages themselves are `parse_page_stages`.
    pub(in crate::parser) fn parse_standalone_order_by_page(&mut self) -> ParseResult<Clause> {
        let stages = self.parse_page_stages()?;
        Ok(Clause::StandaloneOrderBy(Spanned::synthetic(
            StandaloneOrderByClause { stages },
        )))
    }

    /// `FINISH` (CIP-140) -- a terminal clause. `FINISH` is not a reserved
    /// keyword, recognized by spelling at clause position like `SHOW`.
    pub(in crate::parser) fn parse_finish(&mut self) -> ParseResult<Clause> {
        self.next_token(); // consume FINISH
        Ok(Clause::Finish(Spanned::synthetic(())))
    }

    // ---- Return items / Order by ----

    pub(in crate::parser) fn parse_return_items(&mut self) -> ParseResult<Vec<ReturnItem>> {
        let mut items = Vec::new();
        loop {
            if self.peek_type() == TokenType::Star {
                let start = self.start_offset();
                self.next_token();
                items.push(ReturnItem {
                    expr: self.node(ExprKind::Star, start),
                    alias: None,
                    alias_span: SourceSpan::default(),
                    all: true,
                    source_text: None,
                });
                // CIP-101/CIP-118 usage: `WITH *, expr AS x` / `RETURN *,
                // expr` -- the star may be followed by further projection
                // items, not just terminate the list.
                if self.peek_type() != TokenType::Comma {
                    return Ok(items);
                }
                self.next_token();
                continue;
            }

            let start_pos = self.save_pos();
            let expr = self.parse_expression()?;
            let end_pos = self.save_pos();

            // Extract source text
            let source_text = self.extract_source_text(start_pos, end_pos);

            let mut alias_span = SourceSpan::default();
            let alias = if self.peek_type() == TokenType::AS {
                self.next_token();
                let alias_at = self.start_offset();
                // `RETURN 1 AS as` and `RETURN 1 AS union` included.
                let alias = self.parse_alias_after_as()?;
                alias_span = SourceSpan(self.span_from(alias_at));
                Some(alias)
            } else {
                None
            };

            items.push(ReturnItem {
                expr,
                alias,
                alias_span,
                all: false,
                source_text,
            });

            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        Ok(items)
    }

    pub(in crate::parser) fn extract_source_text(
        &self,
        start_pos: usize,
        end_pos: usize,
    ) -> Option<String> {
        if start_pos >= self.tokens.len() || end_pos == 0 {
            return None;
        }
        let start_tok = &self.tokens[start_pos];
        let start_offset = self.token_byte_offset(start_tok)?;

        let end_offset = if end_pos < self.tokens.len() && self.tokens[end_pos].ty != TokenType::EOF
        {
            self.token_byte_offset(&self.tokens[end_pos])
        } else {
            // Expression runs to end of input: the EOF token's position never
            // matches a source character, and token literals exclude quote
            // characters, so the only reliable end is the source length.
            Some(self.source.len())
        };

        match end_offset {
            Some(end) if end > start_offset => {
                Some(self.source[start_offset..end].trim().to_string())
            }
            _ => None,
        }
    }

    pub(in crate::parser) fn token_byte_offset(&self, tok: &Token) -> Option<usize> {
        tok.source_start(self.source.len())
    }

    pub(in crate::parser) fn parse_order_by(&mut self) -> ParseResult<Vec<OrderByItem>> {
        let mut items = Vec::new();
        loop {
            let item_at = self.start_offset();
            let expr = self.parse_expression()?;
            let descending = match self.peek_type() {
                TokenType::DESC => {
                    self.next_token();
                    true
                }
                TokenType::ASC => {
                    self.next_token();
                    false
                }
                _ => false,
            };
            items.push(OrderByItem {
                span: SourceSpan(self.span_from(item_at)),
                expr,
                descending,
            });
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        Ok(items)
    }
}
