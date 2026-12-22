use super::*;

/// A parsed label/type specification: the expression, the facts its
/// grammar reported (see [`LabelSpecFacts`]), and whether its `|`
/// separator used the legacy repeated-colon spelling (`[:A|:B]`). All
/// facts are returned from the parse — never carried in parser-global
/// state: `parse_label_spec`/`parse_label_expr_body` also serve node
/// patterns, `HasLabel` predicates and generalized-CASE label
/// predicates, and a flag those callers never restored made
/// `parse_rel_pattern`'s rejection fail open and `parse_insert`'s
/// spec rejections fire on predicates that are legal there.
pub(super) struct LabelSpec {
    pub(super) expr: LabelExpr,
    pub(super) saw_legacy_pipe_colon: bool,
    pub(super) facts: LabelSpecFacts,
}

/// One label-expression form whose mixing Neo4j rejects within a clause
/// (see [`LabelMixFlags`]).
#[derive(Clone, Copy)]
enum LabelForm {
    Gql,
    Legacy,
    Is,
}

impl<'a> Parser<'a> {
    // ---- Label expression parsing (CIP-14 / CIP-249) ----

    /// Flattens a label expression produced inside a legacy colon-chain's
    /// parenthesized segment (`(A:B)` inside `(A:B):C`) into a flat label
    /// list. `Label`/`Dynamic` atoms are pushed as-is; a segment's own
    /// `And` nesting (a nested `:`-chain) is flattened recursively,
    /// keeping each item as a full `LabelExpr` (CIP-156: a colon-chain
    /// segment may be a dynamic label/type atom, not just a plain label
    /// name) rather than reducing to a bare `String`.
    ///
    /// A segment body built from a GQL label-expression symbol (`Or`,
    /// `Not`, `Wildcard` -- reachable through `parse_label_expr_body`,
    /// e.g. `(n:(A|B):C)`) is rejected with the colon-conjunction mixing
    /// error, matching Neo4j (probe against neo4j:2026.09-community:
    /// `EXPLAIN MATCH (n:(A|B):C) RETURN n` fails with 42I10 "Mixing
    /// label expression symbols (`|`, `&`, `!`, and `%`) with colon
    /// (`:`) between labels is not allowed").
    fn flatten_and_segments(&self, expr: &LabelExpr, out: &mut Vec<LabelExpr>) -> ParseResult<()> {
        match expr {
            LabelExpr::Label(_) | LabelExpr::Dynamic(_) => out.push(expr.clone()),
            LabelExpr::And(parts) => {
                for p in parts {
                    self.flatten_and_segments(p, out)?;
                }
            }
            LabelExpr::Wildcard | LabelExpr::Not(_) | LabelExpr::Or(_) => {
                return Err(self.error(
                    "InvalidLabelExpression: cannot mix colon-conjunction with label expression symbols",
                ));
            }
        }
        Ok(())
    }

    /// Looks past the balanced `(...)` group opening at `peek_at(start)`
    /// (consuming no tokens) and returns the type of the token immediately
    /// following it (`EOF` when the group never closes). Used to detect a
    /// `(<label-expr>):C` legacy colon-chain continuation (CIP-114) without
    /// full backtracking. Defined over `skip_balanced_parens`, the one
    /// canonical balanced-paren walker.
    pub(super) fn peek_type_after_balanced_parens(&self, start: usize) -> TokenType {
        self.skip_balanced_parens(self.pos + start)
            .map_or(TokenType::EOF, |end| self.token_type_at(end))
    }

    /// Notes a GQL-only label-expression symbol (`|` between labels, `&`,
    /// `!`, `%`, or a grouping paren) in the clause-scoped read/write
    /// accumulators. The within-one-expression half of the fact rides
    /// the spec parse's returned [`LabelSpecFacts`] instead (set at each
    /// symbol site below, folded on commit) — never this parser-global
    /// accumulator.
    fn note_gql_label_symbol(&mut self) {
        self.note_label_form(LabelForm::Gql);
    }

    /// Notes a legacy colon-conjunction (`:A:B`) in the clause-scoped
    /// read/write accumulators; the within-one-expression half rides the
    /// returned [`LabelSpecFacts`] like the GQL symbols do. See
    /// [`Self::note_gql_label_symbol`].
    fn note_legacy_label_conjunction(&mut self) {
        self.note_label_form(LabelForm::Legacy);
    }

