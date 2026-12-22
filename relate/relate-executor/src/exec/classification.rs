//! A `RETURN`/`WITH` projection's classification — the decided shape and
//! the per-clause plan every projection path consults. Split out of
//! `project.rs` so the merge paths, the post-merge tail and the
//! dispatcher's fold slots all read it *downward*: the classification is
//! read by `project` and by `post_merge` — which owns the landing
//! container and the tail — and reads neither of them back.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};

use relate_core::{Error, Result, Value};

use crate::eval::{is_agg_expr, ClosedSlot};
use crate::overlay::ExecGraph;
use crate::row::Row;
use relate_ir::{Clause, Expr, OrderItem, Projection};

use super::aggregate::{is_implicitly_keyless, EmptyKeylessAgg, GroupSubclauses};
use super::order::{resolve_page_bounds, OrderKeys, PageBounds};
use super::scope::{has_star_item, is_star_item, projection_names};

/// Whether a projection clause is an intermediate `WITH` or a terminal
/// `RETURN`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectionKind {
    With,
    Return,
}

/// One projection's (`RETURN` / `WITH`) borrowed field bundle, so helpers
/// over a projection read named fields instead of positional parameters
/// (three of which are the identical `&Option<Expr>`). `where_clause` is
/// `None` for `RETURN`, the `WITH`'s own filter otherwise.
#[derive(Clone, Copy)]
pub(crate) struct ProjectionFields<'a> {
    pub kind: ProjectionKind,
    pub distinct: bool,
    pub items: &'a [Projection],
    pub group_by: Option<&'a [Expr]>,
    pub order: &'a [OrderItem],
    pub skip: Option<&'a Expr>,
    pub limit: Option<&'a Expr>,
    pub where_clause: Option<&'a Expr>,
}

impl<'a> ProjectionFields<'a> {
    /// The one `RETURN`/`WITH` field extraction: the clause's projection
    /// fields in the shapes every consumer reads (group-by keys and the
    /// optional expressions as borrows), `None` for any other clause. All
    /// cap/sink/liveness sites consult this instead of re-destructuring the
    /// same seven fields.
    pub(crate) fn from_clause(clause: &'a Clause) -> Option<Self> {
        let (kind, distinct, group_by, items, order, skip, limit, where_clause) = match clause {
            Clause::Return {
                distinct,
                group_by,
                items,
                order,
                skip,
                limit,
            } => (
                ProjectionKind::Return,
                *distinct,
                group_by,
                items,
                order,
                skip,
                limit,
                None,
            ),
            Clause::With {
                distinct,
                group_by,
                items,
                order,
                skip,
                limit,
                where_clause,
                ..
            } => (
                ProjectionKind::With,
                *distinct,
                group_by,
                items,
                order,
                skip,
                limit,
                where_clause.as_ref(),
            ),
            _ => return None,
        };
        Some(Self {
            kind,
            distinct,
            items,
            group_by: group_by.as_deref(),
            order,
            skip: skip.as_ref(),
            limit: limit.as_ref(),
            where_clause,
        })
    }

    /// Whether an `ORDER BY` key or the `WITH` filter aggregates: the
    /// aggregating subclauses, which make a `DISTINCT` projection
    /// aggregating and route the filter to `HAVING`.
    pub(crate) fn subclause_aggregates(&self) -> bool {
        self.order.iter().any(|o| is_agg_expr(&o.expr))
            || self.where_clause.is_some_and(is_agg_expr)
    }

    /// Whether any projected item aggregates.
    pub(crate) fn items_aggregate(&self) -> bool {
        self.items.iter().any(|p| is_agg_expr(&p.expr))
    }

    /// Whether this projection is a keyless aggregating `WITH` that drops
    /// the phantom identity row on empty input under `policy` — the single
    /// predicate shared by [`ProjectionClass::group_subclauses`] and the
    /// `MATCH`-fold guard in `match_arm`.
    pub(crate) fn drops_empty_keyless_agg(&self, policy: EmptyKeylessAgg) -> bool {
        policy == EmptyKeylessAgg::Drop
            && self.kind == ProjectionKind::With
            && self.group_by.is_none()
            && is_implicitly_keyless(self.items)
    }

