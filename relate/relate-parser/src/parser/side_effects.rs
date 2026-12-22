//! The parser's clause-level side-effect flags: the label-mixing and
//! quantifier-form accumulators a pattern parse can set, kept as one
//! `Copy` field on `Parser` (`Parser::side_effects`) so a speculative
//! probe snapshots and restores them by plain assignment
//! ([`Parser::probe`](super::Parser::probe)) and the clause-start reset
//! is a single `Default::default()` (plus [`ClauseLocalState`]'s
//! per-clause reset for nested clauses). Home of the accumulator types
//! and the monotonic delta vocabulary the speculation tree cache
//! replays ([`PatternSideEffectFlags::delta_from`] /
//! [`PatternSideEffectFlags::absorb`]).

use super::Parser;
use crate::ParseResult;

/// Gives a plain all-`bool` accumulator its two monotone transports: the
/// `absorb` union and the `difference` (`after` minus `before`) the
/// speculation replay carries. The one home of that field-by-field rule
/// for [`QuantifierForms`], [`LabelMixFlags`] and
/// [`LabelSpecFacts`].
macro_rules! monotone_flags {
    ($ty:ty { $($field:ident),+ $(,)? }) => {
        impl $ty {
            /// Folds another accumulator's forms into this one.
            pub(super) fn absorb(&mut self, other: Self) {
                $(self.$field |= other.$field;)+
            }

            /// The difference `after` carries over `before`.
            pub(super) fn difference(before: &Self, after: &Self) -> Self {
                Self { $($field: after.$field && !before.$field),+ }
            }
        }
    };
}

/// The clause-local side-effect state: the accumulators whose reader
/// decides on **one literal clause's own parse** -- the spec facts
/// `parse_insert`'s single rejection reads (a pattern-position
/// colon-conjunction, parenthesised label-expression group or dynamic
/// atom is never allowed in INSERT; [`LabelSpecFacts`]), and the two
/// quantifier-mixing accumulators (checked per clause by `check_quantifier_mixing`). One
/// group, one discipline, stated once:
///
/// - reset at the start of **every** clause, nested included
///   ([`PatternSideEffectFlags::reset_clause_local`], called by
///   `parse_clause_at_current_depth`'s nested branch -- the outer branch
///   re-defaults the whole flags value), so no earlier clause of the
///   same subquery scope can feed them;
/// - saved and restored around every nested pattern context
///   (`Parser::with_subquery_body_isolated`,
///   `Parser::with_pattern_comprehension_body`), so an `EXISTS {}` /
///   `COUNT {}` / `COLLECT {}` body or a pattern comprehension's inner
///   pattern -- parsed in the middle of the enclosing clause's own
///   pattern -- neither feeds nor erases the enclosing clause's facts;
/// - carried as one `Copy` value by the speculation replay
///   ([`Self::delta_from`] / [`Self::absorb`]): every member is
///   monotone, carries the difference, and replays by union.
///
/// A field joins this group -- never a hand-maintained reset or
/// isolation list elsewhere. The scope-carried accumulators a subquery
/// body's clauses deliberately bubble into (read/write label mixing)
/// stay on [`PatternSideEffectFlags`], outside the group.
#[derive(Default, Clone, Copy)]
pub(super) struct ClauseLocalState {
    /// The facts of the **pattern-position label/type specs** of the
    /// clause currently being parsed -- the node pattern's label spec and
    /// the relationship bracket's type spec, the two call sites that
    /// promote a spec here (`note_pattern_spec_clause_local`). Only
    /// [`LabelSpecFacts::insert_rejection`] reads it. A label predicate
    /// reached through the expression grammar (a property map's `n1:A:B`
    /// or `n1:(Movie)` value) is not a specification and never lands here.
    pub(super) spec_facts: LabelSpecFacts,
    /// The quantifier forms seen anywhere in the clause currently being
    /// parsed. Neo4j rejects mixing the pre-GPM bracket quantifier
    /// (`[*min..max]`, including a bare `[*]`) with a GPM postfix/QPP
    /// quantifier (`->+`, `->*`, `->{m,n}`, `((...)...){m,n}`) *within the
    /// same clause* -- but not across separate clauses/statements (CIP-40
    /// quantifier-mixing.feature scenario 9 vs scenario 10), checked by
    /// [`Self::quantifier_mixing`] / `check_quantifier_mixing`.
    pub(super) quantifiers: QuantifierForms,
    /// Quantifier forms seen inside pattern comprehensions of the clause
    /// currently being parsed (accumulated across all of its
    /// comprehensions, including nested ones through
    /// [`Self::fold_pattern_context`]). A comprehension's inner pattern
    /// is its own pattern context: its quantifier forms never combine
    /// with the clause's own (a legacy `[:R*1..2]` inside a
    /// comprehension nested in a quantified path pattern's WHERE is
    /// legal, Neo4j QuantifiedPathPatternAcceptance "Pattern
    /// comprehension containing a variable-length relationship inside a
    /// QPP is allowed"), but two comprehensions in the same clause still
    /// combine with each other (CIP-40
    /// label-expression-mixing.feature scenario 13,
    /// quantifier-mixing.feature scenario 10) -- so these are a separate
    /// accumulator, checked separately from [`Self::quantifiers`].
    pub(super) comprehension_quantifiers: QuantifierForms,
}