    /// Records one label-mixing form in the accumulator(s) the clause
    /// being parsed feeds (see [`LabelMixTarget`]).
    fn note_label_form(&mut self, form: LabelForm) {
        fn set(flags: &mut LabelMixFlags, form: LabelForm) {
            match form {
                LabelForm::Gql => flags.gql_symbol = true,
                LabelForm::Legacy => flags.legacy_conjunction = true,
                LabelForm::Is => flags.is_introducer = true,
            }
        }
        match self.label_mix_target {
            LabelMixTarget::None => {}
            LabelMixTarget::Read => set(&mut self.side_effects.read_labels, form),
            LabelMixTarget::Write => set(&mut self.side_effects.write_labels, form),
            LabelMixTarget::Both => {
                set(&mut self.side_effects.read_labels, form);
                set(&mut self.side_effects.write_labels, form);
            }
        }
    }

    /// Promotes one pattern-position label/type spec's clause-local facts
    /// (the paren-group form, the legacy colon-conjunction shorthand and
    /// the dynamic atom) into the clause-local group `parse_insert`'s
    /// single rejection reads: all three are CREATE-only forms in a
    /// pattern's own spec, and INSERT rejects them there. Only the
    /// pattern-position
    /// call sites call this — the node pattern's label spec and the
    /// relationship bracket's type spec; a label predicate parsed
    /// through the expression grammar (a property map's `n1:(Movie)`
    /// value, an element `WHERE`) is not a specification, and its forms
    /// stay legal in INSERT, matching the reference engine.
    pub(super) fn note_pattern_spec_clause_local(&mut self, spec: &LabelSpec) {
        self.side_effects.clause_local.spec_facts.absorb(spec.facts);
    }

    /// Parses one segment of a legacy colon-chain label list (`:A:B:C`, or
    /// the CIP-114 CREATE baseline `(A:B):C`) -- a parenthesized label
    /// expression (whose labels are flattened into the chain), or a label
    /// atom (`parse_label_atom`: a label name, or a CIP-156 dynamic atom).
    /// Returns whether the segment's own grammar saw a `(` group (the
    /// parenthesized-segment form; the group fact folds into the whole
    /// spec's returned `LabelSpec::saw_paren_group`).
    pub(super) fn parse_colon_chain_segment(
        &mut self,
        segments: &mut Vec<LabelExpr>,
    ) -> ParseResult<bool> {
        if self.peek_type() == TokenType::LeftParen {
            self.next_token(); // consume (
            let inner = self.parse_label_expr_body(false, false)?.expr;
            self.expect(TokenType::RightParen)?;
            self.flatten_and_segments(&inner, segments)?;
            return Ok(true);
        }
        // ADR-0169: a keyword is a label name here too (`:A:Order`).
        if !self.peek_starts_label_atom() {
            return Err(self.error(
                "InvalidLabelExpression: cannot mix colon-conjunction with label expression symbols",
            ));
        }
        segments.push(self.parse_label_atom()?);
        Ok(false)
    }

    /// Parses a full label/type spec introduced by `:` or `IS` (the
    /// introducer must still be the current token) in pattern position,
    /// honoring the CIP-14 legacy colon-conjunction shorthand. The
    /// clause-level colon/GQL mixing flags are set directly at each
    /// symbol-consumption site (see `parse_label_expr_body`); the `IS`
    /// introducer flag is set here once the spec parses. `pipe_is_legacy`
    /// is true for relationship type lists, where a bare top-level `|`
    /// predates CIP-14.
    pub(super) fn parse_label_spec(&mut self, pipe_is_legacy: bool) -> ParseResult<LabelSpec> {
        let via_is = self.peek_type() == TokenType::IS;
        self.next_token(); // consume ':' or 'IS'
        if via_is && self.peek_is_labeled_keyword() {
            return Err(self.error(
                "invalid label specification context: IS LABELED is a predicate, not a label specification",
            ));
        }
        let spec = self.parse_label_expr_body(via_is, pipe_is_legacy)?;
        if via_is {
            self.note_label_form(LabelForm::Is);
        }
        Ok(spec)
    }

