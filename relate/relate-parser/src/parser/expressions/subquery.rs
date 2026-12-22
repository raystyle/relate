//! `EXISTS`, `COUNT` and `COLLECT` subquery expressions and their column-shape checks.

use super::*;
use crate::error::conclusion_refusal_message;

impl<'a> Parser<'a> {
    /// Builds the one-clause `MATCH` `Statement` wrapping a subquery
    /// expression's bare-pattern form (`EXISTS { pattern [WHERE expr] }` /
    /// `COUNT { pattern [WHERE expr] }`), shared by `parse_exists_subquery`
    /// and `parse_count_subquery`.
    pub(super) fn bare_pattern_match_statement(
        pattern: Vec<Spanned<PatternPath>>,
        where_expr: Option<Expr>,
    ) -> Statement {
        Statement {
            clauses: vec![Clause::Match(Spanned::synthetic(MatchClause {
                optional: false,
                match_mode: MatchMode::default(),
                pattern,
                using_scan: Vec::new(),
                using_index: Vec::new(),
                using_join: Vec::new(),
                where_expr,
                search: None,
            }))],
            ..Statement::default()
        }
    }

    /// `EXISTS { ... }` subquery expression -- the two grammar forms (bare
    /// pattern, or a full statement of one-or-more clauses), mirrored by
    /// `parse_count_subquery` with row counting instead of the existence
    /// test. Kept out-of-line (not inlined into `parse_primary`) so its
    /// locals don't inflate that function's stack frame, which is on the
    /// hot recursive path for deeply nested expressions (e.g. TCK's 40-deep
    /// nested list literals). The `{` is the current token; the caller has
    /// already ruled out a map projection (`peek_brace_is_map_projection`).
    #[inline(never)]
    pub(in crate::parser) fn parse_exists_subquery(&mut self) -> ParseResult<Expr> {
        let start = self.prev_token_start();
        self.next_token(); // consume {
        self.exists_subquery_depth += 1;
        let result = self.with_subquery_body_isolated(Self::parse_exists_subquery_body);
        self.exists_subquery_depth -= 1;
        result.map(|expr| self.respan(expr, start))
    }

    /// True when the cursor inside `EXISTS { ... }` or `COUNT { ... }` begins
    /// a bare-pattern shorthand (`Pattern [WHERE expr]`) rather than a full
    /// query: a node or parenthesized subpath `(`, a named-path prefix
    /// `p = ...`, a path selector/mode prefix (`ALL`, `ANY`, `SHORTEST`,
    /// `WALK`, `TRAIL`, `ACYCLIC`, `SIMPLE`), or the `shortestPath(` /
    /// `allShortestPaths(` function form (which `validate_path_modes` then
    /// refuses with `InvalidShortestPathInSubquery`). None of these can begin
    /// a Cypher clause.
    fn peek_is_bare_pattern_start(&self) -> bool {
        self.peek_type() == TokenType::LeftParen
            || self.peek_named_path_prefix(0)
            || self.peek_is_path_prefix_start()
            || self.peek_is_shortest_path_function_start()
    }

    /// Parses the bare-pattern shorthand shared by `EXISTS { ... }` and
    /// `COUNT { ... }`: `Pattern [WHERE expr] }`, validated with the same
    /// path-mode battery as a `MATCH` clause under `PatternPosition::BareSubquery`.
    fn parse_bare_pattern_subquery_statement(&mut self) -> ParseResult<Statement> {
        let pattern = self.parse_pattern()?;
        self.validate_path_modes(
            &pattern,
            MatchMode::default(),
            false,
            crate::parser::clauses::PatternPosition::BareSubquery,
        )?;
        let where_expr = if self.peek_type() == TokenType::WHERE {
            self.next_token();
            Some(self.parse_expression()?)
        } else {
            None
        };
        self.expect(TokenType::RightBrace)?;
        Ok(Self::bare_pattern_match_statement(pattern, where_expr))
    }