    /// [`Self::from_clause`] for the arm that has already matched a
    /// `WITH`/`RETURN`: the one place that states the invariant, as a
    /// typed engine error — never a panic beside the handled `None` of
    /// the same failure.
    pub(crate) fn of_projection(clause: &'a Clause) -> Result<Self> {
        Self::from_clause(clause).ok_or_else(|| {
            Error::internal("a projection arm was dispatched on a non-projection clause")
        })
    }
}

/// Which merge path owns a `RETURN`/`WITH` projection — the three
/// exclusive shapes, decided once at classification so no consumer
/// re-derives the combination from independent flags:
/// [`ProjectionShape::Plain`] (each row projects alone),
/// [`ProjectionShape::Star`] (a `*` item, nothing aggregating: the
/// visible-bindings merge) and [`ProjectionShape::Aggregate`] (aggregate
/// items, an explicit GROUP BY, or a DISTINCT with an aggregating
/// subclause).
#[derive(Clone, Copy)]
pub(crate) enum ProjectionShape {
    Plain,
    Star,
    Aggregate {
        /// A `*` item among the items of the aggregating shape: the group
        /// keys are every carried variable (ADR-0198 ruling 1), so a feed
        /// cannot fold into it as rows arrive
        /// ([`ProjectionShape::streams`]).
        star: bool,
    },
}

impl ProjectionShape {
    /// Decide the shape from the projection's fields — the one decision
    /// point every consumer reads. The one rejection the executor owns
    /// lives here: a `DISTINCT *` whose subclause aggregates. Validation
    /// admits the shape (DISTINCT makes the clause aggregating regardless
    /// of `*`), but the executor cannot give it HAVING semantics: the
    /// aggregate would evaluate per row through scalar `eval`, whose
    /// error is swallowed (the WHERE form returned zero rows, the ORDER
    /// BY form sorted on null keys), so the combination fails closed.
    pub(crate) fn decide(fields: &ProjectionFields<'_>) -> Result<Self> {
        let aggregating_subclause = fields.subclause_aggregates();
        let star = has_star_item(fields.items);
        let has_agg = fields.items_aggregate()
            || fields.group_by.is_some()
            || (fields.distinct && aggregating_subclause);
        if fields.distinct && star && aggregating_subclause {
            return Err(Error::syntax(
                "InvalidAggregation: a DISTINCT * projection cannot aggregate in its ORDER BY or WHERE subclause",
            ));
        }
        Ok(if has_agg {
            ProjectionShape::Aggregate { star }
        } else if star {
            ProjectionShape::Star
        } else {
            ProjectionShape::Plain
        })
    }

    /// The two facts a shape carries, read from it once: every predicate
    /// below is a reading of these, so no one of them re-derives a
    /// combination another already holds.
    fn facts(self) -> ShapeFacts {
        match self {
            ProjectionShape::Plain => ShapeFacts {
                aggregating: false,
                star: false,
            },
            ProjectionShape::Star => ShapeFacts {
                aggregating: false,
                star: true,
            },
            ProjectionShape::Aggregate { star } => ShapeFacts {
                aggregating: true,
                star,
            },
        }
    }

    /// Whether a feed into this projection folds as rows arrive: an
    /// aggregating shape with no `*` item (a `*` groups by every carried
    /// variable, which needs the rows' shape up front). One decision for
    /// the dispatcher, which chooses the feed, and the projection, which
    /// consumes it.
    pub(crate) fn streams(&self) -> bool {
        let facts = self.facts();
        facts.aggregating && !facts.star
    }