    /// Parses the body of a label/type expression (after the introducer has
    /// already been consumed): the legacy colon-chain when its grammar
    /// applies (`starts_colon_chain`, never under the `mixed-label-syntax`
    /// opt-in or the `IS` introducer), else the shared
    /// `parse_label_or` grammar -- which the opt-in then checks through
    /// the returned per-expression facts. The clause-level mixing flags
    /// are set directly at each symbol-consumption site: the
    /// `legacy_conjunction` bit (`note_legacy_label_conjunction`) on the
    /// colon-chain path (a chain always has more than one segment), the
    /// `gql_symbol` bit (`note_gql_label_symbol`) in
    /// `parse_label_or`/`parse_label_and`/`parse_label_unary`/
    /// `parse_label_primary` at each GQL-only operator symbol.
    pub(super) fn parse_label_expr_body(
        &mut self,
        via_is: bool,
        pipe_is_legacy: bool,
    ) -> ParseResult<LabelSpec> {
        if !via_is && !self.options.mixed_label_syntax && self.starts_colon_chain() {
            return self.parse_legacy_colon_chain(pipe_is_legacy);
        }
        // Under the opt-in `:` is an `&`-level operator, so syntax alone no
        // longer separates the forms; the returned per-expression facts
        // do. Neo4j admits mixing across the separate label expressions
        // of a clause (`(m:(A&B)|C)` beside `:A:B`) but not *within* one
        // expression (GpmSyntaxMixingAllowedAcceptance "Mixing :
        // conjunction with GPM-only label/type expression operators":
        // `(n:A|B:C)`, `CREATE (n:A:B&C)`).
        let spec = self.parse_label_or(pipe_is_legacy)?;
        if self.options.mixed_label_syntax {
            if let Some(message) = spec.facts.within_expression_mixing_rejection() {
                return Err(self.error(message));
            }
        }
        Ok(spec)
    }

    /// True when the tokens at the current position begin the legacy
    /// colon-chain grammar: a label name (a keyword spelling included,
    /// `:Order:A`, ADR-0169), a parenthesized label expression, or a
    /// dynamic atom (`$(...)`, CIP-156) immediately followed by the `:`
    /// that continues the chain -- the one lookahead that separates the
    /// chain grammar from the shared or/and grammar.
    fn starts_colon_chain(&self) -> bool {
        let starts_ident_colon_chain =
            self.peek_type().is_schema_name() && self.peek_at(1).ty == TokenType::Colon;
        let starts_paren_colon_chain = self.peek_type() == TokenType::LeftParen
            && self.peek_type_after_balanced_parens(0) == TokenType::Colon;
        // The dynamic atom opens at the current token (the `$` Parameter
        // token, with its `(` one token ahead), so the token after its
        // balanced `(...)` group is `peek_type_after_balanced_parens(1)`.
        let starts_dynamic_colon_chain = self.dynamic_label_quantifier().is_some()
            && self.peek_type_after_balanced_parens(1) == TokenType::Colon;
        starts_ident_colon_chain || starts_paren_colon_chain || starts_dynamic_colon_chain
    }

    /// The legacy colon-chain grammar (`:A:B:C`, or the `(A:B):C`
    /// baseline where a parenthesized label expression is itself one
    /// segment of the chain, flattened into the resulting flat label set
    /// -- `(A:B):C` produces {A, B, C}, matching Neo4j): the chain loop
    /// over `parse_colon_chain_segment`, the mixing rejection for a GQL
    /// symbol beside it, and the spec construction. Entered only via
    /// the `:` introducer (never `IS`), on the grammar floor (never
    /// under `mixed-label-syntax`, where every `:` flows through
    /// `parse_label_and` as an `&`-level conjunction operator, which
    /// also admits the mixed forms the chain path rejects:
    /// `:A|B:C`, `IS S:R`, `:A:B&C`).
    fn parse_legacy_colon_chain(&mut self, pipe_is_legacy: bool) -> ParseResult<LabelSpec> {
        let mut segments = Vec::new();
        let mut saw_paren_group = self.parse_colon_chain_segment(&mut segments)?;
        while self.peek_type() == TokenType::Colon {
            self.next_token();
            saw_paren_group |= self.parse_colon_chain_segment(&mut segments)?;
        }
        if matches!(
            self.peek_type(),
            TokenType::Ampersand | TokenType::Bang | TokenType::Percent
        ) || (self.peek_type() == TokenType::Pipe && !pipe_is_legacy)
        {
            return Err(self.error(
                "InvalidLabelExpression: cannot mix colon-conjunction with label expression symbols",
            ));
        }
        let saw_legacy_conjunction = segments.len() > 1;
        let saw_dynamic_atom = segments
            .iter()
            .any(|segment| matches!(segment, LabelExpr::Dynamic(_)));
        if saw_legacy_conjunction {
            self.note_legacy_label_conjunction();
        }
        Ok(LabelSpec {
            expr: LabelExpr::And(segments),
            saw_legacy_pipe_colon: false,
            facts: LabelSpecFacts {
                saw_paren_group,
                saw_legacy_conjunction,
                saw_dynamic_atom,
                saw_gql_symbol: false,
            },
        })
    }

