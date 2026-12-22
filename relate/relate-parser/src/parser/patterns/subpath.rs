//! The parenthesized subpath group: `((...) [WHERE ...])` and its quantified
//! form — the one element-loop arm that can complete the whole path.

use super::*;

impl<'a> Parser<'a> {
    /// Parses a parenthesized subpath group at the position of its outer
    /// `(` and adopts it into the enclosing `path`, mirroring the
    /// fill-in-place shape of the sibling bracket body
    /// (`Parser::parse_rel_bracket_body`): the group body (recursing
    /// through the pattern-body reader), its optional `WHERE`, the
    /// closing `)`, and — when a quantifier follows — the quantifier with
    /// the minimum-length and nesting checks, pushed onto `path` as one
    /// more element. An unquantified group is only legal as the sole
    /// factor of the whole path, so it is checked against `path` (nothing
    /// may precede it, and no element may follow it) and adopted as the
    /// path's entire body. Returns whether the group completed the whole
    /// path — `true`, the caller returns the path; `false`, the loop
    /// continues.
    ///
    /// `subpath_binding_allowed` is the 42N42 sub-path-binding rule,
    /// resolved once by the enclosing reader (the path is named, or the
    /// search is selective) and threaded unchanged through the group
    /// recursion; see the gate below.
    pub(super) fn parse_parenthesized_subpath(
        &mut self,
        subpath_binding_allowed: bool,
        path: &mut PatternPath,
    ) -> ParseResult<bool> {
        let group_start = self.start_offset();
        self.next_token(); // consume outer (
        let body_start = self.start_offset();

        // ADR-0257: nested parenthesized subpaths recurse here directly,
        // bypassing `parse_expression`, so each level must count
        // separately (LABS-69). A group's own body is a pattern position —
        // even inside a comprehension commit, its juxtaposition rules are
        // the general grammar's.
        let inner = self.with_expr_depth(|p| {
            p.parse_pattern_path_body(subpath_binding_allowed, BodyGrammar::Pattern)
        })?;
        let body_span = self.span_from(body_start);
        let where_expr = if self.peek_type() == TokenType::WHERE {
            self.next_token();
            Some(self.parse_expression()?)
        } else {
            None
        };
        self.expect(TokenType::RightParen)?;

        // Fold any nested group's `WHERE` with this group's own `WHERE` once
        // so all adoption arms observe the same combined predicate and never
        // drop an inner filter.
        let name = inner.carried_name().cloned();
        let combined_where = combine_where_expr(inner.where_expr, where_expr);

        if self.peek_type().is_quantifier_start() {
            let quantifier = self.parse_quantifier()?;
            // The operand's minimum path length must be > 0 -- a single
            // node pattern cannot be quantified.
            let has_relationship = inner
                .elements
                .iter()
                .any(|e| matches!(e, PatternElement::Relationship(_)));
            if !has_relationship {
                return Err(self.error(
                    "MinimumPathLengthZero: the operand of a quantified path pattern must have a minimum path length greater than zero",
                ));
            }
            // Quantified path patterns cannot be nested, directly or
            // through concatenation.
            if contains_quantification(&inner.elements) {
                return Err(
                    self.error("NestedQuantification: quantified path patterns cannot be nested")
                );
            }
            let quantified = QuantifiedPathPattern {
                subpath_variable: name,
                body_span: SourceSpan(body_span),
                elements: inner.elements,
                where_expr: combined_where,
                quantifier,
            };
            path.elements.push(PatternElement::Quantified(
                self.spanned(quantified, group_start),
            ));
            return Ok(false);
        }
        // Unquantified parenthesized pattern: only legal as the entire
        // pattern path -- nothing may precede or follow it.
        if !path.elements.is_empty() || self.peek_type().starts_pattern_element() {
            return Err(self.error(
                "UnquantifiedParenthesizedPattern: an unquantified parenthesized path pattern cannot be juxtaposed with other pattern elements",
            ));
        }
        // Neo4j 2026 (Cypher 25) supports naming a parenthesized group
        // only under a selective path search (ANY / SHORTEST...). Under
        // ALL, or with no selector (the implicit ALL), `(p = ...)` as the
        // whole path body is 42N42 "sub-path assignment is not
        // supported". The unnamed group stays legal in every selector,
        // and so does an outer path name (`p = ((:A)-->+(:B))`). Relate
        // keeps the sub-path form when the enclosing pattern
        // carries its own path name (`p = (q = …)`), an extension the
        // compatibility corpus does not pin. The name is read once,
        // through the same accessor the adoption below uses, so a name
        // adopted from a nested group trips the gate exactly when the
        // group's own written name does.
        if name.is_some() && !subpath_binding_allowed {
            return Err(
                self.error("UnsupportedSubPathBinding: sub-path assignment is not supported")
            );
        }
        path.elements = inner.elements;
        path.where_expr = combined_where;
        // The group's own sub-path name stays in `subpath_variable` (not
        // `variable`, which is the enclosing `p = …` name). Keeping the
        // two apart lets the validator tell a group reading its *own*
        // name inside its `WHERE` (Neo4j-legal, `ANY SHORTEST (q = (…)
        // WHERE length(q) …)`) from an enclosing path variable read there
        // (42I21, `p = ((…) WHERE length(p) …)`): both bind the path
        // value, so `path_names()` is unchanged.
        path.subpath_variable = name;
        Ok(true)
    }
}

fn combine_where_expr(left: Option<Expr>, right: Option<Expr>) -> Option<Expr> {
    match (left, right) {
        (Some(left), Some(right)) => {
            Some(Expr::unspanned(ExprKind::Binary(Box::new(BinaryExpr {
                left,
                op: operators::AND,
                right,
            }))))
        }
        (left, right) => left.or(right),
    }
}