impl ClauseLocalState {
    /// The transport twin of [`PatternSideEffectFlags::delta_from`]:
    /// every member is monotone and carries the difference
    /// (`after` minus `before`), replayed by [`Self::absorb`]'s union.
    pub(super) fn delta_from(before: &Self, after: &Self) -> Self {
        Self {
            spec_facts: LabelSpecFacts::difference(&before.spec_facts, &after.spec_facts),
            quantifiers: QuantifierForms::difference(&before.quantifiers, &after.quantifiers),
            comprehension_quantifiers: QuantifierForms::difference(
                &before.comprehension_quantifiers,
                &after.comprehension_quantifiers,
            ),
        }
    }

    /// The transport twin of [`PatternSideEffectFlags::absorb`]: every
    /// member unions.
    pub(super) fn absorb(&mut self, delta: &Self) {
        self.spec_facts.absorb(delta.spec_facts);
        self.quantifiers.absorb(delta.quantifiers);
        self.comprehension_quantifiers
            .absorb(delta.comprehension_quantifiers);
    }

    /// The INSERT spec-form rejection this clause-local state carries,
    /// if any ([`LabelSpecFacts::insert_rejection`]). The one reader is
    /// `parse_insert`'s single rejection branch.
    pub(super) fn insert_spec_rejection(&self) -> Option<&'static str> {
        self.spec_facts.insert_rejection()
    }

    /// The quantifier-mixing rejection this clause-local state carries,
    /// if any: the same authored message for either accumulator, the
    /// quantifier twin of [`LabelMixFlags::mixing`]'s shape. Read per
    /// clause by `check_quantifier_mixing` and by the subquery-body
    /// isolation.
    pub(super) fn quantifier_mixing(&self) -> Option<&'static str> {
        let mixed = self.quantifiers.mixed() || self.comprehension_quantifiers.mixed();
        mixed.then_some(
            "MixedQuantifiers: cannot mix the legacy bracket-syntax variable-length quantifier with a GPM postfix/QPP quantifier within the same clause",
        )
    }

    /// Folds a nested pattern context's body state back into this
    /// enclosing clause-local state: the quantifier members bubble into
    /// `comprehension_quantifiers` (two comprehensions of one clause --
    /// or a comprehension nested inside another's map expression --
    /// combine that way), and the spec-form facts drop (the body's
    /// pattern is not the enclosing clause's own). The one fold-back
    /// rule for nested pattern contexts, stated beside the fields it
    /// names.
    pub(super) fn fold_pattern_context(&mut self, body: &Self) {
        self.comprehension_quantifiers.absorb(body.quantifiers);
        self.comprehension_quantifiers
            .absorb(body.comprehension_quantifiers);
    }
}