    pub(super) fn parse_label_or(&mut self, pipe_is_legacy: bool) -> ParseResult<LabelSpec> {
        let (first, mut facts) = self.parse_label_and()?;
        let mut parts = vec![first];
        // The legacy repeated-colon spelling is a fact about *this* type
        // list's top level: a `|` inside a grouped sub-expression
        // (`parse_label_primary` calls back with `pipe_is_legacy = false`)
        // never sets it.
        let mut saw_legacy_pipe_colon = false;
        while self.peek_type() == TokenType::Pipe {
            // The delimiter's own symbol bookkeeping: the note marks the
            // `|` at its consumption site, deliberately BEFORE the
            // mechanism's snapshot — it records that a pipe was seen in
            // this label expression (the plain disjunction grammar, where
            // every seen `|` is a real GQL symbol, always notes it) into
            // the clause/read accumulators, not that a continuation
            // committed, so it survives a rollback together with the
            // post-note state the snapshot was taken over. Pinned by
            // `a_rolled_back_pipe_keeps_its_gql_symbol_note`: the
            // surviving note can 42I10 a rolled-back pipe beside a legal
            // legacy colon-chain in the same clause — a pre-existing
            // (origin/main) edge kept here as a decision and deferred
            // for its own compat round. The spec's OWN returned facts
            // (below) fold only committed continuations, so the
            // within-one-expression check is unaffected by a rollback.
            if !pipe_is_legacy {
                self.note_gql_label_symbol();
            }
            // The comprehension-WHERE `|` ambiguity runs through the one
            // shared commit-on-success mechanism: the would-be
            // continuation is the label-`and` chain with the legacy
            // repeated-colon tail riding inside it, and the tail
            // classification is the label side's own
            // `chain_tail_ends_where` below — see
            // [`Parser::ambiguous_pipe_continuation`] for the contract.
            // The closure's only output is the committed value (the chain
            // plus its own facts): a rollback discards it all with the
            // tokens, so the revertible region owns nothing outside the
            // mechanism's snapshot — each fact folds in below, only once
            // the continuation has committed.
            let chain = self.ambiguous_pipe_continuation(
                |parser| {
                    let mut legacy_pipe_colon = false;
                    if pipe_is_legacy && parser.peek_type() == TokenType::Colon {
                        // Legacy relationship type list allows an optional repeated
                        // colon after `|`, e.g. `[:T|:T]` / `[:A|:B]`. The form is
                        // only legal without a variable, inline properties or a
                        // variable length; `parse_rel_pattern` enforces that once it
                        // has seen the whole element.
                        legacy_pipe_colon = true;
                        parser.next_token();
                    }
                    parser
                        .parse_label_and()
                        .map(|(expr, chain_facts)| (expr, chain_facts, legacy_pipe_colon))
                },
                Self::chain_tail_ends_where,
                // The legacy `|:` spelling is this grammar's fact: the
                // pipe's continuation and the separator confirmation both
                // skip the same optional colon.
                pipe_is_legacy.then_some(TokenType::Colon),
            )?;
            let Some((chain, chain_facts, legacy_pipe_colon)) = chain else {
                break; // the `|` is the comprehension's map separator
            };
            saw_legacy_pipe_colon |= legacy_pipe_colon;
            facts.absorb(chain_facts);
            // A committed pipe on the plain disjunction grammar is itself
            // a GQL symbol of this expression; a legacy type-list `|`
            // predates the GQL forms and is not one.
            facts.saw_gql_symbol |= !pipe_is_legacy;
            parts.push(chain);
        }
        let expr = match <[LabelExpr; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(parts) => LabelExpr::Or(parts),
        };
        Ok(LabelSpec {
            expr,
            saw_legacy_pipe_colon,
            facts,
        })
    }

