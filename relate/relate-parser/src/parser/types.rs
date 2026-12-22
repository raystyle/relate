//! The `<value type>` grammar (CIP-86/CIP-102): component type lists,
//! type terms and leaves, predefined types, vector and time-zone
//! suffixes, and the ANY<...> bracket forms — split out of
//! `expressions.rs` so the expression grammar file stops accreting past
//! every other parser module's size.
use super::*;

impl<'a> Parser<'a> {
    /// Parses a `<value type>` (CIP-86 grammar): a `<component type list>`,
    /// i.e. one or more `|`-separated type terms. A single term is returned
    /// as-is; two or more become a closed dynamic union (CIP-86 "bare
    /// component list", equivalent to `ANY<A | B | ...>`). This is the
    /// entry point used everywhere a `<value type>` production appears: the
    /// top-level type predicate right-hand side, and (recursively) inside
    /// `LIST<...>`/`ANY<...>` brackets.
    pub(super) fn parse_value_type(&mut self) -> ParseResult<TypeExpr> {
        // ADR-0257: `LIST<...>`/`ARRAY<...>` and `ANY<...>` type brackets
        // recurse back into this function through `parse_type_term` ->
        // `parse_type_leaf` (and `parse_any_type`) without passing through
        // `parse_expression`, so deeply nested value types
        // (`1::LIST<LIST<...>>`) would otherwise overflow the stack
        // (LABS-69). Count each level, same balanced guard as the
        // label/subpath sites.
        self.with_expr_depth(Self::parse_value_type_at_current_depth)
    }

    fn parse_value_type_at_current_depth(&mut self) -> ParseResult<TypeExpr> {
        let mut components = vec![self.parse_type_term()?];
        while self.peek_type() == TokenType::Pipe {
            // The comprehension-WHERE `|` ambiguity runs through the one
            // shared commit-on-success mechanism, the would-be continuation
            // the type term and the tail classification the type grammar's
            // continuation whitelist below — see
            // [`Parser::ambiguous_pipe_continuation`] for the contract.
            let Some(term) = self.ambiguous_pipe_continuation(
                Self::parse_type_term,
                Self::type_pipe_tail_ends_where,
                // No grammar-owned pipe prefix: the type grammar has no
                // legacy `|:` spelling.
                None,
            )?
            else {
                break; // the `|` is the comprehension's map separator
            };
            components.push(term);
        }
        let mut components = Self::flatten_union_components(components);
        self.validate_union_nullability(&components)?;
        // A single term -- whether no pipe followed it, the
        // disambiguation broke out leaving only it, or a bracket
        // carried one member -- is returned as-is, the promise on
        // `parse_value_type`, never wrapped in a one-element `Union`.
        // This one exit owns all three cases, and is the one place a
        // component list becomes a `Union`.
        Ok(if components.len() == 1 {
            components
                .pop()
                .expect("one term: the loop always seeds one component")
        } else {
            TypeExpr::Union(components)
        })
    }

    /// Splices a bracketed `ANY<...>` term's members into the outer
    /// component list: a multi-member bracket arrives as its own
    /// bracket parse's `Union` -- built by the single-vs-`Union` exit,
    /// the one place a component list becomes a `Union` -- and a
    /// single-member bracket is already its one member. The outer list
    /// stays one level of leaves (the same flattening CIP-100's
    /// normalizer applies to nested unions, done at parse), so the
    /// nullability rule votes over members directly, never over an
    /// opaque nested union.
    fn flatten_union_components(components: Vec<TypeExpr>) -> Vec<TypeExpr> {
        let mut flat = Vec::with_capacity(components.len());
        for term in components {
            match term {
                TypeExpr::Union(members) => flat.extend(members),
                leaf => flat.push(leaf),
            }
        }
        flat
    }