    /// Whether a feed into this projection folds as rows arrive or
    /// passes each row through — every shape except the aggregating `*`
    /// (a `*` groups by every carried variable, which needs the rows'
    /// shape up front). Derived from the two named predicates over the
    /// same vocabulary — the aggregation fold alone
    /// ([`streams`][Self::streams]) plus every non-aggregating shape —
    /// never re-derived from the raw facts; [`ProjectionClass::folds_feed`]
    /// reads this, the generated-feed question, over both fold kinds.
    pub(crate) fn folds_rows(&self) -> bool {
        self.streams() || !self.aggregating()
    }

    /// Whether the shape folds an aggregation — the fact the ordered
    /// window's decision reads ([`ProjectionClass::window_keep`]): an
    /// aggregating shape's group table is its own declared breaker, so it
    /// takes no top-k window.
    pub(crate) fn aggregating(&self) -> bool {
        self.facts().aggregating
    }

    /// Whether the shape passes its feed through row by row: a
    /// non-aggregating shape with no `ORDER BY`. Each item is evaluated per
    /// row, a post-projection `WHERE` filters per row, and `SKIP`/`LIMIT`
    /// and `DISTINCT` apply on the stream, so the producer is never
    /// materialized ([`ProjectionClass::streams_pass`] is the clause's
    /// reading of the same fact).
    pub(crate) fn passes_stream(&self, fields: &ProjectionFields<'_>) -> bool {
        !self.aggregating() && fields.order.is_empty()
    }

    /// Whether the projection carries a `*` item — the shape a `*` owns
    /// outright, or the aggregating form that groups by every carried
    /// variable.
    pub(crate) fn star(&self) -> bool {
        self.facts().star
    }
    /// Whether the shape is the plain one: no aggregation and no `*` item,
    /// so each row projects alone and the clause keys its rows by the
    /// declared output columns.
    pub(crate) fn plain(&self) -> bool {
        let facts = self.facts();
        !facts.aggregating && !facts.star
    }
}

/// A shape's two facts — whether it aggregates, and whether it carries a
/// `*` item. The one reading of the shape's vocabulary: the enum's three
/// variants spell them out, and the predicates above never match on the
/// variants themselves.
#[derive(Clone, Copy)]
struct ShapeFacts {
    aggregating: bool,
    star: bool,
}

/// The HAVING plan: the aggregating WHERE's predicate and the hidden
/// column its per-group value parks under — one fact, one presence. The
/// emission parks the value per group; the finish tail's page filter
/// reads it back under the same column. The aggregating counterpart of
/// [`OrderKeys`]: owned by the projection's classification, read
/// through its accessors, never re-derived.
#[derive(Clone)]
pub(crate) struct HavingPlan<'a> {
    predicate: &'a Expr,
    parked: String,
}

impl<'a> HavingPlan<'a> {
    /// Plan construction — the classification's one derivation site.
    pub(crate) fn new(predicate: &'a Expr, parked: String) -> Self {
        Self { predicate, parked }
    }

    /// The predicate, still evaluated once per group at emission
    /// (ADR-0453 §2: aggregate calls fold the group, non-aggregate
    /// leaves read the projected row).
    pub(crate) fn predicate(&self) -> &'a Expr {
        self.predicate
    }

    /// The hidden column the per-group value parks under — uncollided
    /// against the projection's own names the way the sort keys' prefix
    /// is, so the result extraction never shows it.
    pub(crate) fn parked(&self) -> &str {
        &self.parked
    }
}