    /// The body of [`Parser::parse_exists_subquery`] (the `{` consumed and
    /// the existence-probe depth already counted).
    fn parse_exists_subquery_body(&mut self) -> ParseResult<Expr> {
        if self.peek_is_bare_pattern_start() {
            let stmt = self.parse_bare_pattern_subquery_statement()?;
            return Ok(Expr::unspanned(ExprKind::ExistsSubquery(Box::new(
                ExistsSubqueryExpr { statement: stmt },
            ))));
        }
        let stmt = self.parse_statement_block()?;
        self.expect(TokenType::RightBrace)?;
        // Unlike COUNT, a distinct UNION inside EXISTS may omit RETURN in
        // every branch -- its arms are never judged by the allowed-conclusion
        // list (COUNT's own check below is the one that judges).
        self.check_subquery_union_consistency(&stmt)?;
        Ok(Expr::unspanned(ExprKind::ExistsSubquery(Box::new(
            ExistsSubqueryExpr { statement: stmt },
        ))))
    }

    /// `COUNT { ... }` subquery expression -- mirrors `EXISTS { ... }`'s two
    /// grammar forms (bare pattern, or a full statement of one-or-more
    /// clauses), just counting rows instead of testing non-emptiness. Kept
    /// out-of-line (not inlined into `parse_primary`) so its locals don't
    /// inflate that function's stack frame, which is on the hot recursive
    /// path for deeply nested expressions (e.g. TCK's 40-deep nested list
    /// literals).
    #[inline(never)]
    pub(in crate::parser) fn parse_count_subquery(&mut self) -> ParseResult<Expr> {
        let start = self.prev_token_start();
        self.next_token(); // consume {
        let expr = self.with_subquery_body_isolated(Self::parse_count_subquery_body)?;
        Ok(self.respan(expr, start))
    }

    /// The body of [`Parser::parse_count_subquery`] (the `{` consumed,
    /// running isolated from the enclosing clause's paren-group flag).
    fn parse_count_subquery_body(&mut self) -> ParseResult<Expr> {
        if self.peek_type() == TokenType::RightBrace {
            // `COUNT { }` is a compile-time syntax error, not a valid
            // (empty) subquery -- unlike `EXISTS { }` and
            // `COLLECT { }`.
            return Err(
                self.error("InvalidCountExpression: COUNT {} must contain a pattern or a query")
            );
        }
        if self.peek_is_bare_pattern_start() {
            let stmt = self.parse_bare_pattern_subquery_statement()?;
            return Ok(Expr::unspanned(ExprKind::CountSubquery(Box::new(
                CountSubqueryExpr { statement: stmt },
            ))));
        }
        let stmt = self.parse_statement_block()?;
        self.expect(TokenType::RightBrace)?;
        // The shared UNION-consistency rules first (mix all-or-nothing,
        // column names), then COUNT's own rule: inside COUNT, a *distinct*
        // UNION whose branches all omit RETURN judges each branch's
        // conclusion by the 42N71 allowed-conclusion list -- a void call
        // without YIELD is an allowed arm conclusion (the unit form,
        // contributing its one unit row), a MATCH is not. `UNION ALL`
        // branches are judged by nothing: omitted-RETURN arms answer their
        // driving rows.
        self.check_subquery_union_consistency(&stmt)?;
        self.check_count_union_arm_conclusions(&stmt)?;
        Ok(Expr::unspanned(ExprKind::CountSubquery(Box::new(
            CountSubqueryExpr { statement: stmt },
        ))))
    }