    /// The value-type side's tail classification for the shared pipe
    /// mechanism: whether the would-be union component ends — yielding
    /// the `|` to the comprehension's map separator. The one shared
    /// context fact both grammars read decides
    /// ([`Parser::comprehension_where_yields_the_pipe`]: live's
    /// separator preference, probed on both grammars against live
    /// 2026.10.1 — `x IS :: STRING|INTEGER]` and
    /// `x IS :: STRING|INTEGER AND y]` yield the pipe there, the map
    /// expression naming `INTEGER` and failing on the undefined name);
    /// the value-type grammar adds its own continuation whitelist for
    /// the cases the shared fact gates off — a nested pipe (inside call
    /// arguments, a list literal) or one inside a pattern element: `|`
    /// (another union arm), `NOT`/`NULL` (the NOT NULL suffix), the
    /// `LIST`/`ARRAY` postfix keywords, the bracket tokens continuing an
    /// inner group (`,`, `)`, `}`, `]` — at top level the shared fact
    /// has already yielded, so the whitelist's `]` arm only ever serves
    /// the nested case), and the boolean connectives and comparison
    /// operators that legally continue the expression whose operand is
    /// the finished union.
    fn type_pipe_tail_ends_where(&self) -> bool {
        if self.comprehension_where_yields_the_pipe() {
            return true;
        }
        let ty = self.peek_type();
        !(matches!(
            ty,
            TokenType::Pipe
                | TokenType::NOT
                | TokenType::NULL
                | TokenType::Comma
                | TokenType::RightParen
                | TokenType::RightBracket
                | TokenType::RightBrace
                | TokenType::AND
                | TokenType::OR
                | TokenType::XOR
                | TokenType::Equals
                | TokenType::NotEquals
                | TokenType::LessThan
                | TokenType::GreaterThan
                | TokenType::LessEqual
                | TokenType::GreaterEqual
                | TokenType::RegexMatch
        ) || (ty == TokenType::Identifier && self.peek_is_list_or_array_keyword()))
    }

    /// A `<value type>` inside the `LIST<...>`/`ANY<...>` brackets: the
    /// comprehension-WHERE context is suspended for the whole bracketed
    /// parse (the suspended `None` spelling of
    /// [`Parser::with_comprehension_where`]), because the comprehension's
    /// map separator can never appear before the brackets close — a `|`
    /// there is always a union separator and keeps demanding another type
    /// term (the strict "expected a type name" error, e.g.
    /// `LIST<STRING | k>`). The two bracket arms (`parse_type_leaf`'s
    /// `LIST<`/`ARRAY<` and `parse_any_type`'s `ANY<`) recurse through
    /// this one helper instead of `parse_value_type` directly.
    fn parse_bracketed_value_type(&mut self) -> ParseResult<TypeExpr> {
        self.with_comprehension_where(None, Self::parse_value_type)
    }

    /// Per CIP-86's "Not Null Uses" section: within a closed dynamic
    /// union's component list, either every component must be `NOT NULL`
    /// or none may be -- mixed nullability is a compile-time syntax error.
    /// The bottom type casts no vote: `NOTHING` holds no values at all --
    /// not even null -- so its nullability is vacuous, and the reference
    /// engine exempts it. Every spelling that simplifies to the bottom
    /// type is exempt alike -- `NOTHING NOT NULL` and `NULL NOT NULL` are
    /// `NOTHING` once simplified -- and a list of only bottom-type
    /// components is vacuously uniform.
    fn validate_union_nullability(&self, components: &[TypeExpr]) -> ParseResult<()> {
        let mut voting = components
            .iter()
            .filter(|c| !c.simplifies_to_nothing())
            .map(TypeExpr::direct_not_null);
        let first = voting.next();
        if voting.all(|not_null| Some(not_null) == first) {
            Ok(())
        } else {
            Err(self.error(
                "invalid type: mixed nullability among union components (either all \
                 components of a closed union must be NOT NULL or none may be)",
            ))
        }
    }

    /// Parses a single type term: a `<predefined type>` / `<constructed
    /// type>` / `<dynamic union type>` leaf, followed by zero or more
    /// trailing `LIST`/`ARRAY` postfixes (`T LIST`, `T LIST LIST`, ...).
    /// The trailing-list postfix binds to this single term only, tighter
    /// than the `|` handled by `parse_value_type` -- per CIP-86's "List
    /// Syntax Additions", `BOOLEAN | STRING LIST` means `BOOLEAN |
    /// LIST<STRING>`, not `LIST<BOOLEAN | STRING>`.
    fn parse_type_term(&mut self) -> ParseResult<TypeExpr> {
        let mut term = self.parse_type_leaf()?;
        while self.peek_is_list_or_array_keyword() {
            self.next_token();
            let not_null = self.maybe_consume_not_null();
            term = TypeExpr::List {
                element: Box::new(term),
                not_null,
            };
        }
        Ok(term)
    }