/// The clause-level side-effect flags a pattern parse can set. Kept as one
/// `Copy` field on `Parser` (`Parser::side_effects`) so a speculative
/// `parse_pattern_path` probe snapshots and restores them by plain
/// assignment (see `pattern_comprehension_follows_equals`), and the
/// clause-start reset is a single `Default::default()` (plus the
/// [`ClauseLocalState`] group's per-clause reset for nested clauses).
#[derive(Default, Clone, Copy)]
pub(super) struct PatternSideEffectFlags {
    /// The clause-local group ([`ClauseLocalState`]): the accumulators
    /// whose reader decides on one literal clause's own parse, reset at
    /// every clause start and isolated from subquery-expression bodies.
    pub(super) clause_local: ClauseLocalState,
    /// The label-mixing forms seen by the read clauses accumulated in the
    /// current scope. Neo4j keeps the read side (MATCH/WITH/RETURN label
    /// predicates) and the write side (CREATE/INSERT; MERGE counts as both)
    /// apart: inside one `CALL { … }` body `MATCH (n:A:B)` followed by
    /// `CREATE (m IS B)` is legal, while two MATCHes (or a MERGE and a
    /// CREATE) mixing the forms are not. See `PatternSideEffectFlags::read_labels`.
    pub(super) read_labels: LabelMixFlags,
    /// The write side of the split described on [`Self::read_labels`].
    pub(super) write_labels: LabelMixFlags,
}

impl PatternSideEffectFlags {
    /// Resets the clause-local group ([`Self::clause_local`]) -- the
    /// accumulators whose reader decides on one literal clause's own
    /// parse -- so no earlier clause of the same subquery scope can feed
    /// them. Called by `parse_clause_at_current_depth`'s nested branch;
    /// the outer branch re-defaults the whole flags value. The
    /// scope-carried fields (`read_labels`, `write_labels`) deliberately
    /// keep their values.
    pub(super) fn reset_clause_local(&mut self) {
        self.clause_local = ClauseLocalState::default();
    }

    /// The side-effect delta of a parse that ran from `before` to
    /// `after`, for replay by a later parse of the same tokens
    /// ([`Self::absorb`]). The monotone fields carry the difference
    /// (`after` minus `before`, `LabelMixFlags::difference`); the
    /// clause-local group replays through its own
    /// [`ClauseLocalState::delta_from`], every member the same way.
    /// (`label_mix_target` is not one of these fields — the clause
    /// dispatcher owns it on the parser, and pattern parsing never
    /// changes it.)
    pub(super) fn delta_from(before: &Self, after: &Self) -> Self {
        Self {
            clause_local: ClauseLocalState::delta_from(&before.clause_local, &after.clause_local),
            read_labels: LabelMixFlags::difference(&before.read_labels, &after.read_labels),
            write_labels: LabelMixFlags::difference(&before.write_labels, &after.write_labels),
        }
    }

    /// Replays a footprint into the current accumulators (the commit-side
    /// twin of [`Self::delta_from`]). The monotone fields union — the
    /// parse's forms join whatever the context already holds; the
    /// clause-local group replays through its own
    /// [`ClauseLocalState::absorb`].
    pub(super) fn absorb(&mut self, delta: &Self) {
        self.clause_local.absorb(&delta.clause_local);
        self.read_labels.absorb(delta.read_labels);
        self.write_labels.absorb(delta.write_labels);
    }
}

/// The two quantifier syntaxes whose mixing Neo4j rejects within one clause.
#[derive(Default, Clone, Copy)]
pub(super) struct QuantifierForms {
    /// A legacy bracket-syntax variable-length quantifier (`[*min..max]`).
    pub(super) legacy_bracket: bool,
    /// A GPM postfix or QPP quantifier.
    pub(super) gpm_form: bool,
}

impl QuantifierForms {
    pub(super) fn mixed(self) -> bool {
        self.legacy_bracket && self.gpm_form
    }
}

