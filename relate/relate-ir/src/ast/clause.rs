//! The clause vocabulary: [`Clause`], the small types its variants carry
//! ([`SearchClause`], [`DropIndexTarget`], [`ProjectionSlots`]) and the
//! [`Clause`] impl — split from [`super`] so the statement/clause
//! vocabulary stays one concern per file; [`super`] re-exports every
//! item, so the public path is unchanged (`ast::expr` sets the same
//! precedent).

use relate_core::{HasSpan, SourceSpan, Span};

use super::{
    body_descent, CallArgs, CallOrigin, CallScope, Expr, InTransactions, MatchMode, OrderItem,
    PathPattern, Projection, Query, RemoveItem, SearchSpec, SetItem, SmallName, WithOrigin,
    YieldItems,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Clause {
    /// Relate's rich catalog/admin AST, retained losslessly by the
    /// Relate front-end and executed against Relate metadata.
    Catalog(Box<relate_parser::Clause>),
    Match {
        optional: bool,
        match_mode: MatchMode,
        patterns: Vec<PathPattern>,
        where_clause: Option<Expr>,
        /// `USING INDEX [SEEK]` hints, carried for the plan-time
        /// notification that reports a hint no catalog index can serve
        /// (`01N31`, ADR-0363); the planner itself steers nothing by them.
        using_index: Vec<relate_parser::IndexHint>,
        /// `USING JOIN ON` hints, carried for the same purpose: the
        /// planner never fulfils one, so the `01N30` notification reports
        /// each.
        using_join: Vec<relate_parser::JoinHint>,
        /// CIP-224/CIP-240 vector index search attached to this MATCH.
        search: Option<Box<SearchClause>>,
    },
    Create {
        patterns: Vec<PathPattern>,
        span: SourceSpan,
    },
    Merge {
        pattern: PathPattern,
        on_create: Vec<SetItem>,
        on_match: Vec<SetItem>,
        span: SourceSpan,
    },
    Call {
        name: SmallName,
        args: CallArgs,
        yield_items: YieldItems,
        optional: bool,
        where_clause: Option<Expr>,
        span: SourceSpan,
    },
    Delete {
        detach: bool,
        expressions: Vec<Expr>,
        span: SourceSpan,
    },
    Set {
        items: Vec<SetItem>,
        span: SourceSpan,
    },
    Remove {
        items: Vec<RemoveItem>,
        span: SourceSpan,
    },
    With {
        distinct: bool,
        /// CIP-236: explicit grouping keys (Some(vec![]) = `GROUP BY ()`
        /// empty set; None = infer from the non-aggregating items).
        group_by: Option<Vec<Expr>>,
        items: Vec<Projection>,
        order: Vec<OrderItem>,
        skip: Option<Expr>,
        limit: Option<Expr>,
        where_clause: Option<Expr>,
        origin: WithOrigin,
    },
    Unwind {
        expression: Expr,
        alias: SmallName,
    },
    Return {
        distinct: bool,
        /// CIP-236 explicit grouping keys (same encoding as `With`).
        group_by: Option<Vec<Expr>>,
        items: Vec<Projection>,
        order: Vec<OrderItem>,
        skip: Option<Expr>,
        limit: Option<Expr>,
    },
    /// Named `(label, property)` catalog entry (ADR-0040).
    CreateIndex {
        name: Option<String>,
        if_not_exists: bool,
        label: SmallName,
        property: SmallName,
    },
    DropIndex {
        if_exists: bool,
        target: DropIndexTarget,
    },
    ShowIndexes,
    /// CIP-140: terminal empty projection (0 columns).
    Finish,
    /// `LOAD CSV [WITH HEADERS] FROM … AS …`.
    LoadCsv {
        with_headers: bool,
        url: Expr,
        variable: SmallName,
        field_terminator: Option<String>,
    },
    /// `CALL { … }` / `OPTIONAL CALL { … }` (CIP-141 / CIP-32).
    CallSubquery {
        query: Box<Query>,
        optional: bool,
        scope: CallScope,
        in_transactions: Option<InTransactions>,
        origin: CallOrigin,
    },
    /// CIP-135 top-level WHEN/THEN/ELSE.
    Conditional {
        branches: Vec<(Expr, Query)>,
        else_query: Option<Box<Query>>,
    },
    /// Updating FOREACH loop.
    Foreach {
        variable: SmallName,
        list: Expr,
        clauses: Vec<Clause>,
        span: SourceSpan,
    },
    /// Single-graph runtime: validates scope, then acts as a no-op.
    Use {
        graph: Expr,
    },
}

impl HasSpan for Clause {
    fn span(&self) -> Option<Span> {
        match self {
            Clause::Catalog(c) => c.span(),
            Clause::Create { span, .. }
            | Clause::Merge { span, .. }
            | Clause::Call { span, .. }
            | Clause::Delete { span, .. }
            | Clause::Set { span, .. }
            | Clause::Remove { span, .. }
            | Clause::Foreach { span, .. } => span.0,
            Clause::Match { .. }
            | Clause::With { .. }
            | Clause::Unwind { .. }
            | Clause::Return { .. }
            | Clause::CreateIndex { .. }
            | Clause::DropIndex { .. }
            | Clause::ShowIndexes
            | Clause::Finish
            | Clause::LoadCsv { .. }
            | Clause::CallSubquery { .. }
            | Clause::Conditional { .. }
            | Clause::Use { .. } => None,
        }
    }
}

/// Native Relate representation of a SEARCH subclause (CIP-224, the
/// `<source specification clause>` extension).
#[derive(Debug, Clone, PartialEq)]
pub struct SearchClause {
    pub binding_var: SmallName,
    /// `<source specification clause>`: one index search, or a
    /// `COMBINE` of two or more weighted sources fused with WRRF.
    pub spec: SearchSpec,
    pub score_var: Option<SmallName>,
    /// The outer WHERE's score-referencing conjuncts, split from the
    /// MATCH's `where_clause` at lowering (ADR-0678's window rule): the
    /// entity-side conjuncts stay in the MATCH's `where_clause` — they
    /// restrict the candidate set the SKIP/LIMIT window pages over —
    /// while these post-filter the kept rows, because the score is a
    /// product of the ranking itself and cannot join the index-side
    /// filter. `None` whenever the clause carries no score variable, or
    /// a WHERE that never reads it.
    pub post_where: Option<Expr>,
}

/// `DROP INDEX name` or `DROP INDEX ON :Label(prop)` (ADR-0040).
#[derive(Debug, Clone, PartialEq)]
pub enum DropIndexTarget {
    Name(String),
    Schema {
        label: SmallName,
        property: SmallName,
    },
}

/// The body of a modifier-free `WITH` ([`Clause::modifier_free_with`]).
#[derive(Debug, Clone, Copy)]
pub struct WithBody<'a> {
    pub items: &'a [Projection],
    pub where_clause: Option<&'a Expr>,
}