    /// COUNT's own UNION rule (CIP-66 as live 2026.10.2 rules it,
    /// REL8-2678): a body whose UNION chain joins a plain `UNION` (not
    /// `UNION ALL`) anywhere and whose every branch omits RETURN judges
    /// each branch's concluding clause by the 42N71 allowed-conclusion
    /// list ([`first_refused_arm_conclusion`]'s one fold) — a feeding
    /// conclusion (MATCH/WITH/UNWIND/USE) is refused naming the clause,
    /// a void call without YIELD is the allowed unit form. The
    /// pre-2678 blanket rule (an explicit RETURN required in every
    /// branch of a distinct UNION) was coarser than live: it rejected
    /// the void-call arms live accepts. `UNION ALL` joiners are never
    /// judged — an all-omitted `UNION ALL` body answers each arm's
    /// driving rows, and live agrees. EXISTS bodies never run this
    /// check (CIP-63: existence cares about no such list; the
    /// reference's judgment of EXISTS arms is not live-pinned, so this
    /// site stays the one decision point for widening it).
    fn check_count_union_arm_conclusions(&self, stmt: &Statement) -> ParseResult<()> {
        let (branches, distinct_link_seen) = union_chain_branches(stmt);
        // Self-contained: the judgment reads the branch set itself, never
        // a sibling check's verdict — a chain that is not all-omitted is
        // not this rule's (the shared consistency check owns the mix).
        let all_omitted = branches
            .iter()
            .all(|b| matches!(branch_shape(&b.clauses), BranchShape::Omitted));
        if !distinct_link_seen || !all_omitted {
            return Ok(());
        }
        if let Some(keyword) = first_refused_arm_conclusion(branches.into_iter()) {
            return Err(self.error(format!(
                "IncompleteQuery: {}",
                conclusion_refusal_message(keyword)
            )));
        }
        Ok(())
    }