    fn peek_is_list_or_array_keyword(&self) -> bool {
        self.peek_is_ident("LIST") || self.peek_is_ident("ARRAY")
    }

    /// Consumes a trailing `NOT NULL` or its `!` shorthand (CIP-102) if
    /// present (with backtracking, since `NOT` alone does not commit to it);
    /// returns whether it was found. Whitespace (including newlines) before
    /// `!` is permitted since the lexer already discards it between tokens
    /// — matching observed Neo4j behavior rather than the CIP text, which
    /// says whitespace should be disallowed.
    fn maybe_consume_not_null(&mut self) -> bool {
        if self.peek_type() == TokenType::Bang {
            self.next_token();
            return true;
        }
        if self.peek_type() == TokenType::NOT {
            let saved = self.save_pos();
            self.next_token();
            if self.peek_type() == TokenType::NULL {
                self.next_token();
                true
            } else {
                self.restore_pos(saved);
                false
            }
        } else {
            false
        }
    }

    /// Parses a single leaf `<value type>` production (everything except
    /// the trailing-`LIST`/`ARRAY` postfix, which `parse_type_term` layers
    /// on top): predefined scalar/temporal/reference/point/map/nothing/null
    /// types, the `LIST<T>`/`ARRAY<T>` bracket form, `[ANY] PROPERTY
    /// VALUE`, and the `ANY [...]` family (open union, closed union,
    /// `ANY MAP`/`ANY NODE`/etc).
    fn parse_type_leaf(&mut self) -> ParseResult<TypeExpr> {
        let tok = self.peek().clone();
        match tok.ty {
            TokenType::NULL => self.parse_leaf_predefined(PredefinedKind::Null),
            TokenType::NODE => self.parse_leaf_predefined(PredefinedKind::Node),
            TokenType::POINT => self.parse_leaf_predefined(PredefinedKind::Point),
            TokenType::VECTOR => self.parse_vector_type(),
            TokenType::Identifier => {
                let upper = tok.literal.to_ascii_uppercase();
                match upper.as_str() {
                    "ANY" => self.parse_any_type(),
                    "NOTHING" => self.parse_leaf_predefined(PredefinedKind::Nothing),
                    "BOOL" | "BOOLEAN" => self.parse_leaf_predefined(PredefinedKind::Boolean),
                    "STRING" | "VARCHAR" => self.parse_leaf_predefined(PredefinedKind::String),
                    "INT" | "INTEGER" | "INT64" | "INTEGER64" => {
                        self.parse_leaf_predefined(PredefinedKind::Integer)
                    }
                    "SIGNED" => {
                        self.next_token();
                        self.expect_keyword_ident("INTEGER")?;
                        let not_null = self.maybe_consume_not_null();
                        Ok(TypeExpr::Predefined {
                            kind: PredefinedKind::Integer,
                            not_null,
                        })
                    }
                    "FLOAT" | "FLOAT64" => self.parse_leaf_predefined(PredefinedKind::Float),
                    "DATE" => self.parse_leaf_predefined(PredefinedKind::Date),
                    "DURATION" => self.parse_leaf_predefined(PredefinedKind::Duration),
                    "VERTEX" => self.parse_leaf_predefined(PredefinedKind::Node),
                    "EDGE" | "RELATIONSHIP" => {
                        self.parse_leaf_predefined(PredefinedKind::Relationship)
                    }
                    "PATH" => self.parse_leaf_predefined(PredefinedKind::Path),
                    "MAP" => self.parse_leaf_predefined(PredefinedKind::Map),
                    // CIP-246
                    "UUID" => self.parse_leaf_predefined(PredefinedKind::Uuid),
                    "PROPERTY" => {
                        self.next_token();
                        self.parse_property_value_tail()
                    }
                    "LIST" | "ARRAY" => {
                        self.next_token();
                        self.expect(TokenType::LessThan)?;
                        let element = self.parse_bracketed_value_type()?;
                        self.expect(TokenType::GreaterThan)?;
                        let not_null = self.maybe_consume_not_null();
                        Ok(TypeExpr::List {
                            element: Box::new(element),
                            not_null,
                        })
                    }
                    "TIME" => {
                        self.next_token();
                        self.parse_time_zone_suffix(
                            PredefinedKind::ZonedTime,
                            PredefinedKind::LocalTime,
                        )
                    }
                    "DATETIME" => {
                        self.next_token();
                        self.parse_time_zone_suffix(
                            PredefinedKind::ZonedDateTime,
                            PredefinedKind::LocalDateTime,
                        )
                    }
                    "TIMESTAMP" => {
                        self.next_token();
                        // Unlike bare TIME/DATETIME (whose no-suffix case
                        // means the zoned variant), TIMESTAMP has no
                        // suffix-less form: WITH or WITHOUT is required.
                        if self.peek_type() == TokenType::WITH || self.peek_is_ident("WITHOUT") {
                            self.parse_time_zone_suffix(
                                PredefinedKind::ZonedDateTime,
                                PredefinedKind::LocalDateTime,
                            )
                        } else {
                            let bad = self.peek().clone();
                            Err(self.error_at_token(
                                &bad,
                                format!("expected WITH or WITHOUT, got {:?}", bad.literal),
                            ))
                        }
                    }
                    "LOCAL" => self.parse_time_or_datetime_prefixed(
                        PredefinedKind::LocalTime,
                        PredefinedKind::LocalDateTime,
                    ),
                    "ZONED" => self.parse_time_or_datetime_prefixed(
                        PredefinedKind::ZonedTime,
                        PredefinedKind::ZonedDateTime,
                    ),
                    _ => {
                        // CIP-216: every alias the CIP-200 table knows that
                        // the plain INTEGER/FLOAT arms above did not claim
                        // is a vector-only coordinate type, valid inside
                        // `VECTOR<...>`/`VECTOR(...)` but not as a
                        // standalone property type. One table decides, so a
                        // newly added alias cannot drift between the two
                        // grammars.
                        if VectorCoordKind::from_alias(&upper).is_some() {
                            return Err(self.error_at_token(
                                &tok,
                                format!(
                                    "Invalid input '{}', vector-only numeric coordinate types \
                                     are not property value types on their own and cannot be \
                                     used outside VECTOR<...>",
                                    tok.literal
                                ),
                            ));
                        }
                        Err(self.error_at_token(
                            &tok,
                            format!("expected a type name, got {:?}", tok.literal),
                        ))
                    }
                }
            }
            _ => {
                Err(self
                    .error_at_token(&tok, format!("expected a type name, got {:?}", tok.literal)))
            }
        }
    }