/// ADR-0453's one WHERE split, as one value with one presence: the
/// aggregating arm carries its plan, the plain arm the predicate the
/// tail evaluates on the paged row. `None` is no WHERE at all — three
/// states, one field, no combination to keep in sync.
#[derive(Clone)]
pub(crate) enum WhereMode<'a> {
    Having(HavingPlan<'a>),
    Plain(&'a Expr),
}

impl<'a> WhereMode<'a> {
    /// The predicate, whichever arm — the seed keeps what it reads in
    /// both.
    pub(crate) fn predicate(&self) -> &'a Expr {
        match self {
            Self::Having(plan) => plan.predicate(),
            Self::Plain(predicate) => predicate,
        }
    }

    /// The HAVING plan, `None` for the plain arm.
    pub(crate) fn having(&self) -> Option<&HavingPlan<'a>> {
        match self {
            Self::Having(plan) => Some(plan),
            Self::Plain(_) => None,
        }
    }

    /// The plain predicate, `None` for the HAVING arm.
    pub(crate) fn plain(&self) -> Option<&'a Expr> {
        match self {
            Self::Plain(predicate) => Some(predicate),
            Self::Having(_) => None,
        }
    }
}

/// A `RETURN`/`WITH` projection's row-independent classification — the
/// plan every projection path consults, decided once per clause: the
/// decided [`ProjectionShape`], the clause's fields (the one field
/// bundle every consumer reads), ADR-0453's WHERE split, the eager-page
/// decision, and the parked-key plan and output names built from the
/// same fields. `project_rows` and `open_fold` read this one plan, so
/// the streaming decision, the fold and the projection path cannot
/// disagree on the clause's shape — and no site re-destructures the
/// fields or hand-builds a `ProjectionFields` literal. The shape alone
/// ([`ProjectionShape::decide`]) answers the dispatcher's cheap
/// questions without building the per-key plan.
pub(crate) struct ProjectionClass<'a> {
    /// The clause's fields — the one field bundle (a copy of the
    /// [`ProjectionFields`] every consumer reads).
    pub(crate) fields: ProjectionFields<'a>,
    /// The decided shape: which merge path owns the clause.
    pub(crate) shape: ProjectionShape,
    /// ADR-0453's one WHERE split, as the one value it is: the HAVING
    /// plan (the aggregating arm — the aggregation answers the
    /// predicate per group, parks the value under the plan's hidden
    /// column, and the finish tail filters the paged rows on it), the
    /// plain predicate the tail evaluates on the paged row, or no WHERE
    /// at all.
    pub(crate) where_mode: Option<WhereMode<'a>>,
    /// The eager pre-projection page ([`pages_eagerly`]) on a
    /// non-aggregating shape: `SKIP`/`LIMIT` with no `ORDER BY`,
    /// DISTINCT, or filter.
    pub(crate) eager_paged: bool,
    /// The projection's parked-key plan — the one per-key scope decision
    /// every path below parks its keys with.
    pub(crate) order_keys: OrderKeys<'a>,
    /// The non-`*` items' output names, in item order — the clause's own
    /// schema only for a non-`*` shape. A `*` shape's result columns are
    /// the incoming visible bindings plus these, resolved by the finish
    /// tail; a reader of this field on a star row must read
    /// [`Self::shape`] first.
    pub(crate) out_names: Vec<String>,
    /// The explicit items' run-owned [`ClosedSlot`]s, index-aligned with
    /// [`Self::out_names`] — sharing the one `out_names` vector avoids cloning
    /// every column name a second time per projection pass.
    value_slots: Vec<ClosedSlot<'a>>,
    /// The star-excluded VALUE bindings — the names a `*` item does not
    /// expand. Star-projection state the class already answers for
    /// ([`ProjectionShape::star`] gates every read), owned here so the
    /// landing container, the DISTINCT pass and the finish tail read it
    /// off the one plan instead of threading it through every signature.
    /// Empty means nothing is excluded.
    pub(crate) star_excluded: HashSet<String>,
    /// Policy for keyless aggregating `WITH` over an empty input, passed
    /// explicitly at classification time.
    empty_keyless_agg: EmptyKeylessAgg,
}