    /// CIP-63 (EXISTS) / CIP-66 (COUNT): shared UNION-consistency check for
    /// a subquery body's `<RegularQuery>`. Now that `parse_regular_query`
    /// lets UNION parse inside these bodies at all, the semantic rules both
    /// CIPs spell out for RETURN omission across UNION branches need
    /// enforcing here, or a UNION that omission rules forbid would silently
    /// "succeed" instead of raising the compile-time error the doc requires:
    /// (1) if any branch has an explicit RETURN, every branch must have one
    /// -- RETURN omission is all-or-nothing "for consistency"; (2) when
    /// every branch does have a RETURN, they must all project the same
    /// column names, compared as a name multiset (order is irrelevant: the
    /// executor reorders each branch's rows onto the head's columns) -- the
    /// general (pre-existing) `DifferentColumnsInUnion` rule, which a UNION
    /// that failed to parse at all inside these subqueries had been
    /// trivially "satisfying" before. COUNT's own arm-conclusion rule (the
    /// 42N71 allowed-conclusion list a distinct all-omitted chain's
    /// branches are judged by, REL8-2678) is deliberately NOT this
    /// check's -- the EXISTS body shares these two rules but never that
    /// one, so it lives in its own COUNT-site check
    /// ([`Parser::check_count_union_arm_conclusions`]).
    pub(in crate::parser) fn check_subquery_union_consistency(
        &self,
        stmt: &Statement,
    ) -> ParseResult<()> {
        use relate_model::name_list::same_name_multiset;

        if stmt.union.is_none() {
            return Ok(());
        }

        let (branches, _distinct_link_seen) = union_chain_branches(stmt);

        let shapes: Vec<BranchShape> = branches
            .iter()
            .map(|s| branch_shape(&s.projection_stage().clauses))
            .collect();
        let any_missing = shapes.iter().any(|s| matches!(s, BranchShape::Omitted));
        let any_present = shapes.iter().any(|s| !matches!(s, BranchShape::Omitted));

        if any_missing && any_present {
            return Err(self.error(
                "DifferentColumnsInUnion: all UNION branches must consistently include or omit RETURN",
            ));
        }
        if !any_missing {
            let mut arms = shapes.iter().filter_map(|shape| match shape {
                BranchShape::Items(items) => Some(*items),
                BranchShape::Wildcard | BranchShape::Omitted => None,
            });
            let columns_of = |items: &[ReturnItem]| {
                items
                    .iter()
                    .map(|item| self.column_name(item))
                    .collect::<ParseResult<Vec<String>>>()
            };
            if let Some(first) = arms.next() {
                let reference = columns_of(first)?;
                for items in arms {
                    if !same_name_multiset(&reference, &columns_of(items)?) {
                        return Err(self.error(
                            "DifferentColumnsInUnion: all UNION branches must have the same column names",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// A RETURN item's column name ([`ReturnItem::output_name`]); a parsed
    /// item always has one.
    fn column_name(&self, item: &ReturnItem) -> ParseResult<String> {
        item.output_name()
            .map(|name| name.to_string())
            .ok_or_else(|| self.error("a RETURN item has no column name"))
    }

    /// `COLLECT { <RegularQuery> } (CIP-71): mirrors `parse_count_subquery`'s
    /// full-statement path (no bare-pattern shorthand -- COLLECT always
    /// requires a full `<RegularQuery>` ending in `RETURN`). Enforces the
    /// doc's syntactic restrictions that are checkable on the parsed shape
    /// alone: every branch of the (possibly UNION-chained) inner query must
    /// end with a `RETURN` clause projecting exactly one non-`*` item.
    /// Restrictions that require scope-aware analysis (no updating clauses,
    /// no shadowing outer variables, inner variables not leaking outward)
    /// are deferred to the eval/validation batch that adds COLLECT
    /// evaluation -- pure re-use of `EvalContext`/`validate.rs` machinery,
    /// not a parsing concern.
    #[inline(never)]
    pub(in crate::parser) fn parse_collect_subquery(&mut self) -> ParseResult<Expr> {
        let start = self.prev_token_start();
        self.next_token(); // consume {
        let expr = self.with_subquery_body_isolated(Self::parse_collect_subquery_body)?;
        Ok(self.respan(expr, start))
    }

    /// The body of [`Parser::parse_collect_subquery`] (the `{` consumed,
    /// running isolated from the enclosing clause's paren-group flag).
    fn parse_collect_subquery_body(&mut self) -> ParseResult<Expr> {
        if self.peek_type() == TokenType::RightBrace {
            return Err(self.error("A COLLECT subquery must end with a single return column"));
        }
        let stmt = self.parse_statement_block()?;
        self.expect(TokenType::RightBrace)?;
        self.check_collect_return_shape(&stmt)?;
        Ok(Expr::unspanned(ExprKind::CollectSubquery(Box::new(
            CollectSubqueryExpr { statement: stmt },
        ))))
    }

    /// Checks that the final stage of `stmt` — every `UNION` arm, every
    /// `WHEN`/`ELSE` conditional branch, and every braced composite arm —
    /// ends in a `RETURN` clause with exactly one non-`*` item.
    pub(in crate::parser) fn check_collect_return_shape(
        &self,
        stmt: &Statement,
    ) -> ParseResult<()> {
        let bad_shape = || self.error("A COLLECT subquery must end with a single return column");
        let mut current = stmt.tail_stage();
        loop {
            if let Some(inner) = Self::composite_union_arm_inner(current) {
                self.check_collect_return_shape(inner)?;
            } else {
                match current.clauses.as_slice() {
                    [.., Clause::Return(rc)] if rc.items.len() == 1 && !rc.items[0].all => {}
                    [.., Clause::Conditional(cc)] => {
                        for branch in &cc.branches {
                            self.check_collect_return_shape(&branch.body)?;
                        }
                        if let Some(else_body) = &cc.else_body {
                            self.check_collect_return_shape(else_body)?;
                        }
                    }
                    _ => return Err(bad_shape()),
                }
            }
            match &current.union {
                Some(next) => current = &next.statement,
                None => return Ok(()),
            }
        }
    }
}

/// The UNION chain of a subquery body's statement, spelled once for the
/// two site checks that read it: the head plus every arm in source
/// order, with the distinct-link fact (`UNION`, not `UNION ALL`,
/// somewhere in the chain) — the enumeration both
/// [`Parser::check_subquery_union_consistency`] (the shapes) and
/// [`Parser::check_count_union_arm_conclusions`] (the distinct fact and
/// the judgment's branches) consume, so the walk and its link flags
/// live once.
fn union_chain_branches(stmt: &Statement) -> (Vec<&Statement>, bool) {
    let mut branches = vec![stmt];
    let mut distinct_link_seen = false;
    let mut current = &stmt.union;
    while let Some(link) = current {
        distinct_link_seen |= !link.all;
        branches.push(&link.statement);
        current = &link.statement.union;
    }
    (branches, distinct_link_seen)
}
