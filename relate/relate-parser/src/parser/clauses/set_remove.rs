use super::*;

impl<'a> Parser<'a> {
    pub(in crate::parser) fn parse_set(&mut self) -> ParseResult<Clause> {
        self.next_token(); // consume SET
        let items = self.parse_set_items()?;
        Ok(Clause::Set(Spanned::synthetic(SetClause { items })))
    }

    fn parse_comma_separated_spanned<K, T>(
        &mut self,
        mut parse_kind: impl FnMut(&mut Self) -> ParseResult<K>,
        mut wrap: impl FnMut(SourceSpan, K) -> T,
    ) -> ParseResult<Vec<T>> {
        let mut items = Vec::new();
        loop {
            let item_at = self.start_offset();
            let kind = parse_kind(self)?;
            items.push(wrap(SourceSpan(self.span_from(item_at)), kind));
            if self.peek_type() != TokenType::Comma {
                break;
            }
            self.next_token();
        }
        Ok(items)
    }

    pub(in crate::parser) fn parse_set_items(&mut self) -> ParseResult<Vec<SetItem>> {
        self.parse_comma_separated_spanned(Self::parse_set_item, SetItem::new)
    }

    /// Parses zero or more trailing SET/REMOVE-target accessors after a base
    /// expression: `.prop` (static) or `[<expr>]` (CIP-131 dynamic). Used by
    /// both `parse_set_item` and `parse_remove_item` so `n.a.b`, `n[a][b]`,
    /// `n.a[b]`, `(expr)[a].b`, etc. all parse uniformly -- all but the last
    /// accessor navigate to the entity ultimately mutated (see
    /// `build_property_access`).
    pub(in crate::parser) fn parse_property_target_accessors(
        &mut self,
    ) -> ParseResult<Vec<PropertyTargetAccessor>> {
        let mut accessors = Vec::new();
        loop {
            match self.peek_type() {
                TokenType::Dot => {
                    self.next_token(); // consume .
                    let prop = self.parse_schema_name("property name")?;
                    accessors.push(PropertyTargetAccessor::Static(prop));
                }
                TokenType::LeftBracket => {
                    self.next_token(); // consume [
                    let key_expr = self.parse_expression()?;
                    self.expect(TokenType::RightBracket)?;
                    accessors.push(PropertyTargetAccessor::Dynamic(key_expr));
                }
                _ => break,
            }
        }
        Ok(accessors)
    }

    /// Folds a base expression and a non-empty accessor chain into the
    /// `PropertyAccess` a SET/REMOVE property item targets: all but the last
    /// accessor become part of the entity-navigation expression (nested
    /// `ExprKind::Property`/`ExprKind::Subscript`), and the last accessor becomes the
    /// actual static or dynamic (CIP-131) property target.
    pub(in crate::parser) fn build_property_access(
        base: Expr,
        mut accessors: Vec<PropertyTargetAccessor>,
    ) -> PropertyAccess {
        let last = accessors.pop().expect("accessors must be non-empty");
        let mut entity_expr = base;
        for accessor in accessors {
            entity_expr = match accessor {
                PropertyTargetAccessor::Static(name) => {
                    Expr::unspanned(ExprKind::Property(Box::new(PropertyAccess {
                        expr: entity_expr,
                        key: PropertyKey::Static(name),
                    })))
                }
                PropertyTargetAccessor::Dynamic(key_expr) => {
                    Expr::unspanned(ExprKind::Subscript(Box::new(SubscriptExpr {
                        expr: entity_expr,
                        kind: SubscriptKind::Index(key_expr),
                    })))
                }
            };
        }
        match last {
            PropertyTargetAccessor::Static(name) => PropertyAccess {
                expr: entity_expr,
                key: PropertyKey::Static(name),
            },
            PropertyTargetAccessor::Dynamic(key_expr) => PropertyAccess {
                expr: entity_expr,
                key: PropertyKey::Dynamic(key_expr),
            },
        }
    }

    /// Whether the current token starts a CIP-131 general property target —
    /// the base forms [`Self::parse_general_property_target`] accepts: a
    /// call/identifier followed by `(` (`coalesce(n, m)[c]`), a `[`-rooted
    /// comprehension target, a parameter (`$node['k']`), and the literal
    /// bases `null`/`true`/`false`/`CASE` (`REMOVE null.p`,
    /// `SET CASE … END.age`). SET and REMOVE read the same production, so
    /// they must classify its start with this one predicate; two token lists
    /// had made `REMOVE null.p` parse while `SET null.p = 1` fell through to
    /// a variable read.
    pub(in crate::parser) fn starts_general_property_target(&self) -> bool {
        (self.peek_type() == TokenType::Identifier && self.peek_at(1).ty == TokenType::LeftParen)
            || matches!(
                self.peek_type(),
                TokenType::LeftBracket
                    | TokenType::Parameter
                    | TokenType::NULL
                    | TokenType::TRUE
                    | TokenType::FALSE
                    | TokenType::CASE
            )
    }

