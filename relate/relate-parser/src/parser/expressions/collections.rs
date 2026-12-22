//! List, map, comprehension and `reduce` expressions.

use super::super::comprehension_where::ComprehensionWhereContext;
use super::super::{BracketSet, MapKeyGrammar};
use super::*;

/// `parse_reduce_head`'s result: the `( acc = init, var IN list | expr`
/// head shared by `reduce` and `allReduce`.
struct ReduceHead {
    accumulator: SmallName,
    init_expr: Expr,
    variable: SmallName,
    list_expr: Expr,
    expression: Expr,
}

impl<'a> Parser<'a> {
    pub(in crate::parser) fn parse_list_literal(&mut self) -> ParseResult<Expr> {
        let start = self.start_offset();
        self.next_token(); // consume [
                           // The opener's token index — the comprehension-WHERE context's
                           // scan span for the list and pattern comprehension forms this
                           // bracket may turn out to open.
        let opener = self.pos - 1;

        if self.peek_type() == TokenType::RightBracket {
            self.next_token();
            return Ok(self.node(ExprKind::List(Vec::new()), start));
        }

        let first = self.peek().clone();
        // A list/pattern comprehension's own loop/path variable is a
        // symbolic name (ADR-0191), so any keyword spelling works unquoted
        // too. This resolves `[true IN [1]]` in favour of the comprehension
        // (it returns `[1]`, matching Neo4j), not a one-element list
        // literal holding a boolean `IN` expression.
        if first.ty.is_schema_name() {
            let first_pos = self.save_pos();
            self.next_token(); // consume identifier
            if self.peek_type() == TokenType::IN {
                // List comprehension
                let variable = SmallName::from_name(&first.literal);
                self.next_token(); // consume IN
                let list_expr = self.parse_expression()?;

                // A comma can never appear inside a comprehension, so
                // `[true IN [true], false]` is a *list literal* whose first
                // element is a boolean `IN` expression -- Neo4j prefers the
                // literal reading there. Restore and parse it as a literal
                // below instead of failing on the `,`.
                if self.peek_type() == TokenType::Comma {
                    self.restore_pos(first_pos);
                } else {
                    // A list comprehension may omit its map expression, so
                    // a trailing `]` does not disambiguate a `|`: the
                    // closer token names the form (the optionality is
                    // nothing any classification reads anymore).
                    let where_expr =
                        self.parse_optional_comprehension_where(ComprehensionWhereContext {
                            closer: TokenType::RightBracket,
                            opener,
                        })?;

                    let map_expr = if self.peek_type() == TokenType::Pipe {
                        self.next_token();
                        Some(self.parse_expression()?)
                    } else {
                        None
                    };

                    self.expect(TokenType::RightBracket)?;
                    return Ok(self.node(
                        ExprKind::ListComprehension(Box::new(ListComprehensionExpr {
                            variable,
                            list_expr,
                            where_expr,
                            map_expr,
                        })),
                        start,
                    ));
                }
            } else {
                // Pattern comprehension with path variable: [p = (n)-->() | expr].
                // ADR-0191: a keyword spelling is a path variable too (`[MATCH =
                // (n)-->() | n]`). The pattern-comprehension reading only applies
                // when a pattern path really follows the `=` -- decided by
                // speculatively running the real `parse_pattern_path` reader and
                // keeping the reading only when a `|` or `WHERE` follows the
                // pattern (`pattern_comprehension_follows_equals`); otherwise the
                // list-literal reading wins, so `[true = x]`, `[null = x]`,
                // `[true = (1 = 1)]` and `[x = 1]` stay list literals (matching
                // Neo4j, where a pattern never follows a literal).
                if self.peek_type() == TokenType::Equals
                    && self.pattern_comprehension_follows_equals()?
                {
                    let path_var = SmallName::from_name(&first.literal);
                    self.next_token(); // consume =
                    return self.with_stack_charge(
                        crate::stack_budget::PATTERN_COMPREHENSION_WEIGHT,
                        |p| p.parse_pattern_comprehension_body(Some(path_var), opener),
                    );
                }

                // Not a list comprehension, backup and parse as regular list
                self.backup();
            }
        }

        // Pattern comprehension without path variable: [(n)-->() | expr]
        if first.ty == TokenType::LeftParen {
            // Use lookahead to check if this looks like a pattern comprehension.
            // A pattern comprehension starts with a node pattern (a) followed by a relationship.
            if self.node_pattern_precedes_relationship()? {
                return self
                    .with_stack_charge(crate::stack_budget::PATTERN_COMPREHENSION_WEIGHT, |p| {
                        p.parse_pattern_comprehension_body(None, opener)
                    });
            }
        }

        // Regular list literal
        let mut elements = Vec::new();
        loop {
            elements.push(self.parse_expression()?);
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        self.expect(TokenType::RightBracket)?;
        Ok(self.node(ExprKind::List(elements), start))
    }

    /// Speculative gate for the `=` of a would-be pattern comprehension
    /// (`[pathVar = <pattern> | expr]`, ADR-0191): true when the tokens
    /// after the `=` (the current token must be that `=`) parse as a
    /// complete pattern path through the real `parse_pattern_path` reader
    /// AND the token after the pattern is `|` or `WHERE` (the
    /// comprehension's own grammar). Because the gate runs the real reader,
    /// everything `parse_pattern_path` accepts is recognized here -- label
    /// expressions and GPM forms (`(n:A|B)-->()`, `(IS A&B)-->()`), bare
    /// node or juxtaposed bodies (`(n)`, `(a)(b)`), parenthesized subpaths
    /// (`((q = (a)-->(b)))`) and the `shortestPath(...)` wrapper alike.
    /// The gate answers only "a pattern follows the `=`", so it stays on
    /// the general grammar: a juxtaposed body still commits to the
    /// comprehension reading, where the committing parse
    /// (`parse_pattern_comprehension_path`) applies the comprehension
    /// body's own grammar and rejects the juxtaposed pair at the second
    /// element's `(`.
    ///
    /// The probe is invisible when it does not commit: the token position
    /// and every clause-level side-effect flag the parse can set (the
    /// label-mixing and quantifier-form accumulators) are restored before
    /// returning, so a negative verdict leaves the list-literal reading to
    /// run exactly as if the probe never happened. A positive verdict's
    /// tokens are re-entered by the caller's committing parse
    /// (`parse_pattern_comprehension_body`), which re-applies those side
    /// effects — directly, or through the tree cache's take where the
    /// probe's node-pattern trees serve the commit.
    ///
    /// The verdict is memoized per `=` token position through
    /// [`Parser::probe_verdict`] (the `(position, gate)` memo the
    /// speculation kit owns): it depends only on that position, and
    /// without the memo a nested
    /// `[v = (n {p: ...}) | ...]` shape re-probes the whole nested term at
    /// every level -- 2^k parse cost on a sub-KB query (LABS-183).
    pub(super) fn pattern_comprehension_follows_equals(&mut self) -> ParseResult<bool> {
        debug_assert_eq!(self.peek_type(), TokenType::Equals);
        self.probe_verdict(ProbeGate::EqualsComprehension, self.pos, |parser| {
            parser.next_token(); // consume =
            parser
                .parse_pattern_path()
                .map(|_| matches!(parser.peek_type(), TokenType::Pipe | TokenType::WHERE))
        })
    }

    /// Lookahead from a `(` without consuming tokens: true when the tokens at
    /// the current position form a node pattern followed by `-` or `<-` and
    /// then a token that continues a relationship (`[`, `-`, `->`). That
    /// relationship start is what tells a pattern (a pattern comprehension
    /// after `[`, a pattern predicate such as `WHERE (n)-->()`) apart from a
    /// bracketed or parenthesized expression — including one followed by a
    /// subtraction (`(x) - 3`, `(x) - (3)`).
    ///
    /// The probe runs the real reader — `parse_node_pattern` under the
    /// one [`Parser::probe`] save/restore policy, its verdict memoized
    /// through [`Parser::probe_verdict`] (LABS-183's shape: a node
    /// pattern's inline WHERE or property map can itself hold a pattern
    /// predicate, so probe-plus-commit doubles the work per nesting
    /// level without the memo) — and checks the relationship start after it, so the
    /// node-pattern forms recognized here are the reader's by
    /// construction. A hand-rolled token mirror of the same extent
    /// drifted twice (the inline-WHERE scan, then the label grammar —
    /// the LABS-1603 discrepancy), and each reader-accepted form it
    /// missed (`$param` whole-map shorthand, `IS`-introduced label
    /// specs) re-opened the MATCH-vs-predicate dialect split.
    pub(in crate::parser) fn node_pattern_precedes_relationship(&mut self) -> ParseResult<bool> {
        debug_assert_eq!(self.peek_type(), TokenType::LeftParen);
        self.probe_verdict(ProbeGate::LeftParenNodePattern, self.pos, |parser| {
            parser.parse_node_pattern().map(|_| {
                parser.peek_type().is_relationship_start()
                    && parser.peek_at(1).ty.continues_relationship_head()
            })
        })
    }

    /// Lookahead from the argument-start position without consuming tokens:
    /// true when a `|` appears at the argument's own paren depth before the
    /// paren that closes the current argument list. That pipe is the tail of
    /// the agent form `any((a)-[:R]->(b) | pred)` (LABS-201) -- a
    /// comprehension's map-expression separator misplaced outside any
    /// `[...]`, where no valid parse ever has one.
    pub(super) fn pipe_before_closing_paren(&self) -> bool {
        self.top_level_token_before_matching_close(TokenType::Pipe, BracketSet::Parens)
    }

    pub(in crate::parser) fn parse_pattern_comprehension_body(
        &mut self,
        path_var: Option<SmallName>,
        opener: usize,
    ) -> ParseResult<Expr> {
        // A pattern comprehension's inner pattern is its own pattern
        // context for the clause-local group: its label facts never
        // reach the enclosing clause's INSERT rejections, and its
        // quantifier forms accumulate into the clause's
        // comprehension-scoped flags instead of combining with the
        // clause's own forms (a legacy `[:R*1..2]` inside a
        // comprehension nested in a quantified path pattern's WHERE is
        // legal -- Neo4j QuantifiedPathPatternAcceptance -- while two
        // comprehensions' forms still combine with each other through
        // the shared accumulators). See
        // `ClauseLocalState::fold_pattern_context` (via
        // `with_pattern_comprehension_body`).
        // The comprehension starts at its opening `[`.
        let start = self.tokens[opener].offset;
        let pattern =
            self.with_pattern_comprehension_body(Self::parse_pattern_comprehension_path)?;

        // A pattern comprehension always needs `| <map>`, so a `]` right
        // after the scanned label chain proves `|` was the separator.
        let where_expr = self.parse_optional_comprehension_where(ComprehensionWhereContext {
            // The pattern form's closer; its map expression is required,
            // which no classification reads anymore — same yield as the
            // list form's single pipe.
            closer: TokenType::RightBracket,
            opener,
        })?;

        self.expect(TokenType::Pipe)?;
        let map_expr = self.parse_expression()?;
        self.expect(TokenType::RightBracket)?;

        Ok(self.node(
            ExprKind::PatternComprehension(Box::new(PatternComprehensionExpr {
                path_variable: path_var,
                pattern,
                where_expr,
                map_expr,
            })),
            start,
        ))
    }

    /// Parses an expression that sits inside a comprehension whose
    /// trailing `|` may be that comprehension's own separator rather than
    /// an expression continuation — entered through
    /// [`Parser::with_comprehension_where`] with the comprehension form's
    /// [`ComprehensionWhereContext`], so a `|` that can't validly continue a
    /// label-expression disjunction or a `<value type>` union is left for
    /// the comprehension's own map-separator grammar instead of being
    /// consumed as part of the expression. The direct site is the CIP-272
    /// map form's `IN` source expression, which must stop at the same
    /// `|`; the `WHERE`-part expression of all three comprehension forms
    /// arrives through the optional-WHERE entry below.
    pub(in crate::parser) fn parse_comprehension_where_expr(
        &mut self,
        context: ComprehensionWhereContext,
    ) -> ParseResult<Expr> {
        self.with_comprehension_where(Some(context), Self::parse_expression)
    }

    /// The optional `WHERE` entry of a comprehension body: consumes the
    /// `WHERE` when present and parses its expression inside the
    /// comprehension-WHERE context through
    /// [`Parser::parse_comprehension_where_expr`] — the one spelling the
    /// list, pattern and CIP-272 map forms' optional WHERE share.
    pub(in crate::parser) fn parse_optional_comprehension_where(
        &mut self,
        context: ComprehensionWhereContext,
    ) -> ParseResult<Option<Expr>> {
        if self.peek_type() != TokenType::WHERE {
            return Ok(None);
        }
        self.next_token();
        self.parse_comprehension_where_expr(context).map(Some)
    }

    /// CIP-272 map comprehension, attempted from the `{` of a primary
    /// expression. Returns `None` (position restored) when the tokens do
    /// not form one, so the caller falls back to the map-literal parse —
    /// the signature states the whole contract: either a comprehension or
    /// the caller re-parses the tokens as a map literal, never an error.
    /// Shapes: `{ident IN <src> [WHERE p] | <key> : <value>}` (list source)
    /// and `{ident : ident IN <src> [WHERE p] | <key> : <value>}` (map
    /// source, distinguished by the second ident before `IN`).
    pub(in crate::parser) fn try_parse_map_comprehension(&mut self) -> Option<Expr> {
        let start = self.save_pos();
        self.next_token(); // consume '{'

        let first = self.peek().clone();
        // The binding variable(s) are symbolic names, so any keyword
        // spelling works unquoted too (ADR-0191).
        if !first.ty.is_schema_name() {
            self.restore_pos(start);
            return None;
        }
        self.next_token(); // consume the binding identifier

        // List source: {item IN ...}
        if self.peek_type() == TokenType::IN {
            self.next_token();
            return self.finish_map_comprehension(
                start,
                None,
                SmallName::from_name(&first.literal),
            );
        }

        // Map source: {k : v IN ...}
        if self.peek_type() == TokenType::Colon {
            self.next_token();
            let second = self.peek().clone();
            if second.ty.is_schema_name() {
                self.next_token();
                if self.peek_type() == TokenType::IN {
                    self.next_token();
                    return self.finish_map_comprehension(
                        start,
                        Some(SmallName::from_name(&first.literal)),
                        SmallName::from_name(&second.literal),
                    );
                }
            }
        }

        self.restore_pos(start);
        None
    }

    /// True when a `|` at the current brace nesting depth appears before the
    /// `}` that closes the comprehension `{`. Called with the current token
    /// immediately after the `IN` of a map comprehension (both CIP-272
    /// shapes), so `false` means no token run inside this brace can be the
    /// projection separator and the speculation is pointless. All bracket
    /// kinds nest (unlike the paren-only scans): the source expression
    /// inside the brace can itself contain brackets and parens.
    pub(in crate::parser) fn has_pipe_before_matching_brace(&self) -> bool {
        self.top_level_token_before_matching_close(TokenType::Pipe, BracketSet::AllBrackets)
    }

    /// Shared tail of both CIP-272 shapes: the binding variable(s) and `IN`
    /// are consumed; fail fast on the separator scan, then run the whole
    /// speculative body (source, WHERE, `| key : value` projection,
    /// closing brace) through [`Parser::map_comprehension_tail`]. Every
    /// failure — the scan's or the tail's — falls through to the single
    /// rewind at the end: the position returns to `start` and the
    /// map-literal fallback re-parses the same tokens (reporting its own
    /// error for genuinely malformed input), so this function, like its
    /// caller, never errors. Only the position rewinds: the side-effect
    /// flags a failed speculation noted survive, today's semantics,
    /// preserved by the one rewind this owns.
    pub(in crate::parser) fn finish_map_comprehension(
        &mut self,
        start: usize,
        key_var: Option<SmallName>,
        value_var: SmallName,
    ) -> Option<Expr> {
        // Fail fast before the speculative parse below. The whole shape hinges on
        // a top-level `|` separating the source from the projection; when no such
        // token exists the speculative parse can only rewind and let the
        // map-literal fallback re-parse the same tokens, doubling the work per
        // nesting level for input such as `{a: b IN {a: b IN { ... }}}` -- i.e.
        // exponential parse time on untrusted input. One brace-depth-aware scan
        // rejects that shape up front, in O(tokens); a genuine comprehension
        // scans once and then parses once, exactly as before. A brace that does
        // carry a top-level `|` still takes the speculative path: the scan cannot
        // tell a well-formed projection from one with a malformed tail.
        if self.has_pipe_before_matching_brace() {
            #[cfg(test)]
            SPECULATIVE_COMPREHENSION_PARSES.with(|c| c.set(c.get() + 1));
            // The saved start is the brace's own index (it was saved
            // before the `{` was consumed) — the comprehension-WHERE
            // context's scan span begins exactly there.
            if let Ok(comprehension) = self.map_comprehension_tail(key_var, value_var, start) {
                // `start` is the opening `{`'s token index.
                let brace = self.tokens[start].offset;
                return Some(self.node(ExprKind::MapComprehension(Box::new(comprehension)), brace));
            }
        }
        // The one rewind: every failure above falls through to here.
        self.restore_pos(start);
        None
    }

    /// The speculative body of a CIP-272 map comprehension, entered with
    /// the binding variable(s) and `IN` consumed and a top-level `|`
    /// known to exist before the closing brace: the source expression,
    /// the optional WHERE, the `| key : value` projection and the
    /// closing brace, spelled through the parser's canonical helpers.
    /// Every failure — a sub-parse error or an `expect` mismatch —
    /// propagates as `Err`; the caller's single rewind folds all of
    /// them, so this tail owns no rewind of its own.
    fn map_comprehension_tail(
        &mut self,
        key_var: Option<SmallName>,
        value_var: SmallName,
        opener: usize,
    ) -> ParseResult<MapComprehensionExpr> {
        // The source expression must stop at the comprehension's `|`: the
        // comprehension-WHERE context parse refuses an ambiguous trailing
        // pipe, so `{k : v IN m | k : v}` does not try to read `m | k` as
        // a label disjunction. Both the source and the WHERE pass the
        // inner-bracket-only proof: the map form's closer is `}`, so
        // every `]` inside it belongs to an inner bracket.
        let context = ComprehensionWhereContext {
            // The map form's closer: every `]` inside it belongs to an
            // inner bracket.
            closer: TokenType::RightBrace,
            opener,
        };
        let source_expr = self.parse_comprehension_where_expr(context)?;

        let where_expr = self.parse_optional_comprehension_where(context)?;

        self.expect(TokenType::Pipe)?;

        // The key expression is parsed at the arithmetic level
        // (`<arithmetic value expression>` in the CIP-272 grammar): a full
        // expression would swallow the `:` as the CIP-14 label predicate
        // (`'k': i` = HasLabel), which is exactly the ambiguity the CIP
        // resolves by restricting the key grammar.
        let key_expr = self.parse_add_sub()?;
        self.expect(TokenType::Colon)?;
        let value_expr = self.parse_expression()?;
        self.expect(TokenType::RightBrace)?;

        Ok(MapComprehensionExpr {
            key_var,
            value_var,
            source_expr,
            where_expr,
            key_expr,
            value_expr,
        })
    }

    /// Parses a `{...}` map literal's pairs (the current token must be
    /// `{`), the one body shared by the map-literal expression, pattern
    /// property maps, and schema-DDL `OPTIONS` maps. `key_grammar`
    /// selects which key forms this site accepts — the expression
    /// grammar takes name keys only, the other two keep the wider
    /// string-key reading (see [`MapKeyGrammar`]).
    pub(in crate::parser) fn parse_map_literal(
        &mut self,
        key_grammar: MapKeyGrammar,
    ) -> ParseResult<Vec<MapPair>> {
        self.expect(TokenType::LeftBrace)?;
        let mut pairs = Vec::new();
        if self.peek_type() == TokenType::RightBrace {
            self.next_token();
            return Ok(pairs);
        }
        loop {
            let key_tok = self.next_token();
            // ADR-0191 point 5: an unquoted keyword is a map key too
            // (`{match: 1}`), so this reads through `is_schema_name()` --
            // the same predicate ADR-0169 uses for label/type names.
            // Under `MapKeyGrammar::Name` a quoted string-literal key
            // (`{'a': 1}`) joins the same rejection.
            if !key_grammar.accepts(key_tok.ty) {
                // A digit-leading key (`{1B2c3e67: 1}`) lexes as an
                // `InvalidNumberLiteral` error token, but in *map-key* position
                // the openCypher TCK classifies every invalid key as the generic
                // `UnexpectedSyntax` detail (Literals8 [19]–[27], SyntaxError
                // class), not `InvalidNumberLiteral`. Override the propagated
                // token detail with `UnexpectedSyntax` here; the same malformed
                // token in *expression* position (`RETURN 1B2c3e67`) keeps its
                // `InvalidNumberLiteral` detail because it never reaches this
                // key-parsing path.
                return Err(self
                    .error_at_token(
                        &key_tok,
                        format!("{}, got {:?}", key_grammar.expected(), key_tok.literal),
                    )
                    .with_detail("UnexpectedSyntax"));
            }
            self.expect(TokenType::Colon)?;
            let val = self.parse_expression()?;
            pairs.push(MapPair {
                key: SmallName::from_name(&key_tok.literal),
                value: val,
            });
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        self.expect(TokenType::RightBrace)?;
        Ok(pairs)
    }

    /// Parses a `<map projection>` filler (the current token must be `{`):
    /// `{ .*, .prop, variable, key: expr, ... }`.
    pub(in crate::parser) fn parse_map_projection_items(
        &mut self,
    ) -> ParseResult<Vec<MapProjectionItem>> {
        self.expect(TokenType::LeftBrace)?;
        let mut items = Vec::new();
        if self.peek_type() == TokenType::RightBrace {
            self.next_token();
            return Ok(items);
        }
        loop {
            if self.peek_type() == TokenType::Dot {
                self.next_token(); // consume .
                if self.peek_type() == TokenType::Star {
                    self.next_token();
                    items.push(MapProjectionItem::AllProperties);
                } else {
                    // ADR-0191 point 5: keywords are map-projection
                    // selectors too (`n{.match}`, `n{match}`).
                    let prop =
                        self.parse_schema_name("a property name after '.' in map projection")?;
                    items.push(MapProjectionItem::Property(prop));
                }
            } else {
                let name = self.parse_schema_name("a map projection item")?;
                if self.peek_type() == TokenType::Colon {
                    self.next_token();
                    let value = self.parse_expression()?;
                    items.push(MapProjectionItem::KeyValue(name, value));
                } else {
                    items.push(MapProjectionItem::Variable(name));
                }
            }
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        self.expect(TokenType::RightBrace)?;
        Ok(items)
    }

    /// Called with `{` as the current token, immediately after a
    /// subquery-introducing keyword (`EXISTS`/`COUNT`/`COLLECT`). Returns
    /// true if the filler looks like a `<map projection>` (the keyword
    /// being used as an ordinary bound variable) rather than subquery
    /// content: a subquery's `{...}` must start with `(` (a bare pattern)
    /// or a clause keyword (MATCH/WITH/RETURN/...), neither of which a map
    /// projection filler (`.prop`, `.*`, a bare selector variable, or
    /// `key: expr`) can also start with, so one token of extra lookahead
    /// past that disambiguates with no backtracking (CIP-190
    /// near-ambiguities.feature [2]).
    ///
    /// ADR-0191 point 5: the item read through `is_schema_name()`, so a
    /// keyword spelling is a map-projection item too (`n {match: 1}`,
    /// `n {match}`, `n {.match}`). A subquery body starting with a clause
    /// keyword (`EXISTS { MATCH ... }`, `COUNT { DELETE n }`) still fails
    /// the two-token lookahead (`(`/an operand after the keyword, not
    /// `:`/`,`/`}`), so subquery classification is unchanged.
    pub(in crate::parser) fn peek_brace_is_map_projection(&self) -> bool {
        match self.peek_at(1).ty {
            TokenType::Dot => true,
            ty if ty.is_schema_name() => matches!(
                self.peek_at(2).ty,
                TokenType::Colon | TokenType::Comma | TokenType::RightBrace
            ),
            _ => false,
        }
    }

    /// Shared head of `reduce` and `allReduce`: parses
    /// `( acc = init, var IN list | expr` with the function-name token
    /// already consumed by the caller, leaving the cursor just after the
    /// per-element expression. `function_name` only shapes the error text;
    /// the two forms differ solely in their tail after `| expr`.
    fn parse_reduce_head(&mut self, function_name: &str) -> ParseResult<ReduceHead> {
        self.expect(TokenType::LeftParen)?;

        // The accumulator and loop variables are symbolic names, so any
        // keyword spelling works unquoted too (ADR-0191).
        let accumulator =
            self.parse_schema_name(&format!("accumulator variable in {function_name}()"))?;
        self.expect(TokenType::Equals)?;
        let init_expr = self.parse_expression()?;
        self.expect(TokenType::Comma)?;

        let variable = self.parse_schema_name(&format!("variable in {function_name}()"))?;
        self.expect(TokenType::IN)?;
        let list_expr = self.parse_expression()?;
        self.expect(TokenType::Pipe)?;
        let expression = self.parse_expression()?;

        Ok(ReduceHead {
            accumulator,
            init_expr,
            variable,
            list_expr,
            expression,
        })
    }

    pub(in crate::parser) fn parse_reduce_expr(&mut self) -> ParseResult<Expr> {
        let start = self.start_offset();
        self.next_token(); // consume REDUCE
        let ReduceHead {
            accumulator,
            init_expr,
            variable,
            list_expr,
            expression,
        } = self.parse_reduce_head("reduce")?;
        self.expect(TokenType::RightParen)?;

        Ok(self.node(
            ExprKind::Reduce(Box::new(ReduceExpr {
                accumulator,
                init_expr,
                variable,
                list_expr,
                expression,
            })),
            start,
        ))
    }

    pub(in crate::parser) fn parse_allreduce_expr(&mut self, start: u32) -> ParseResult<Expr> {
        // The 'allReduce' identifier token has already been consumed by the
        // caller, which passes its offset as `start`.
        let ReduceHead {
            accumulator,
            init_expr,
            variable,
            list_expr,
            expression,
        } = self.parse_reduce_head("allReduce")?;
        self.expect(TokenType::Comma)?;
        let predicate = self.parse_expression()?;
        self.expect(TokenType::RightParen)?;

        Ok(self.node(
            ExprKind::AllReduce(Box::new(AllReduceExpr {
                accumulator,
                init_expr,
                variable,
                list_expr,
                expression,
                predicate,
            })),
            start,
        ))
    }
}