monotone_flags!(QuantifierForms {
    legacy_bracket,
    gpm_form
});

/// The three label-expression forms whose mixing Neo4j rejects within one
/// clause (CIP-14/CIP-40).
#[derive(Default, Clone, Copy)]
pub(super) struct LabelMixFlags {
    /// A legacy multi-label colon-conjunction (`:A:B`).
    pub(super) legacy_conjunction: bool,
    /// A GQL label-expression symbol (`&`, `!`, `%`, a grouping paren, or
    /// `|` on a node).
    pub(super) gql_symbol: bool,
    /// A pattern-position `IS` label/type introducer (`(n IS A)`,
    /// `-[IS R]->`), even without any GQL symbol beside it.
    pub(super) is_introducer: bool,
}

impl LabelMixFlags {
    /// The rejection this set of forms triggers, if any. The GQL-symbol rule
    /// is reported before the `IS` rule, matching the reference engine's
    /// 42I10-before-42I29 precedence.
    pub(super) fn mixing(&self) -> Option<&'static str> {
        if self.legacy_conjunction && self.gql_symbol {
            return Some(
                "InvalidLabelExpression: mixing label expression symbols (|, &, !, and %) with colon (:) between labels is not allowed",
            );
        }
        if self.legacy_conjunction && self.is_introducer {
            return Some(
                "MixedIsAndColonConjunction: cannot mix the IS introducer with colon-conjunction within the same clause",
            );
        }
        None
    }
}

monotone_flags!(LabelMixFlags {
    legacy_conjunction,
    gql_symbol,
    is_introducer
});

/// The facts one label/type spec's grammar reports, all threaded through
/// the chain's sub-parse return values (rollback-safe by construction: a
/// rolled-back speculative sub-parse — the comprehension-WHERE pipe
/// ambiguity — dies with its output):
///
/// - `saw_paren_group`: the grammar saw a `(`/`[` group — a CREATE-only
///   form in pattern position, which INSERT rejects there.
/// - `saw_legacy_conjunction`: the grammar used the legacy colon-conjunction
///   shorthand (`:A:B`, or the mixed-label-syntax `:` operator) — the
///   other CREATE-only-in-pattern-position spelling INSERT rejects.
/// - `saw_dynamic_atom`: the grammar parsed a dynamic label/type atom
///   (`$(...)`, `$all(...)`, `$any(...)`) — the third CREATE-only
///   spelling INSERT rejects in pattern position.
/// - `saw_gql_symbol`: the grammar used a GQL-only symbol (`|`, `&`, `!`,
///   `%`, a group) — the within-one-expression mixing half of the
///   `mixed-label-syntax` opt-in's check; only committed symbols fold
///   it (a rolled-back pipe is not part of the expression).
///
/// Only the pattern-position call sites (`note_pattern_spec_clause_local`)
/// promote a spec's facts into [`ClauseLocalState::spec_facts`] -- every
/// field rides there, `saw_gql_symbol` included -- and
/// [`Self::insert_rejection`], `parse_insert`'s single rejection, reads
/// the three CREATE-only ones (`saw_legacy_conjunction`,
/// `saw_paren_group`, `saw_dynamic_atom`). The expression-grammar callers
/// (the `HasLabel` predicates) ignore the facts, keeping a grouped
/// predicate like `{active: n1:(Movie)}` legal in INSERT.
#[derive(Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
pub(super) struct LabelSpecFacts {
    pub(super) saw_paren_group: bool,
    pub(super) saw_legacy_conjunction: bool,
    pub(super) saw_dynamic_atom: bool,
    pub(super) saw_gql_symbol: bool,
}

// `absorb` is the chain's accumulator step; `difference` carries the
// clause-local copy through the speculation replay.
monotone_flags!(LabelSpecFacts {
    saw_paren_group,
    saw_legacy_conjunction,
    saw_dynamic_atom,
    saw_gql_symbol
});