    /// The label side's tail classification for the shared pipe
    /// mechanism: whether the would-be disjunction continuation ends —
    /// yielding the `|` to the comprehension's map separator. The whole
    /// decision is the one shared context fact both grammars read
    /// ([`Parser::comprehension_where_yields_the_pipe`]: live Neo4j's
    /// separator preference — `x:A|B]` and `x:A|B AND y]` yield the pipe
    /// to the map, whose expression then names `B` and fails on the
    /// undefined name; a later pipe in the same comprehension keeps the
    /// disjunction alive); the label grammar adds one rule of its own —
    /// a span the one-pass scan could not answer (past its walk cap, or
    /// never closed) falls back to the pre-branch map-base postfix
    /// dead-end set (`.`/`(`), keeping the wide-fanout pin's trailing
    /// separator working on spans too large to scan — and inside a
    /// pattern element's own label/type chain
    /// (`(x:A|B {p: 1})`, `[:S|T]`) the shared fact is gated off and the
    /// pipe is a real disjunction. Outside a comprehension-WHERE context
    /// the fact never fires (the mechanism's context gate), so the
    /// strict grammar is preserved exactly.
    fn chain_tail_ends_where(&self) -> bool {
        self.comprehension_where_yields_the_pipe()
            || (self.comprehension_scan_unanswered()
                && matches!(self.peek_type(), TokenType::Dot | TokenType::LeftParen))
    }

    /// Skips the balanced `(...)` group opening at absolute index `open`
    /// (which must be a `LeftParen`), returning the index one past the
    /// matching `RightParen`, or `None` when it never closes. The one
    /// canonical balanced-paren walker: `peek_type_after_balanced_parens`
    /// (relative offset, token-type result) is defined over it.
    fn skip_balanced_parens(&self, open: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut i = open;
        loop {
            match self.token_type_at(i) {
                TokenType::LeftParen => depth += 1,
                TokenType::RightParen => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                TokenType::EOF => return None,
                _ => {}
            }
            i += 1;
        }
    }

    /// Parses one `&`-level conjunction chain of the label grammar.
    /// Returns the expression with the facts its grammar reported (the
    /// [`LabelSpecFacts`] threaded out of `parse_label_primary`, folded
    /// across the chain's parts and set at each symbol arm).
    pub(super) fn parse_label_and(&mut self) -> ParseResult<(LabelExpr, LabelSpecFacts)> {
        let (first, mut facts) = self.parse_label_unary()?;
        let mut parts = vec![first];
        loop {
            match self.peek_type() {
                TokenType::Ampersand => {
                    self.note_gql_label_symbol();
                    self.next_token();
                    facts.saw_gql_symbol = true;
                }
                // The `mixed-label-syntax` preview opt-in parses `:` as an
                // `&`-level conjunction operator (Neo4j's
                // mixed-label-syntax allowance: `:A:B` and `:A&B`
                // interchangeable, `A|B:C` = `A | (B & C)`). On the floor
                // a `:` here ends the label expression (the legacy
                // colon-chain path in `parse_label_expr_body` owns it).
                TokenType::Colon if self.options.mixed_label_syntax => {
                    self.note_legacy_label_conjunction();
                    self.next_token();
                    facts.saw_legacy_conjunction = true;
                }
                _ => break,
            }
            let (part, part_facts) = self.parse_label_unary()?;
            facts.absorb(part_facts);
            parts.push(part);
        }
        let expr = match <[LabelExpr; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(parts) => LabelExpr::And(parts),
        };
        Ok((expr, facts))
    }

    /// Parses one unary step of the label grammar (`!` negation or a
    /// primary), returning the expression with the facts its grammar
    /// reported.
    pub(super) fn parse_label_unary(&mut self) -> ParseResult<(LabelExpr, LabelSpecFacts)> {
        if self.peek_type() == TokenType::Bang {
            self.note_gql_label_symbol();
            self.next_token();
            // ADR-0257: `!` chains recurse here directly, bypassing
            // `parse_expression`, so each step must count separately
            // (LABS-69).
            let (inner, mut facts) = self.with_expr_depth(|p| p.parse_label_unary())?;
            facts.saw_gql_symbol = true;
            return Ok((LabelExpr::Not(Box::new(inner)), facts));
        }
        self.parse_label_primary()
    }