impl Clause {
    /// The `UNWIND` source expression, mutable — the one seam the
    /// hoist's apply step writes through (REL8-3263/REL8-3284).
    pub fn unwind_source_mut(&mut self) -> Option<&mut Expr> {
        match self {
            Clause::Unwind { expression, .. } => Some(expression),
            _ => None,
        }
    }

    /// Whether this clause projects `*` (expanding the whole scope).
    pub fn projects_star(&self) -> bool {
        match self {
            Clause::Return { items, .. } | Clause::With { items, .. } => {
                items.iter().any(|it| matches!(it.expr, Expr::Star))
            }
            _ => false,
        }
    }

    /// The items and optional `WHERE` of a `WITH` that carries no other
    /// modifier (no `DISTINCT`, `GROUP BY`, `ORDER BY`, `SKIP` or `LIMIT`),
    /// or `None` — the one reading of that shape.
    pub fn modifier_free_with(&self) -> Option<WithBody<'_>> {
        let Clause::With {
            distinct: false,
            group_by: None,
            items,
            order,
            skip: None,
            limit: None,
            where_clause,
            ..
        } = self
        else {
            return None;
        };
        order.is_empty().then_some(WithBody {
            items,
            where_clause: where_clause.as_ref(),
        })
    }

    /// A [`Self::modifier_free_with`] whose every item passes its scope
    /// through ([`Projection::pass_through`]): the `WITH` only filters.
    pub fn pass_through_with(&self) -> Option<WithBody<'_>> {
        let body = self.modifier_free_with()?;
        body.items
            .iter()
            .all(|item| item.pass_through().is_some())
            .then_some(body)
    }

    /// [`Self::modifier_free_with`]'s items when the `WITH` also has no
    /// `WHERE`, else `None`: a `WITH` carrying no modifier at all.
    pub fn modifier_free_with_items(&self) -> Option<&[Projection]> {
        let body = self.modifier_free_with()?;
        body.where_clause.is_none().then_some(body.items)
    }

    /// The body of a `CALL { … } IN TRANSACTIONS` clause, `None` on every
    /// other clause — the one reading of the batched form's body, so the
    /// planner's in-transactions classifiers (`clause_is_in_transactions`)
    /// and the plan tree's body-children rule both derive it here rather
    /// than re-matching the variant.
    pub fn in_transactions_body(&self) -> Option<&Query> {
        match self {
            Clause::CallSubquery {
                query,
                in_transactions: Some(_),
                ..
            } => Some(query),
            _ => None,
        }
    }

    /// The queries a clause's plan renders as body-role children — the one
    /// reading the plan tree's body rule derives from: a `CALL { … }`
    /// body, batched or plain, and a top-level conditional's `WHEN`
    /// branches in written order followed by its `ELSE`; empty on every
    /// other clause.
    pub fn plan_body_queries(&self) -> Vec<&Query> {
        match self {
            Clause::CallSubquery { query, .. } => vec![query],
            Clause::Conditional {
                branches,
                else_query,
            } => body_descent::conditional_arm_queries(branches, else_query.as_deref()).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether this clause is a void procedure call by its written tail —
    /// a `CALL` with no `YIELD`. The compile-time 42N25 check rejects a
    /// non-void call without `YIELD` anywhere inside a query — top-level
    /// parts and every nested body alike — so a written tail without
    /// `YIELD` always denotes the void call and no reader of this fact
    /// needs a registry lookup. The one spelling of the void-tail fact:
    /// the executor's concluding-clause decision (its `Call` arm's
    /// seeding answer), the expression-subquery row fold
    /// (`subquery_eval`), and the planner's conditional arm
    /// classification all derive it here rather than re-reading
    /// `YieldItems::has_yield`.
    pub fn is_void_call(&self) -> bool {
        matches!(
            self,
            Clause::Call { yield_items, .. } if !yield_items.has_yield()
        )
    }

    /// Projected items of a `WITH` or `RETURN` clause, or `None` on every
    /// other clause — projected from [`Self::projection_slots`] so projection
    /// clause recognition stays in one place.
    pub fn projection_items(&self) -> Option<&[Projection]> {
        self.projection_slots().map(|slots| slots.items)
    }

    /// Borrowed expression slots shared by `WITH` and `RETURN` projection
    /// clauses, or `None` on every other clause — the one projection-slot
    /// view backing `walk_query`'s projection descent.
    pub(crate) fn projection_slots(&self) -> Option<ProjectionSlots<'_>> {
        match self {
            Clause::With {
                items,
                group_by,
                order,
                skip,
                limit,
                where_clause,
                ..
            } => Some(ProjectionSlots {
                items,
                group_by: group_by.as_deref(),
                order,
                skip: skip.as_ref(),
                limit: limit.as_ref(),
                where_clause: where_clause.as_ref(),
            }),
            Clause::Return {
                items,
                group_by,
                order,
                skip,
                limit,
                ..
            } => Some(ProjectionSlots {
                items,
                group_by: group_by.as_deref(),
                order,
                skip: skip.as_ref(),
                limit: limit.as_ref(),
                where_clause: None,
            }),
            _ => None,
        }
    }

    /// The clause-level plain-`MATCH` gate, admitting an optional `WHERE`:
    /// a non-optional `MATCH` in the default relationship mode, no `SEARCH`.
    /// The pattern-level gates stay with each caller.
    pub fn plain_match_with_where(&self) -> Option<PlainMatch<'_>> {
        let Clause::Match {
            optional: false,
            match_mode: MatchMode::DifferentRelationships,
            patterns,
            where_clause,
            search: None,
            using_index,
            using_join,
        } = self
        else {
            return None;
        };
        Some(PlainMatch {
            patterns,
            where_clause: where_clause.as_ref(),
            hinted: !using_index.is_empty() || !using_join.is_empty(),
        })
    }

    /// The clause-level plain-`MATCH` gate: a non-optional `MATCH` in the
    /// default relationship mode, no `WHERE`, no `SEARCH`. The pattern-level
    /// gates stay with each caller.
    pub fn plain_match(&self) -> Option<PlainMatch<'_>> {
        self.plain_match_with_where()
            .filter(|p| p.where_clause.is_none())
    }
}