    /// Parses the two-word `LOCAL`/`ZONED` prefixed temporal forms: the
    /// already-matched prefix word (consumed here) selects the kind pair,
    /// the second word (`TIME`/`DATETIME`) selects the kind within it.
    fn parse_time_or_datetime_prefixed(
        &mut self,
        time: PredefinedKind,
        datetime: PredefinedKind,
    ) -> ParseResult<TypeExpr> {
        self.next_token();
        if self.peek_is_ident("TIME") {
            return self.parse_leaf_predefined(time);
        }
        if self.peek_is_ident("DATETIME") {
            return self.parse_leaf_predefined(datetime);
        }
        let bad = self.peek().clone();
        Err(self.error_at_token(
            &bad,
            format!("expected TIME or DATETIME, got {:?}", bad.literal),
        ))
    }

    /// Parses a `VECTOR` type leaf (CIP-216), already having peeked the
    /// `VECTOR` keyword: Cypher style `VECTOR<TYPE [NOT NULL]>(DIM)`, GQL
    /// style `VECTOR(DIM, TYPE [NOT NULL])`, and both forms' partial
    /// variants (`VECTOR<TYPE>` with no dimension, `VECTOR(DIM)` with no
    /// coordinate type) -- grammatically valid, rejected only later at
    /// constraint-creation time (CIP-216 Negative 1/2, "need to define
    /// both coordinate type and dimension").
    fn parse_vector_type(&mut self) -> ParseResult<TypeExpr> {
        self.next_token(); // consume VECTOR
        let mut coord = None;
        if self.peek_type() == TokenType::LessThan {
            self.next_token();
            coord = Some(self.parse_vector_coord_type()?);
            self.expect(TokenType::GreaterThan)?;
        }
        let mut dimension = None;
        if self.peek_type() == TokenType::LeftParen {
            self.next_token();
            dimension = Some(self.parse_vector_dimension()?);
            // The GQL form's `, TYPE` only applies when the Cypher-style
            // `<...>` above didn't already supply a coordinate type.
            if coord.is_none() && self.peek_type() == TokenType::Comma {
                self.next_token();
                coord = Some(self.parse_vector_coord_type()?);
            }
            self.expect(TokenType::RightParen)?;
        }
        let not_null = self.maybe_consume_not_null();
        Ok(TypeExpr::Vector {
            coord,
            dimension,
            not_null,
        })
    }