    /// Parses one primary of the label grammar: the `%` wildcard, a
    /// `(`/`[` group (a CREATE-only form in pattern position — the fact
    /// rides this return value up to the spec the caller folds it into),
    /// or a label name / dynamic atom. Every GQL-only symbol arm reports
    /// its facts.
    pub(super) fn parse_label_primary(&mut self) -> ParseResult<(LabelExpr, LabelSpecFacts)> {
        match self.peek_type() {
            TokenType::Percent => {
                self.note_gql_label_symbol();
                self.next_token();
                Ok((
                    LabelExpr::Wildcard,
                    LabelSpecFacts {
                        saw_gql_symbol: true,
                        ..LabelSpecFacts::default()
                    },
                ))
            }
            opener @ (TokenType::LeftParen | TokenType::LeftBracket) => {
                let closer = if opener == TokenType::LeftParen {
                    TokenType::RightParen
                } else {
                    TokenType::RightBracket
                };
                self.note_gql_label_symbol();
                self.next_token();
                // ADR-0257: nested label groups recurse through
                // `parse_label_or` -> ... -> `parse_label_primary` without
                // passing through `parse_expression`; count each level
                // (LABS-69).
                let inner = self.with_expr_depth(|p| p.parse_label_or(false))?;
                self.expect(closer)?;
                let mut facts = inner.facts;
                facts.saw_paren_group = true;
                facts.saw_gql_symbol = true;
                Ok((inner.expr, facts))
            }
            // A label name, or a CIP-249/156/221 dynamic atom -- which, not
            // being a GQL mixing symbol, doesn't set the `gql_symbol`
            // mixing form (`note_gql_label_symbol`); it reports
            // `saw_dynamic_atom` instead.
            _ => self.parse_label_atom().map(|atom| {
                let saw_dynamic_atom = matches!(atom, LabelExpr::Dynamic(_));
                (
                    atom,
                    LabelSpecFacts {
                        saw_dynamic_atom,
                        ..LabelSpecFacts::default()
                    },
                )
            }),
        }
    }

    /// True if the current token is the contextual `LABELED` keyword (like
    /// `TYPED`, not a reserved word in the lexer).
    pub(super) fn peek_is_labeled_keyword(&self) -> bool {
        self.peek_is_ident("LABELED")
    }

    /// True if the current token could begin a label-expression primary
    /// (used to detect the bare `IS <label-expr>` form vs. `IS NULL`/other
    /// IS-suffixes at the general expression-grammar level). Any keyword
    /// can start one (`x IS Order`, ADR-0169): the caller consumes `NOT`
    /// and tries the `::`/`TYPED`/`NORMALIZED`/`LABELED`/`NULL` suffixes
    /// first, so those keep their predicate meaning.
    pub(super) fn peek_can_start_label_expr(&self) -> bool {
        self.peek_can_start_label_expr_at(0)
    }

    /// True if the token `offset` ahead could begin a label-expression
    /// primary: a label name (any keyword, ADR-0169), the `%` wildcard, a
    /// `!` negation, a `(`/`[` grouping, or a `$`/`$all`/`$any` dynamic
    /// atom opener (CIP-249/221). One offset-aware truth table shared by
    /// the expression-level reader above and the leading-`IS` policy
    /// (`peek_is_binds_pattern_name_at`), which must agree on when a
    /// leading `IS` introduces a label spec rather than binding the
    /// element variable.
    pub(super) fn peek_can_start_label_expr_at(&self, offset: usize) -> bool {
        matches!(
            self.peek_at(offset).ty,
            TokenType::Percent | TokenType::Bang | TokenType::LeftParen | TokenType::LeftBracket
        ) || self.peek_at(offset).ty.is_schema_name()
            || self.dynamic_label_quantifier_at(offset).is_some()
    }

    /// True when a leading `IS` at `offset` binds the pattern element's
    /// variable rather than introducing a variable-less label spec --
    /// the one home of that policy, consulted by
    /// `peek_pattern_name_is_variable`'s `IS` arm. The base answer
    /// derives from the starter above: an `IS` whose next token cannot
    /// begin a label expression is the variable (`(IS)`, `[IS:R]`),
    /// otherwise the introducer (`(IS A&B)`, `-[IS R]->`). A doubled
    /// `IS` shifts the question one token further out: the
    /// introducer-first reading of `IS IS` needs the second `IS` alone
    /// to be the whole label body (a label named `IS`), viable only
    /// when the token after it cannot continue a label expression --
    /// so `[ IS IS !R]`/`( IS IS A)` bind the first `IS` as the
    /// variable and the second as the introducer (live Neo4j 2026.10
    /// gives the form that reading), while `[ IS IS]`, `[ IS IS *1..2]`
    /// and `[ IS IS {p: 1}]` keep the introducer + label-named-`IS`
    /// reading (a `*`, `{` or `$param` tail cannot continue a label
    /// body).
    pub(super) fn peek_is_binds_pattern_name_at(&self, offset: usize) -> bool {
        if self.peek_at(offset + 1).ty == TokenType::IS {
            self.peek_can_start_label_expr_at(offset + 2)
        } else {
            !self.peek_can_start_label_expr_at(offset + 1)
        }
    }
}