/// A plain `MATCH` clause ([`Clause::plain_match_with_where`]): its patterns,
/// optional `WHERE`, and whether it carries `USING INDEX` / `USING JOIN` hints
/// (a facet: the executor's recognizers ignore hints, the scan-order rewrite
/// refuses them).
#[derive(Debug, Clone, Copy)]
pub struct PlainMatch<'a> {
    pub patterns: &'a [PathPattern],
    pub where_clause: Option<&'a Expr>,
    pub hinted: bool,
}

impl<'a> PlainMatch<'a> {
    /// The clause's `WHERE` as a 0- or 1-element slice.
    pub fn where_slice(&self) -> &'a [Expr] {
        match self.where_clause {
            Some(expr) => std::slice::from_ref(expr),
            None => &[],
        }
    }
}

/// Borrowed expression slots of a `WITH` or `RETURN` projection clause,
/// returned by [`Clause::projection_slots`].
#[derive(Clone, Copy)]
pub(crate) struct ProjectionSlots<'a> {
    pub(crate) items: &'a [Projection],
    pub(crate) group_by: Option<&'a [Expr]>,
    pub(crate) order: &'a [OrderItem],
    pub(crate) skip: Option<&'a Expr>,
    pub(crate) limit: Option<&'a Expr>,
    pub(crate) where_clause: Option<&'a Expr>,
}