/// Whether a projection takes the eager pre-projection page: `SKIP`/`LIMIT`
/// with no `ORDER BY`, `DISTINCT`, or filter. It states the paging half of
/// the rule only — the aggregating exclusion belongs to the caller that
/// decided the shape ([`ProjectionClass::new`] applies it; the match sink's
/// decline chain has already rejected every aggregating form by the time it
/// asks).
pub(crate) fn pages_eagerly(fields: &ProjectionFields<'_>) -> bool {
    !fields.distinct
        && fields.order.is_empty()
        && fields.where_clause.is_none()
        && (fields.skip.is_some() || fields.limit.is_some())
}

/// The sort's bounds-free precondition: there is an ordering to cut, a
/// `LIMIT` to bound it, and no `DISTINCT` pass (which runs *after* the
/// sort, so a pre-distinct cut would answer fewer rows than the distinct
/// page deserves). The one home of these three facts —
/// [`ProjectionClass::sort_cut`] reads them for the cutoff.
pub(crate) fn may_cut(fields: &ProjectionFields<'_>) -> bool {
    !fields.distinct && !fields.order.is_empty() && fields.limit.is_some()
}

/// Whether a projection's `DISTINCT` is the first-seen pass over its input
/// stream (ADR-0660): the pass keeps only its charged seen-set, so it
/// neither collects the input nor sorts it. A shape that aggregates, or an
/// ordering (which runs on the distinct output), keeps the post-merge pass.
/// The one home of the decision: the projection's own consumption
/// ([`ProjectionClass::streams_distinct`]) reads it.
pub(crate) fn streams_distinct(fields: &ProjectionFields<'_>, shape: ProjectionShape) -> bool {
    fields.distinct && !shape.aggregating() && fields.order.is_empty()
}

impl<'a> ProjectionClass<'a> {
    /// The plan over an already-decided shape — the one construction
    /// site of the parked-key plan, the output names and the star
    /// exclusion (an empty set when the clause runs under no VALUE
    /// scope: nothing is excluded — the one empty
    /// [`super::scope::empty_name_set`] states).
    pub(crate) fn new(
        graph: &ExecGraph<'_>,
        fields: &ProjectionFields<'a>,
        shape: ProjectionShape,
        star_excluded: &HashSet<String>,
        empty_keyless_agg: EmptyKeylessAgg,
    ) -> Self {
        let aggregating = shape.aggregating();
        // ADR-0453's one WHERE split and the HAVING form's parked column
        // are one decision, taken in one match: an aggregating path whose
        // WHERE carries aggregate calls takes the HAVING plan (the
        // predicate, and the hidden column — uncollided against the
        // projection's own names the way the sort keys' prefix is, so the
        // result extraction never shows it — its per-group value parks
        // under); every other WHERE form stays the plain post-merge
        // filter. At most one is present.
        let where_mode = match fields.where_clause {
            Some(w) if aggregating && is_agg_expr(w) => Some(WhereMode::Having(HavingPlan::new(
                w,
                graph.uncolliding_prefix(
                    "__having",
                    projection_names(fields.items).iter().map(String::as_str),
                ),
            ))),
            Some(w) => Some(WhereMode::Plain(w)),
            None => None,
        };
        let mut out_names = Vec::with_capacity(fields.items.len());
        let mut value_slots = Vec::with_capacity(fields.items.len());
        for (index, item) in fields.items.iter().enumerate() {
            if is_star_item(item) {
                continue;
            }
            // The aggregating shape evaluates its keys and folds itself
            // and never reads a slot, so its items are never cached.
            let slot = if aggregating {
                ClosedSlot::Open(&item.expr)
            } else {
                ClosedSlot::new(&item.expr)
            };
            out_names.push(item.output_name(index));
            value_slots.push(slot);
        }
        Self {
            fields: *fields,
            shape,
            where_mode,
            eager_paged: !aggregating && pages_eagerly(fields),
            order_keys: OrderKeys::new(
                graph,
                fields.order,
                fields.items,
                fields.group_by.is_some(),
            ),
            out_names,
            value_slots,
            star_excluded: star_excluded.clone(),
            empty_keyless_agg,
        }
    }