    /// Parses a SET/REMOVE property target whose base is neither the plain
    /// `<variable>` form nor a parenthesized `(<expr>)` form -- e.g.
    /// `coalesce(n, m)[c]` (CIP-131 basic-syntax.feature [14]: an
    /// unparenthesized complex target is valid, unlike the doc's implication
    /// that parens are required -- see that CIP's NOTES.md deviation #1).
    /// Reuses the general postfix expression grammar (`parse_postfix`, the
    /// same one that parses `n.prop` / `n[expr]` on the read side, including
    /// chained accessors) so the whole target parses identically to the read
    /// path, then peels off the outermost accessor as the actual target
    /// (mirroring `build_property_access`'s last-accessor rule). Note
    /// `parse_postfix`'s `:` (HasLabel) handling only fires when its operand
    /// is *currently* a bare `ExprKind::Variable`, so it never fires here for a
    /// function-call/complex base -- no conflict with SET/REMOVE's own
    /// `n:Label` syntax, which is parsed by the caller before falling back
    /// to this method.
    pub(in crate::parser) fn parse_general_property_target(
        &mut self,
    ) -> ParseResult<PropertyAccess> {
        let expr = self.parse_postfix()?;
        let target = match expr.kind {
            ExprKind::Property(pa) => Some(*pa),
            ExprKind::Subscript(se) => match se.kind {
                SubscriptKind::Index(index) => Some(PropertyAccess {
                    expr: se.expr,
                    key: PropertyKey::Dynamic(index),
                }),
                SubscriptKind::Slice { .. } => None,
            },
            _ => None,
        };
        target.ok_or_else(|| {
            self.error(
                "expected a '.' or '[' property target after the SET/REMOVE target expression",
            )
        })
    }

    pub(in crate::parser) fn parse_set_item(&mut self) -> ParseResult<SetItemKind> {
        // Handle parenthesized expression: SET (n).prop = value / SET (n)[c] = value
        if self.peek_type() == TokenType::LeftParen {
            self.next_token(); // consume (
            let inner_expr = self.parse_expression()?;
            self.expect(TokenType::RightParen)?;

            let accessors = self.parse_property_target_accessors()?;
            if accessors.is_empty() {
                let next = self.peek().clone();
                return Err(self.error_at_token(
                    &next,
                    format!(
                        "expected '.' or '[' after parenthesized expression in SET, got {:?}",
                        next.literal
                    ),
                ));
            }
            let target = Self::build_property_access(inner_expr, accessors);
            self.expect(TokenType::Equals)?;
            let value = self.parse_expression()?;
            return Ok(SetItemKind::Property { target, value });
        }

        if self.peek_is_ident("labels") && self.peek_at(1).ty == TokenType::LeftParen {
            let saved = self.save_pos();
            self.next_token(); // consume 'labels'
            self.next_token(); // consume (
            let target = self.parse_expression()?;
            let op = if self.expect(TokenType::RightParen).is_ok() {
                match self.peek_type() {
                    TokenType::Equals => {
                        self.next_token();
                        Some(LabelsFunctionOp::Overwrite)
                    }
                    TokenType::Plus if self.peek_at(1).ty == TokenType::Equals => {
                        self.next_token();
                        self.next_token();
                        Some(LabelsFunctionOp::Extend)
                    }
                    TokenType::Dash if self.peek_at(1).ty == TokenType::Equals => {
                        self.next_token();
                        self.next_token();
                        Some(LabelsFunctionOp::Remove)
                    }
                    _ => None,
                }
            } else {
                None
            };
            match op {
                Some(op) => {
                    let value = self.parse_expression()?;
                    return Ok(SetItemKind::LabelsFunction { target, op, value });
                }
                None => self.restore_pos(saved),
            }
        }

        if self.starts_general_property_target() {
            let target = self.parse_general_property_target()?;
            self.expect(TokenType::Equals)?;
            let value = self.parse_expression()?;
            return Ok(SetItemKind::Property { target, value });
        }

        let name_start = self.start_offset();
        let name = self.parse_schema_name("identifier in SET")?;
        let name_span = self.span_from(name_start);

        let accessors = self.parse_property_target_accessors()?;
        if !accessors.is_empty() {
            let target = Self::build_property_access(
                Expr::new(ExprKind::Variable(name), name_span),
                accessors,
            );
            self.expect(TokenType::Equals)?;
            let value = self.parse_expression()?;
            return Ok(SetItemKind::Property { target, value });
        }

        let next = self.peek().clone();
        match next.ty {
            TokenType::Colon | TokenType::IS => {
                let (labels, syntax) = self.parse_label_set_list()?;
                Ok(SetItemKind::Labels(LabelSet {
                    variable: name,
                    labels,
                    syntax,
                }))
            }
            TokenType::Equals => {
                self.next_token();
                let value = self.parse_expression()?;
                Ok(SetItemKind::Variable {
                    variable: name,
                    value,
                    op: VariableSetOp::Assign,
                })
            }
            TokenType::Plus => {
                self.next_token(); // consume +
                self.expect(TokenType::Equals)?;
                let value = self.parse_expression()?;
                Ok(SetItemKind::Variable {
                    variable: name,
                    value,
                    op: VariableSetOp::Merge,
                })
            }
            _ => Err(self.error_at_token(
                &next,
                format!("unexpected token {:?} in SET clause", next.literal),
            )),
        }
    }