impl LabelSpecFacts {
    /// The authored INSERT rejection, in fixed precedence:
    /// colon-conjunction, then parenthesised group, then dynamic atom;
    /// the full fact list and the `saw_gql_symbol` exclusion are on
    /// [`LabelSpecFacts`].
    pub(super) fn insert_rejection(&self) -> Option<&'static str> {
        if self.saw_legacy_conjunction {
            return Some(
                "42I54: Colon ':' conjunction is not allowed in INSERT. Use CREATE or conjunction with ampersand '&' instead.",
            );
        }
        if self.saw_paren_group {
            return Some("42I06: Invalid input '(', expected an identifier.");
        }
        if self.saw_dynamic_atom {
            return Some("42I06: Invalid input '$', expected an identifier.");
        }
        None
    }

    /// The within-one-expression rejection (the `mixed-label-syntax`
    /// opt-in's check), if any: colon-conjunction beside a GQL symbol.
    pub(super) fn within_expression_mixing_rejection(&self) -> Option<&'static str> {
        (self.saw_legacy_conjunction && self.saw_gql_symbol).then_some(
            "InvalidLabelExpression: cannot mix colon-conjunction with label expression symbols within one label expression",
        )
    }
}

/// Which accumulator(s) the label forms of the clause being parsed feed.
/// Neo4j keeps read clauses and write clauses apart when combining the forms
/// across the clauses of one subquery scope; MERGE is both, and a label
/// specification written by SET/REMOVE never joins either side.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum LabelMixTarget {
    #[default]
    None,
    Read,
    Write,
    Both,
}

impl<'a> Parser<'a> {
    /// Runs `body` with the clause-local group isolated from the
    /// enclosing clause: a nested pattern context's body -- a subquery
    /// expression's body (`EXISTS { ... }`, `COUNT { ... }`,
    /// `COLLECT { ... }`, either grammar form) -- is not part of the
    /// enclosing pattern, so the facts its own pattern and clauses parse
    /// must neither feed nor erase the enclosing clause's clause-local
    /// state. The body starts from a fresh group (the same reset a
    /// clause start performs) and its own quantifier mixing is checked
    /// before the state is discarded -- a full-statement body's clauses
    /// check themselves per clause (redundantly consistent here), while
    /// the bare-pattern form has no clause end and would otherwise lose
    /// the rejection. Restores the enclosing group on both the success
    /// and the error path.
    pub(super) fn with_subquery_body_isolated<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<T> {
        let (result, body_state) = self.clause_local_isolated(body);
        result.and_then(|out| {
            body_state
                .quantifier_mixing()
                .map_or(Ok(out), |message| Err(self.error(message)))
        })
    }

    /// The pattern-comprehension twin: the inner pattern runs isolated
    /// the same way, and its quantifier forms fold back through
    /// [`ClauseLocalState::fold_pattern_context`] -- a comprehension's
    /// forms never combine with the clause's own, but two
    /// comprehensions of one clause (or a comprehension nested inside
    /// another's map expression) still combine through the shared
    /// `comprehension_quantifiers` accumulator, whose per-clause check
    /// covers the body's own mixing.
    pub(super) fn with_pattern_comprehension_body<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<T> {
        let (result, body_state) = self.clause_local_isolated(body);
        result.inspect(|_| {
            self.side_effects
                .clause_local
                .fold_pattern_context(&body_state);
        })
    }

    /// The one core both isolation entries share: swap the clause-local
    /// group for a fresh one, run the body, capture the body's own
    /// end-state, restore the enclosing group — on both the success and
    /// the error path — and hand back the body's result with its state.
    fn clause_local_isolated<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> ParseResult<T>,
    ) -> (ParseResult<T>, ClauseLocalState) {
        let saved = self.side_effects.clause_local;
        self.side_effects.clause_local = ClauseLocalState::default();
        let result = body(self);
        let body_state = self.side_effects.clause_local;
        self.side_effects.clause_local = saved;
        (result, body_state)
    }
}