    /// Parses a single vector coordinate type keyword (CIP-216's
    /// restricted numeric vocabulary, not the general `<value type>`
    /// grammar) plus its always-implicit-but-optional trailing `NOT NULL`.
    ///
    /// The keyword resolves through [`VectorCoordKind::from_alias`] — the
    /// CIP-200 alias table the `vector()` constructor and the canonical
    /// type rendering already read — so every alias it accepts parses here
    /// too, including the two-word `SIGNED INTEGER` spelling.
    fn parse_vector_coord_type(&mut self) -> ParseResult<VectorCoordKind> {
        let tok = self.peek().clone();
        // The same token gate the `vector()` constructor uses; a word the
        // alias table does not know is rejected by `from_alias` below. Both
        // rejections share one construction.
        if !tok.ty.is_ident_like() {
            return Err(self.invalid_vector_coord_type(&tok));
        }
        let name = self.take_vector_coord_alias();
        let kind = VectorCoordKind::from_alias(&name)
            .ok_or_else(|| self.invalid_vector_coord_type(&tok))?;
        self.maybe_consume_not_null();
        Ok(kind)
    }

    /// The one construction of the coordinate-type rejection: the token gate
    /// and the alias-table miss both raise it.
    fn invalid_vector_coord_type(&self, tok: &Token) -> ParseError {
        self.error_at_token(
            tok,
            format!("{} is not a valid vector coordinate type", tok.literal),
        )
    }

    /// Consumes a vector coordinate-type keyword and returns its uppercase
    /// alias, joining the two-token `SIGNED INTEGER` spelling — the
    /// one place the pair is joined, read by the `VECTOR<…>` type position
    /// and by the `vector()` constructor's third argument. A bare `SIGNED`
    /// stays `SIGNED`; both callers reject it through the alias table
    /// (`VectorCoordKind::from_alias` has no such alias), so no lenient /
    /// strict mode flag exists, and the helper itself cannot fail.
    pub(in crate::parser) fn take_vector_coord_alias(&mut self) -> String {
        let tok = self.peek().clone();
        self.next_token();
        if tok.literal.eq_ignore_ascii_case("SIGNED") && self.peek_is_ident("INTEGER") {
            self.next_token();
            // The spelling comes from the alias table's own key, so the
            // join cannot drift from what `from_alias` matches.
            return relate_model::SIGNED_INTEGER_ALIAS.to_string();
        }
        tok.literal.to_ascii_uppercase()
    }

    /// Parses a vector's `(DIMENSION)` integer literal, validating the
    /// CIP-216 range (1 to 4096 inclusive) immediately.
    fn parse_vector_dimension(&mut self) -> ParseResult<i64> {
        let neg = if self.peek_type() == TokenType::Dash {
            self.next_token();
            true
        } else {
            false
        };
        let tok = self.peek().clone();
        if tok.ty != TokenType::Integer {
            return Err(self.error_at_token(
                &tok,
                format!(
                    "expected an integer vector dimension, got {:?}",
                    tok.literal
                ),
            ));
        }
        self.next_token();
        let mut val = parse_int_literal(&tok.literal)
            .map_err(|e| self.int_literal_error(&tok, e, IntLiteralSite::Expression))?;
        if neg {
            val = -val;
        }
        if !relate_model::VECTOR_DIMENSION_RANGE.contains(&val) {
            return Err(self.error_at_token(
                &tok,
                format!(
                    "Expected 'DIMENSION' to be INTEGER in the range {} but found {val}.",
                    relate_model::dimension_range_text()
                ),
            ));
        }
        Ok(val)
    }

    /// Consumes the current (already-peeked) leaf type keyword and an
    /// optional trailing `NOT NULL`.
    fn parse_leaf_predefined(&mut self, kind: PredefinedKind) -> ParseResult<TypeExpr> {
        self.next_token();
        let not_null = self.maybe_consume_not_null();
        Ok(TypeExpr::Predefined { kind, not_null })
    }

