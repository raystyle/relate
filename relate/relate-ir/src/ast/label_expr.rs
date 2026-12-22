//! The label expression vocabulary: [`LabelExpr`] — the complete
//! label/type expression a pattern element carries beside its retained
//! flat name list — with its static-conjunction and positive-base
//! derivations, arm classification, and the dynamic-atom quantifier.
//! Split from [`super::pattern`] so
//! the pattern model and the expression vocabulary stay one concern per
//! file; [`super`] re-exports every item, so the public path is
//! unchanged (`ast::call` and `ast::expr` set the same precedent).

use relate_names::SmallName;

use super::Expr;

#[derive(Debug, Clone, PartialEq)]
pub enum LabelExpr {
    Label(SmallName),
    Wildcard,
    Dynamic {
        expr: Box<Expr>,
        quantifier: DynamicLabelQuantifier,
    },
    Not(Box<LabelExpr>),
    And(Vec<LabelExpr>),
    Or(Vec<LabelExpr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynamicLabelQuantifier {
    Default,
    All,
    Any,
}

impl LabelExpr {
    /// Static conjunction: a single label or an `And`-chain of static
    /// conjunctions (a grouped operand such as `(A&B)&C` included) —
    /// exactly the shapes whose operand names
    /// [`static_conjunction_labels`](Self::static_conjunction_labels)
    /// yields, spelled here as the direct shape walk so the per-
    /// candidate question (`node_ok` asks it for every candidate)
    /// allocates nothing; the derivation materializes what this walk
    /// validates. The retained `labels` list of a lowered node pattern
    /// is populated from that derivation, so a consumer pairing the
    /// two (`node_ok`'s label arm, the executor's
    /// seek/fold/shortest-path guards) holds the full operand set for
    /// the grouped spelling exactly as for the flat one. A pattern
    /// merged from comma-separated MATCH parts also builds the grouped
    /// shape (`NodePattern::merged_with`), with the merged list carrying the same
    /// operands.
    pub fn is_static_conjunction(&self) -> bool {
        match self {
            LabelExpr::Label(_) => true,
            // An empty conjunction is not static, and the predicate is
            // the guard, not a producer invariant: the shape is
            // constructible, so this arm declines it (and
            // `static_conjunction_labels` likewise) rather than
            // trusting every producer not to build one.
            LabelExpr::And(items) => {
                !items.is_empty() && items.iter().all(LabelExpr::is_static_conjunction)
            }
            _ => false,
        }
    }

    /// A conjunction's operand names, read from the expression itself:
    /// one label, or the labels of a (possibly grouped) `And`-chain of
    /// plain labels, flattened recursively. `None` for every other
    /// shape — a disjunction, negation, wildcard or dynamic leaf
    /// anywhere, or the degenerate empty `And` — so an empty retained
    /// `labels` list means exactly one thing: the expression names no
    /// labels. The one derivation the retained `labels` list of a
    /// lowered node pattern is populated from, and the planner's label
    /// fold and the seeded count read directly.
    ///
    /// The derivation's own history: flattening leaf by leaf and
    /// comparing the collected labels against the item count used to
    /// accept `(A&B)&!(B&C)` as `{A, B}` (the inner `And` contributed
    /// two labels for one item), folding a pattern to those two labels
    /// and dropping the predicate — so the negation never applied. This
    /// fold declines on any non-label leaf instead of counting, so that
    /// shape answers `None`.
    pub fn static_conjunction_labels(&self) -> Option<Vec<SmallName>> {
        match self {
            LabelExpr::Label(label) => Some(vec![label.clone()]),
            LabelExpr::And(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    // One discrimination: the recursive call yields the
                    // single label, the flattened operands, or `None` for
                    // every leaf a conjunction cannot carry.
                    out.extend(item.static_conjunction_labels()?);
                }
                (!out.is_empty()).then_some(out)
            }
            _ => None,
        }
    }

    /// The positive required base: the plain-`Label` leaves of the
    /// expression's top-level `And` spine, grouped spellings flattened
    /// like flat ones — every name a node matching the expression
    /// carries whatever else the expression requires, so a label scan
    /// or an indexed seek keyed on the base answers a superset the
    /// per-candidate check narrows. A [`Not`](LabelExpr::Not),
    /// [`Or`](LabelExpr::Or), [`Wildcard`](LabelExpr::Wildcard) or
    /// [`Dynamic`](LabelExpr::Dynamic) subtree contributes nothing (an
    /// `And` under one is off the spine), and a top-level `Or` or `Not`
    /// answers an empty base: a bare disjunction keeps its per-arm
    /// serve, a bare negation the all-nodes tail. A static conjunction
    /// answers its own operand list — the base of an exact shape is
    /// the whole requirement — so the one derivation populates the
    /// retained `labels` list of a lowered node pattern
    /// ([`NodePattern::labels`](super::pattern::NodePattern::labels))
    /// for exact and mixed shapes alike.
    ///
    /// The base is a superset key, never the complete requirement: the
    /// exactness question stays
    /// [`is_static_conjunction`](Self::is_static_conjunction) and the
    /// by-name completeness question
    /// [`labels_serve_by_name`](super::pattern::NodePattern::labels_serve_by_name),
    /// so a consumer pairing the base with the per-candidate check
    /// answers the expression while a consumer treating the base as
    /// the whole requirement re-commits the dropped-negation history
    /// pinned above — `(A&B)&!(B&C)` answers `[A, B]` here, and the
    /// `!(B&C)` residual still applies per candidate.
    pub fn positive_base_labels(&self) -> Vec<SmallName> {
        fn spine(expr: &LabelExpr, out: &mut Vec<SmallName>) {
            match expr {
                LabelExpr::Label(label) => out.push(label.clone()),
                LabelExpr::And(items) => {
                    for item in items {
                        spine(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        spine(self, &mut out);
        out
    }

    /// The expression a plain name list denotes: one name a `Label`,
    /// more an `And` chain over them — the one constructor every fold
    /// that rebuilds a label requirement from resolved names reads
    /// (the planner's label fold, the seeded count's resolved dynamic
    /// labels), so a rebuilt requirement is spelled the same way
    /// whatever the fold: one label never re-emerges as `And([A])`,
    /// and many never as a grouped chain. `None` for an empty list —
    /// no requirement is denoted, and the caller states its own
    /// decline; the degenerate empty `And` is not a value this
    /// constructor can mint. Delegates each name to
    /// [`conjunction`](Self::conjunction), the items form.
    pub fn conjunction_of(names: impl IntoIterator<Item = SmallName>) -> Option<LabelExpr> {
        Self::conjunction(names.into_iter().map(LabelExpr::Label))
    }

    /// The conjunction over expression items — the items twin of
    /// [`conjunction_of`](Self::conjunction_of), which delegates its
    /// resolved names here: one item is the item itself (a lone leaf
    /// never re-emerges as `And([A])`), more are the flat chain.
    /// `None` for an empty iterator — no requirement is denoted, and
    /// the caller states its own decline; the degenerate empty `And`
    /// is not a value this constructor can mint. The one canonical
    /// arity policy every conjunction build over `LabelExpr` items
    /// reads — the planner's spine commit included — so the names
    /// form and the items form can never disagree about `And([A])`.
    pub fn conjunction(items: impl IntoIterator<Item = LabelExpr>) -> Option<LabelExpr> {
        // The three literal arities, read off the slice: no item is no
        // requirement (the caller states its own decline), one item is
        // itself (never `And([A])`), more are the flat chain.
        match items.into_iter().collect::<Vec<_>>().as_slice() {
            [] => None,
            [only] => Some(only.clone()),
            many => Some(LabelExpr::And(many.to_vec())),
        }
    }

    /// The per-arm borrowed views of a disjunction-bearing label
    /// expression (LABS-1083): the two shapes the planner's disjunction
    /// fold and the parsed `(p:A|B)` produce. `Or([A, B])` answers one
    /// view — empty base, disjuncts `[A, B]` — each disjunct its own arm;
    /// `And([C, Or([A, B])])` (the pattern's own conjunction carried
    /// beside the folded `Or`) answers base `[C]`, disjuncts `[A, B]` —
    /// every arm the shared conjunction plus one disjunct. Every arm is a
    /// static conjunction, and the union of the arms' conjunctions is
    /// equivalent to the expression, so a consumer that serves each arm's
    /// conjunction and unions the answers (deduplicated) serves the
    /// expression. `None` for everything else: no disjunction (a plain
    /// label or conjunction — the `or?` below declines it), a nested
    /// `Or`, an `And` of several `Or`s — a DNF a merged comma pattern
    /// does build (`NodePattern::merged_with` folds two disjunction-labelled nodes
    /// into one grouped `And`), and it declines to the walker here, or
    /// any wildcard, dynamic, or negated leaf. The arm-extraction twin
    /// of [`is_static_conjunction`](Self::is_static_conjunction):
    /// conjunction consumers read a node's retained `labels`, disjunction
    /// consumers read this.
    ///
    /// The views borrow: arm *i* is
    /// [`DisjunctionArms::arms`](DisjunctionArms::arms) — the base's names
    /// plus one disjunct, iterated over the expression's own names —
    /// never a per-disjunct `Vec` clone of the shared conjunction (the
    /// O(n·k) copies an owned per-arm answer would pay for an O(n+k)
    /// expression).
    pub fn static_disjunction_arms(&self) -> Option<DisjunctionArms<'_>> {
        // The shared conjunction every arm carries: empty under a bare
        // `Or`, the `And`'s plain labels beside a folded one. The `Or`
        // is the discriminant: the shape validates first — a plain
        // conjunction (the common shape) carries no `Or` and declines
        // before any base list is built; a second `Or` is a DNF this
        // classification declines — then the base collects from the
        // plain labels around it.
        let (base, items): (Vec<&SmallName>, &[LabelExpr]) = match self {
            LabelExpr::Or(items) => (Vec::new(), items),
            LabelExpr::And(items) => {
                let mut or = None;
                for item in items {
                    match item {
                        LabelExpr::Or(or_items) if or.is_none() => or = Some(or_items.as_slice()),
                        LabelExpr::Label(_) => {}
                        _ => return None,
                    }
                }
                let Some(or_items) = or else {
                    // A plain conjunction carries no `Or`: declined
                    // with nothing built.
                    return None;
                };
                // The base collects from the `And`'s own items — the
                // plain labels around the one `Or`.
                let mut base: Vec<&SmallName> = Vec::new();
                for item in items {
                    if let LabelExpr::Label(label) = item {
                        base.push(label);
                    }
                }
                (base, or_items)
            }
            _ => return None,
        };
        // The degenerate empty `Or` is constructible (the conjunction
        // classifier's twin decline) and answers no arm.
        if items.is_empty() {
            return None;
        }
        // Every disjunct a plain label — a nested `Or`, wildcard, dynamic,
        // or negated leaf declines the whole classification. The disjuncts
        // collect as borrowed names (never a per-disjunct `Vec` clone of
        // the base); each arm is the base plus one of these, composed per
        // consumer use by [`DisjunctionArms::arms`].
        let disjuncts: Option<Vec<&SmallName>> = items
            .iter()
            .map(|item| match item {
                LabelExpr::Label(label) => Some(label),
                _ => None,
            })
            .collect();
        Some(DisjunctionArms {
            base,
            disjuncts: disjuncts?,
        })
    }

    /// Whether the label expression contains no [`LabelExpr::Dynamic`] leaf
    /// anywhere (contrasting with [`Self::is_static_conjunction`], which also
    /// excludes negation, disjunction, and wildcards). Evaluating a
    /// dynamic-free expression reads only the element's labels or type and
    /// never evaluates an arbitrary expression or raises on dynamic label
    /// validation.
    pub fn is_dynamic_free(&self) -> bool {
        match self {
            Self::Label(_) | Self::Wildcard => true,
            Self::Dynamic { .. } => false,
            Self::Not(inner) => inner.is_dynamic_free(),
            Self::And(items) | Self::Or(items) => items.iter().all(Self::is_dynamic_free),
        }
    }

    /// Whether a disjunction sits anywhere in the expression — a
    /// top-level `Or`, one on an `And` spine, or one nested deeper
    /// under a negation or a grouping. The disjunction fold's decline
    /// predicate: conjoining a second `Or` onto an expression that
    /// already carries one composes the DNF
    /// [`static_disjunction_arms`](Self::static_disjunction_arms)
    /// declines, losing the per-arm serve the requirement's one `Or`
    /// carries, so the planner keeps the second predicate in the
    /// `WHERE` clause instead. Homed on the model beside the
    /// classifier it is defined against — the one spelling, never a
    /// caller's fourth walk over the vocabulary.
    pub fn carries_disjunction(&self) -> bool {
        match self {
            Self::Or(_) => true,
            Self::And(items) => items.iter().any(Self::carries_disjunction),
            Self::Not(inner) => inner.carries_disjunction(),
            _ => false,
        }
    }
}

/// The borrowed per-arm views of a disjunction-bearing label expression
/// (LABS-1083): the shared conjunction base every arm carries (empty
/// under a bare `Or`) and the disjunct labels — arm *i* is the base plus
/// disjunct *i*. Constructed only by
/// [`LabelExpr::static_disjunction_arms`](LabelExpr::static_disjunction_arms)
/// and [`DisjunctionArms::single`](Self::single) (the single-label view
/// the keyed narration unifies with the disjunction's arms); the arms
/// borrow the expression's own names, so serving them costs no
/// per-disjunct clone of the shared conjunction.
#[derive(Debug, Clone, PartialEq)]
pub struct DisjunctionArms<'a> {
    /// The shared conjunction labels every arm carries.
    base: Vec<&'a SmallName>,
    /// The disjunct labels — one per arm: arm *i* is `base` plus
    /// `disjuncts[i]`.
    disjuncts: Vec<&'a SmallName>,
}

impl<'a> DisjunctionArms<'a> {
    /// The single-label arm: one arm, no shared base — the view shape a
    /// lone static label and a disjunction's arms read through alike, so
    /// a consumer that serves per arm serves both without a second
    /// spelling (LABS-1083's keyed narration unifies them).
    pub fn single(label: &'a SmallName) -> Self {
        DisjunctionArms {
            base: Vec::new(),
            disjuncts: vec![label],
        }
    }

    /// The shared conjunction labels every arm carries — empty under a
    /// bare `Or`, the `And`'s plain labels beside a folded one.
    pub fn base(&self) -> &[&'a SmallName] {
        &self.base
    }

    /// The disjunct labels, statement order — arm *i* is
    /// [`base`](Self::base) plus `disjuncts()[i]`; the arm count a
    /// capacity hint reads is `disjuncts().len()` (the arms are
    /// iterated, not indexed).
    pub fn disjuncts(&self) -> &[&'a SmallName] {
        &self.disjuncts
    }

    /// Every arm's labels, one iterator per arm — each arm is the shared
    /// base plus one disjunct, iterated over the expression's own
    /// borrowed names, never a per-disjunct `Vec`. The natural
    /// iteration protocol: no unchecked arm index for a consumer
    /// pattern whose only shape is "every arm".
    pub fn arms(&self) -> impl Iterator<Item = impl Iterator<Item = &'a SmallName> + '_> + '_ {
        self.disjuncts
            .iter()
            .map(|disjunct| self.base.iter().copied().chain(std::iter::once(*disjunct)))
    }
}

#[cfg(test)]
mod tests {
    //! LABS-1083's arm-classifier pins: the two fold shapes answer their
    //! per-arm views (base plus one disjunct each, borrowed), and every
    //! other shape declines — the same decline vocabulary
    //! `is_static_conjunction` keeps for its shapes. The `LabelExpr`
    //! leaf fixtures come from the shared `label_expr_fixtures` kit,
    //! the one spelling this suite and the pattern suite
    //! (`pattern_test`) build their subjects from.

    use super::super::label_expr_fixtures::{dynamic, label};
    use super::{DisjunctionArms, LabelExpr, SmallName};

    /// Operand names rendered for comparison — the one conversion every
    /// name assertion in this module reads, `rendered`'s arms included.
    fn names<'a>(labels: impl Iterator<Item = &'a SmallName>) -> Vec<String> {
        labels.map(|label| label.to_string()).collect()
    }

    /// One view's arms, each arm's names rendered and collected — the
    /// readable form the assertions compare.
    fn rendered(arms: &DisjunctionArms<'_>) -> Vec<Vec<String>> {
        arms.arms().map(names).collect()
    }

    /// The one vocabulary table: every static-conjunction shape and
    /// every shape that declines it, each row asserting the derivation
    /// (`static_conjunction_labels` — grouped and flat flattened alike)
    /// and the predicate it answers (`is_static_conjunction` is exactly
    /// the fold yielding names), so the vocabulary is enumerated once
    /// and the two facts cannot drift apart.
    #[test]
    fn the_conjunction_vocabulary_answers_its_derivation() {
        let rows: Vec<(LabelExpr, Option<Vec<&str>>)> = vec![
            (label("A"), Some(vec!["A"])),
            (
                LabelExpr::And(vec![label("A"), label("B")]),
                Some(vec!["A", "B"]),
            ),
            // Both grouped spellings flatten into the one flat chain.
            (
                LabelExpr::And(vec![
                    LabelExpr::And(vec![label("A"), label("B")]),
                    label("C"),
                ]),
                Some(vec!["A", "B", "C"]),
            ),
            (
                LabelExpr::And(vec![
                    label("A"),
                    LabelExpr::And(vec![label("B"), label("C")]),
                ]),
                Some(vec!["A", "B", "C"]),
            ),
            // Every declining shape: the degenerate empty chain, a
            // disjunction, negation, wildcard, and a leaf a conjunction
            // cannot carry.
            (LabelExpr::And(Vec::new()), None),
            (LabelExpr::Or(vec![label("A"), label("B")]), None),
            (LabelExpr::Not(Box::new(label("A"))), None),
            (LabelExpr::Wildcard, None),
            (
                LabelExpr::And(vec![
                    label("A"),
                    LabelExpr::Or(vec![label("B"), label("C")]),
                ]),
                None,
            ),
        ];
        for (expr, want) in rows {
            let actual = expr
                .static_conjunction_labels()
                .map(|labels| names(labels.iter()));
            let want = want.map(|want| want.into_iter().map(str::to_string).collect());
            assert_eq!(actual, want, "{expr:?}");
            assert_eq!(
                expr.is_static_conjunction(),
                want.is_some(),
                "{expr:?}: the predicate is exactly the derivation yielding names"
            );
        }
    }

    /// The positive-base table: every shape's base — the plain-`Label`
    /// leaves of the `And` spine, grouped spellings flattened — beside
    /// its exactness, so each row pins the base and the fact a
    /// non-empty base never implies it. The exact rows pin the
    /// invariant the lowering reads: a static conjunction's base is its
    /// own operand list, so the one derivation serves exact and mixed
    /// shapes alike.
    #[test]
    fn the_positive_base_table_answers_its_derivation() {
        let rows: Vec<(LabelExpr, Vec<&str>, bool)> = vec![
            (label("A"), vec!["A"], true),
            (
                LabelExpr::And(vec![label("A"), label("B")]),
                vec!["A", "B"],
                true,
            ),
            (
                LabelExpr::And(vec![
                    LabelExpr::And(vec![label("A"), label("B")]),
                    label("C"),
                ]),
                vec!["A", "B", "C"],
                true,
            ),
            // The issue's shape: the spine's plain leaf is the base, the
            // negated subtree contributes nothing.
            (
                LabelExpr::And(vec![
                    label("Cell"),
                    LabelExpr::Not(Box::new(label("Symbol"))),
                ]),
                vec!["Cell"],
                false,
            ),
            // A disjunct beside a plain leaf: the Or contributes nothing.
            (
                LabelExpr::And(vec![
                    LabelExpr::Or(vec![label("A"), label("B")]),
                    label("C"),
                ]),
                vec!["C"],
                false,
            ),
            // The pinned anti-pattern: the grouped spine keeps A and B,
            // the negated subtree nothing, exactness false.
            (
                LabelExpr::And(vec![
                    LabelExpr::And(vec![label("A"), label("B")]),
                    LabelExpr::Not(Box::new(LabelExpr::And(vec![label("B"), label("C")]))),
                ]),
                vec!["A", "B"],
                false,
            ),
            // Top-level Or and Not answer an empty base.
            (LabelExpr::Not(Box::new(label("Symbol"))), Vec::new(), false),
            (
                LabelExpr::Or(vec![label("A"), label("B")]),
                Vec::new(),
                false,
            ),
            // An And off the spine — under a Not or an Or — contributes
            // nothing.
            (
                LabelExpr::Not(Box::new(LabelExpr::And(vec![label("B"), label("C")]))),
                Vec::new(),
                false,
            ),
            (
                LabelExpr::Or(vec![
                    label("A"),
                    LabelExpr::And(vec![label("B"), label("C")]),
                ]),
                Vec::new(),
                false,
            ),
            // Wildcard, dynamic, and the degenerate empty chain.
            (LabelExpr::Wildcard, Vec::new(), false),
            (dynamic(), Vec::new(), false),
            (LabelExpr::And(Vec::new()), Vec::new(), false),
        ];
        for (expr, want, exact) in rows {
            let want: Vec<String> = want.into_iter().map(str::to_string).collect();
            assert_eq!(names(expr.positive_base_labels().iter()), want, "{expr:?}");
            assert_eq!(
                expr.is_static_conjunction(),
                exact,
                "{expr:?}: a base never implies exactness"
            );
            if exact {
                assert_eq!(
                    expr.positive_base_labels(),
                    expr.static_conjunction_labels()
                        .expect("exactness is the derivation yielding names"),
                    "{expr:?}: a static conjunction's base is its own operand list"
                );
            }
        }
    }

    /// The two fold shapes answer their per-arm views: a bare `Or` is one
    /// arm per disjunct over no shared base, and an `And` carrying the
    /// pattern's own conjunction beside the folded `Or` is every arm that
    /// base plus one disjunct — the union of the arms equivalent to the
    /// expression.
    #[test]
    fn the_fold_shapes_answer_their_per_arm_views() {
        let bare = LabelExpr::Or(vec![label("Model"), label("Source")]);
        let arms = bare.static_disjunction_arms().expect("the bare Or folds");
        assert_eq!(
            rendered(&arms),
            vec![vec!["Model".to_string()], vec!["Source".to_string()]]
        );
        assert!(arms.base().is_empty());
        assert_eq!(arms.disjuncts().len(), 2);

        let nested = LabelExpr::And(vec![
            label("C"),
            LabelExpr::Or(vec![label("A"), label("B")]),
        ]);
        let arms = nested.static_disjunction_arms().expect("the And folds");
        assert_eq!(
            rendered(&arms),
            vec![
                vec!["C".to_string(), "A".to_string()],
                vec!["C".to_string(), "B".to_string()]
            ]
        );
        assert_eq!(
            arms.base(),
            vec![&SmallName::from_name("C")],
            "the shared conjunction every arm carries"
        );
    }

    /// Everything else declines: no disjunction (a plain label or
    /// conjunction), a nested `Or`, an `And` of several `Or`s, an empty
    /// `Or`, and any wildcard, dynamic, or negated leaf.
    #[test]
    fn every_other_shape_declines() {
        assert!(label("A").static_disjunction_arms().is_none());
        assert!(LabelExpr::And(vec![label("A"), label("B")])
            .static_disjunction_arms()
            .is_none());
        // A nested Or: the disjunct is not a plain label.
        let nested = LabelExpr::Or(vec![
            label("A"),
            LabelExpr::Or(vec![label("B"), label("C")]),
        ]);
        assert!(nested.static_disjunction_arms().is_none());
        // An And of two Ors: a DNF no producer builds.
        let dnf = LabelExpr::And(vec![
            LabelExpr::Or(vec![label("A"), label("B")]),
            LabelExpr::Or(vec![label("C"), label("D")]),
        ]);
        assert!(dnf.static_disjunction_arms().is_none());
        // An empty Or is constructible and answers no arm.
        assert!(LabelExpr::Or(Vec::new())
            .static_disjunction_arms()
            .is_none());
        // Wildcard and negated leaves decline the whole classification.
        let wild = LabelExpr::Or(vec![label("A"), LabelExpr::Wildcard]);
        assert!(wild.static_disjunction_arms().is_none());
        let negated = LabelExpr::Or(vec![label("A"), LabelExpr::Not(Box::new(label("B")))]);
        assert!(negated.static_disjunction_arms().is_none());
        assert!(LabelExpr::Wildcard.static_disjunction_arms().is_none());
    }

    /// The single-label arm: one arm, no shared base — the same view shape
    /// a lone label and a disjunction's arms read through.
    #[test]
    fn the_single_label_view_answers_one_arm() {
        let name = SmallName::from_name("Model");
        let arms = DisjunctionArms::single(&name);
        assert_eq!(rendered(&arms), vec![vec!["Model".to_string()]]);
        assert!(arms.base().is_empty());
        assert_eq!(arms.disjuncts(), vec![&name]);
    }
}