    /// Explicit `(output_name, ClosedSlot)` pairs in item order.
    pub(crate) fn value_items(&self) -> impl ExactSizeIterator<Item = (&String, &ClosedSlot<'a>)> {
        self.out_names.iter().zip(&self.value_slots)
    }

    /// The projection's per-group subclause bundle over this plan: the
    /// parked-key plan, the WHERE mode (HAVING or the plain filter), the
    /// import scope (borrowed or owned, the caller's lifetime choice —
    /// a streamed fold owns its snapshot), and the class's own star
    /// exclusion — the one derivation both `open_fold` and the
    /// aggregation merge path hand
    /// [`super::aggregate::Aggregation::open`], never a hand-built
    /// literal beside it.
    pub(crate) fn group_subclauses<'b>(
        &'b self,
        import_scope: Option<std::borrow::Cow<'b, Row>>,
    ) -> GroupSubclauses<'b> {
        let empty_keyless_agg = if self.fields.drops_empty_keyless_agg(self.empty_keyless_agg) {
            EmptyKeylessAgg::Drop
        } else {
            EmptyKeylessAgg::Identity
        };
        GroupSubclauses {
            order: &self.order_keys,
            where_mode: self.where_mode.as_ref(),
            import_scope,
            star_excluded: &self.star_excluded,
            empty_keyless_agg,
        }
    }

    /// The clause's resolved paging bounds — resolved **once** per clause,
    /// and the real bounds whatever the shape: a nondeterministic `LIMIT`
    /// bound would otherwise size the ordered window differently from the
    /// page it feeds, and a fabricated empty bound here would be a second
    /// answer to a question the feed already asked. Who *applies* them is
    /// the shape's own fact ([`Self::eager_paged`]): the feed pages on the
    /// eager shape, the finish tail on every other.
    pub(crate) fn page_bounds(
        &self,
        graph: &ExecGraph<'_>,
        params: &BTreeMap<String, Value>,
    ) -> Result<PageBounds> {
        resolve_page_bounds(graph, params, self.fields.skip, self.fields.limit)
    }

    /// The sort's cutoff — `skip + limit`, the most rows an ordered page can
    /// need ([`window_capacity`]) — or `None` when the sort must keep every
    /// row: [`may_cut`]'s precondition fails (no order keys, no `LIMIT`, a
    /// `DISTINCT` pass) or the sum overflows. The one derivation of the
    /// cutoff; [`Self::window_keep`] masks it for the shape that takes a
    /// streaming window, and the finish tail's sort reads this value rather
    /// than recomputing it.
    pub(crate) fn sort_cut(&self, bounds: PageBounds) -> Option<std::num::NonZeroUsize> {
        if !may_cut(&self.fields) {
            return None;
        }
        bounds.window()
    }

    /// Whether a *generated* feed reaching this projection stays generated:
    /// an aggregating shape without `*` folds into its group table as rows
    /// arrive ([`ProjectionShape::streams`]), and every non-aggregating
    /// shape projects each row as it arrives — dropping dead columns before
    /// buffering into an unlimited `ORDER BY`, folding into a top-k window,
    /// or streaming through a pass-through page/DISTINCT container. Every
    /// row is evaluated as it arrives, so folding the generator changes no
    /// answer. [`prepare_input`][super::project::prepare_input] is its one
    /// reader.
    pub(crate) fn folds_feed(&self) -> bool {
        self.shape.folds_rows()
    }

    /// Whether the clause passes its input through as a stream: the shape's
    /// own fact ([`ProjectionShape::passes_stream`]) over this clause's
    /// fields. The landing funnel's page container
    /// ([`land_feed`][super::post_merge::land_feed]) applies the page and
    /// `DISTINCT` on the stream.
    pub(crate) fn streams_pass(&self) -> bool {
        self.shape.passes_stream(&self.fields)
    }

    /// Whether this clause's `DISTINCT` is the first-seen pass on its input
    /// stream rather than the post-merge pass — the class's reading of
    /// [`streams_distinct`].
    pub(crate) fn streams_distinct(&self) -> bool {
        streams_distinct(&self.fields, self.shape)
    }

    /// Whether the clause takes the pass-through page container — the one
    /// place that rule is spelled. The fold funnel's superset
    /// ([`land_feed`][super::post_merge::land_feed]): a named-`DISTINCT`
    /// shape, a plain `WHERE`, or any page. The `MATCH` sink admits the
    /// narrower named-`DISTINCT` form alone (its rows arrive unprojected,
    /// so a plain page is the projection path's).
    pub(crate) fn takes_page_container(&self, bounds: PageBounds) -> bool {
        self.streams_pass()
            && (self.streams_distinct() || self.plain_where().is_some() || bounds.is_paged())
    }

    /// ADR-0453's plain `WHERE` on this clause — the trailing predicate the
    /// page container applies to its answered page, or the finish tail to
    /// the page it cut. The one home of the plain/HAVING split: every
    /// consumer of the fact reads it here, never re-deriving it from
    /// `where_mode`.
    pub(crate) fn plain_where(&self) -> Option<&'a Expr> {
        self.where_mode.as_ref().and_then(WhereMode::plain)
    }

    /// The bounded window this clause folds its producer into — its sort
    /// cutoff, masked for the aggregating shape: a group table is its own
    /// declared breaker and is already bounded by the group map, so the
    /// clause keeps its full group sort. The one window decision, beside
    /// the classification it reads: the landing funnels ([`super::post_merge::land_feed`],
    /// [`super::post_merge::adopt_rows`]) read it and every
    /// merge path reaches the container through that.
    /// An empty page is no window, and the capacity is a
    /// [`std::num::NonZeroUsize`] — so every window that is built holds at
    /// least one entry and no path carries a zero-capacity mode. The page's
    /// own emptiness is [`PageBounds::answers_nothing`], the same predicate
    /// the merge decides its empty result from; the invariant the capacity
    /// then carries is the type's, not a promise its callers keep.
    pub(crate) fn window_keep(&self, bounds: PageBounds) -> Option<std::num::NonZeroUsize> {
        if self.shape.aggregating() || bounds.answers_nothing() {
            return None;
        }
        self.sort_cut(bounds)
    }
}