    /// Parses the `WITH TIME ZONE` / `WITHOUT TIME ZONE` suffix that may
    /// follow a bare `TIME` or `DATETIME` leaf (`<time type>`/`<datetime
    /// type>`'s second alternative). Without a suffix, the bare leaf is
    /// treated as the zoned variant.
    fn parse_time_zone_suffix(
        &mut self,
        zoned: PredefinedKind,
        local: PredefinedKind,
    ) -> ParseResult<TypeExpr> {
        // The kind is the only per-branch difference; the suffix words
        // and the NOT NULL tail are shared.
        let kind = if self.peek_type() == TokenType::WITH {
            self.next_token();
            self.expect_time_zone_words()?;
            zoned
        } else if self.peek_is_ident("WITHOUT") {
            self.next_token();
            self.expect_time_zone_words()?;
            local
        } else {
            zoned
        };
        let not_null = self.maybe_consume_not_null();
        Ok(TypeExpr::Predefined { kind, not_null })
    }

    /// Consumes the `TIME ZONE` tail of a `WITH[OUT] TIME ZONE` type
    /// suffix, accepting both the two-word spelling and the single-word
    /// `TIMEZONE` alias (both appear in the wild, e.g.
    /// `TIMESTAMP WITHOUT TIMEZONE`).
    fn expect_time_zone_words(&mut self) -> ParseResult<()> {
        if self.peek_is_ident("TIMEZONE") {
            self.next_token();
            return Ok(());
        }
        self.expect_keyword_ident("TIME")?;
        self.expect_keyword_ident("ZONE")?;
        Ok(())
    }

    /// Consumes `VALUE` plus an optional `NOT NULL` after an already-matched
    /// `PROPERTY` — the `[ANY] PROPERTY VALUE` production's tail, shared by
    /// the bare and the ANY-prefixed spelling.
    fn parse_property_value_tail(&mut self) -> ParseResult<TypeExpr> {
        self.expect_keyword_ident("VALUE")?;
        let not_null = self.maybe_consume_not_null();
        Ok(TypeExpr::PropertyValue { not_null })
    }

    /// Parses everything that can follow the `ANY` keyword: `ANY PROPERTY
    /// VALUE`, `ANY NODE`/`ANY VERTEX`, `ANY EDGE`/`ANY RELATIONSHIP`, `ANY
    /// MAP`, the open dynamic union `ANY [VALUE] [NOT NULL]`, and the
    /// closed dynamic union bracket form `ANY [VALUE] <A | B | ...>` (which
    /// grammatically has no `[NOT NULL]` of its own).
    fn parse_any_type(&mut self) -> ParseResult<TypeExpr> {
        self.next_token(); // consume ANY

        if self.peek_is_ident("PROPERTY") {
            self.next_token();
            return self.parse_property_value_tail();
        }
        if self.peek_type() == TokenType::NODE || self.peek_is_ident("VERTEX") {
            return self.parse_leaf_predefined(PredefinedKind::Node);
        }
        if self.peek_is_ident("EDGE") || self.peek_is_ident("RELATIONSHIP") {
            return self.parse_leaf_predefined(PredefinedKind::Relationship);
        }
        if self.peek_is_ident("MAP") {
            return self.parse_leaf_predefined(PredefinedKind::Map);
        }
        if self.peek_is_ident("VALUE") {
            self.next_token();
        }

        if self.peek_type() == TokenType::LessThan {
            self.next_token();
            let inner = self.parse_bracketed_value_type()?;
            self.expect(TokenType::GreaterThan)?;
            // No [NOT NULL] production exists for a closed union: a
            // trailing NOT NULL is left unconsumed here and becomes a
            // syntax error further up (CIP-86 "Not Null Uses" > invalid).
            // The bracket is transparent: a multi-member bracket is its
            // members' union -- the bracket parse's own single-vs-Union
            // exit built it, the one place a component list becomes a
            // `Union` -- and a single-member bracket is that member, so
            // this arm constructs nothing; the collecting list splices
            // the members in place.
            return Ok(inner);
        }

        let not_null = self.maybe_consume_not_null();
        Ok(TypeExpr::Predefined {
            kind: PredefinedKind::Any,
            not_null,
        })
    }
}