    pub(in crate::parser) fn parse_label_set_list(
        &mut self,
    ) -> ParseResult<(Vec<LabelExpr>, LabelSetSyntax)> {
        let sep = self.next_token();
        let syntax = match sep.ty {
            TokenType::IS => LabelSetSyntax::Is,
            TokenType::Colon => LabelSetSyntax::Colon,
            _ => {
                return Err(self.error_at_token(
                    &sep,
                    format!(
                        "expected ':' or IS before label specification, got {:?}",
                        sep.literal
                    ),
                ));
            }
        };
        if syntax == LabelSetSyntax::Is && self.peek_is_labeled_keyword() {
            return Err(self.error(
                "invalid label specification context: IS LABELED is a predicate, not a label specification",
            ));
        }
        self.reject_label_spec_symbols()?;
        let mut labels = vec![self.parse_label_atom()?];
        while self.peek_type() == TokenType::Colon {
            if syntax == LabelSetSyntax::Is {
                return Err(self.error(
                    "MixedIsAndColonConjunction: cannot mix IS and colon-conjunction within the same label item",
                ));
            }
            self.next_token();
            self.reject_label_spec_symbols()?;
            labels.push(self.parse_label_atom()?);
        }
        self.reject_label_spec_symbols()?;
        Ok((labels, syntax))
    }

    /// Fails if the current token is a label-expression symbol, which a
    /// SET/REMOVE label specification never allows (see
    /// `parse_label_set_list`).
    pub(in crate::parser) fn reject_label_spec_symbols(&self) -> ParseResult<()> {
        if matches!(
            self.peek_type(),
            TokenType::Ampersand | TokenType::Pipe | TokenType::Bang | TokenType::Percent
        ) {
            return Err(self.error(
                "InvalidLabelExpression: label expression symbols (&, |, !, %) are not allowed in a SET/REMOVE label specification",
            ));
        }
        Ok(())
    }

    pub(in crate::parser) fn parse_remove(&mut self) -> ParseResult<Clause> {
        self.next_token(); // consume REMOVE
        let items = self.parse_comma_separated_spanned(Self::parse_remove_item, RemoveItem::new)?;
        Ok(Clause::Remove(Spanned::synthetic(RemoveClause { items })))
    }

    pub(in crate::parser) fn parse_remove_item(&mut self) -> ParseResult<RemoveItemKind> {
        if self.peek_type() == TokenType::LeftParen {
            self.next_token(); // consume (
            let inner_expr = self.parse_expression()?;
            self.expect(TokenType::RightParen)?;
            let accessors = self.parse_property_target_accessors()?;
            if accessors.is_empty() {
                let next = self.peek().clone();
                return Err(self.error_at_token(
                    &next,
                    format!(
                        "expected '.' or '[' after parenthesized expression in REMOVE, got {:?}",
                        next.literal
                    ),
                ));
            }
            return Ok(RemoveItemKind::Property(Self::build_property_access(
                inner_expr, accessors,
            )));
        }

        if self.starts_general_property_target() {
            return Ok(RemoveItemKind::Property(
                self.parse_general_property_target()?,
            ));
        }

        let name_start = self.start_offset();
        let name = self.parse_schema_name("identifier in REMOVE")?;
        let name_span = self.span_from(name_start);

        let accessors = self.parse_property_target_accessors()?;
        if !accessors.is_empty() {
            return Ok(RemoveItemKind::Property(Self::build_property_access(
                Expr::new(ExprKind::Variable(name), name_span),
                accessors,
            )));
        }

        let next = self.peek().clone();
        match next.ty {
            TokenType::Colon | TokenType::IS => {
                let (labels, syntax) = self.parse_label_set_list()?;
                Ok(RemoveItemKind::Labels(LabelSet {
                    variable: name,
                    labels,
                    syntax,
                }))
            }
            _ => Err(self.error_at_token(
                &next,
                format!(
                    "expected . or : after identifier in REMOVE, got {:?}",
                    next.literal
                ),
            )),
        }
    }
}