/// Per-clause classification slots for one query part.
///
/// The dispatcher creates one per part ([`ClassSlots::for_part`]) and lends
/// `&ClassSlots` to every `MATCH` arm. Each target projection clause
/// (`WITH`/`RETURN`) owns its own `OnceCell<ProjectionClass<'a>>` indexed by
/// its absolute clause index in the part, so an earlier bounded sink
/// (`WITH DISTINCT …`, `WITH … ORDER BY … LIMIT …`) or streamed aggregation
/// (`WITH …, count(*)`) never blocks a later `MATCH` from opening its own
/// sink or fold on a later clause. If a speculative arm (such as fused WCOJ)
/// initializes a target clause's slot and declines, the fallback arm for the
/// same target clause reuses that `ProjectionClass`.
///
/// The backing slice is allocated lazily on the first [`Self::slot`] read, so
/// parts that never probe a classification slot (e.g. scalar `CALL {}` or
/// `WHEN` bodies) pay zero heap allocation while every valid clause index
/// stays indexable through the single constructor.
pub(crate) struct ClassSlots<'a> {
    clause_count: usize,
    slots: OnceCell<Box<[OnceCell<ProjectionClass<'a>>]>>,
}

impl<'a> ClassSlots<'a> {
    pub(crate) fn for_part(clause_count: usize) -> Self {
        Self {
            clause_count,
            slots: OnceCell::new(),
        }
    }

    pub(crate) fn slot(&self, clause_idx: usize) -> &OnceCell<ProjectionClass<'a>> {
        let slots = self
            .slots
            .get_or_init(|| (0..self.clause_count).map(|_| OnceCell::new()).collect());
        &slots[clause_idx]
    }
}
