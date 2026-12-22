//! The query and update clause nodes.

use super::*;
use relate_model::identifier::quote_identifier_shaped;

/// CIP-135 conditional clause: `WHEN <pred> THEN { <body> } [WHEN <pred>
/// THEN { <body> }]* [ELSE { <body> }]`. Each branch's `body`/`else_body`
/// is itself a `<single-query>` (own `Statement`, possibly carrying its own
/// `.union` chain).
#[derive(Debug, Clone, PartialEq)]
pub struct ConditionalClause {
    pub branches: Vec<WhenBranch>,
    pub else_body: Option<Statement>,
}

impl ConditionalClause {
    /// The one body that stands in for the whole clause's output shape:
    /// every branch and the ELSE body project the same shape (validated
    /// separately), so the first WHEN branch represents them, falling back
    /// to ELSE. `None` only for a clause with neither.
    pub fn representative_body(&self) -> Option<&Statement> {
        self.branches
            .first()
            .map(|b| &b.body)
            .or(self.else_body.as_ref())
    }
}

/// A statement arm's result shape, as far as the text decides it: the
/// UNION column rules compare it across arms (see [`branch_shape`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BranchShape<'a> {
    /// A trailing `RETURN` with these explicit items.
    Items(&'a [ReturnItem]),
    /// `RETURN *`, or a trailing `CALL` subquery that exports columns:
    /// the column set is unknowable until execution.
    Wildcard,
    /// No result at all (`FINISH`, a write-only arm, a unit `CALL`).
    Omitted,
}

/// The conditional a clause list consists of alone (`{ WHEN ... }`), if
/// it is one: such an arm has no `RETURN` of its own, so its shape is its
/// branches' ([`ConditionalClause::representative_body`]).
pub fn sole_conditional(clauses: &[Clause]) -> Option<&ConditionalClause> {
    match clauses {
        [Clause::Conditional(cc)] => Some(cc),
        _ => None,
    }
}

/// Classifies one arm's clause list. CIP-135: a sole conditional is
/// classified through its representative body (CIP-213: that body's own
/// projection stage).
pub fn branch_shape(clauses: &[Clause]) -> BranchShape<'_> {
    if let Some(cc) = sole_conditional(clauses) {
        return match cc.representative_body() {
            Some(inner) => branch_shape(&inner.projection_stage().clauses),
            None => BranchShape::Omitted,
        };
    }
    match clauses.last() {
        Some(Clause::Return(rc)) if rc.items.iter().any(|item| item.all) => BranchShape::Wildcard,
        Some(Clause::Return(rc)) => BranchShape::Items(&rc.items),
        // A final CALL subquery exports that body's columns (plus the
        // in-scope names before it); a unit call leaves the arm columnless.
        Some(Clause::CallSubquery(csq)) if csq.statement.projects_columns() => {
            BranchShape::Wildcard
        }
        _ => BranchShape::Omitted,
    }
}

/// The 42N71 allowed-conclusion verdict for one clause at a statement
/// arm's conclusion — the family's parser-AST half, the twin the
/// planner owns over the lowered IR (also `refused_arm_conclusion`, in
/// `relate-planner`'s clause_kind; each AST carries its own table of
/// the family, the crate boundary forbidding one shared spelling):
/// `Some(keyword)` names the clause when it cannot conclude an arm —
/// the feeding family, the interior `MATCH`/`WITH`/`UNWIND` and the
/// routing `USE`, which only feed the row stream forward — for the
/// caller's refusal (`crate::error::conclusion_refusal_message`'s
/// wording); `None` when it may (the list the refusal
/// message states: a `RETURN`, a `FINISH`, an update clause, a unit
/// subquery call, a procedure call). A member the message's list cannot
/// name (a SHOW command, `LOAD CSV`) still concludes — the conclusion
/// rule refuses the feeding family, not everything unlisted. A distinct
/// UNION inside a `COUNT { … }` body judges each RETURN-omitted arm by
/// this verdict (live 2026.10.2: a void `CALL` without `YIELD` is an
/// allowed arm conclusion, its one unit row; a `MATCH` is not).
/// Module-private: its only reader is [`first_refused_arm_conclusion`],
/// the fold the crate publishes as the family's one cross-crate
/// spelling (the planner's IR twin stays public — the executor's seam
/// calls it directly over IR).
fn refused_arm_conclusion(clause: &Clause) -> Option<&'static str> {
    matches!(
        clause,
        Clause::Match(_) | Clause::With(_) | Clause::Unwind(_) | Clause::Use(_)
    )
    .then(|| clause.keyword())
}

/// The first branch of a UNION chain whose conclusion the 42N71
/// allowed-conclusion list refuses ([`refused_arm_conclusion`]'s
/// verdict, one fold over the chain's branches — head first, source
/// order), naming the offending clause's keyword for the caller's
/// refusal. The one spelling of the judgment's walk, shared by its two
/// AST consumers: the parser's COUNT-site screen
/// (`check_count_union_arm_conclusions`) and the front's validate
/// battery (`validate_count_subquery_union_shapes`), so the two never
/// drift apart. A branch with no clauses has no conclusion to refuse
/// (the grammar gives every arm at least one clause; the enclosing
/// consistency rules own the degenerate shapes).
pub fn first_refused_arm_conclusion<'a>(
    mut branches: impl Iterator<Item = &'a Statement>,
) -> Option<&'static str> {
    branches.find_map(|branch| branch.clauses.last().and_then(refused_arm_conclusion))
}

/// One `WHEN <predicate> THEN <single-query>` branch of a `ConditionalClause`.
#[derive(Debug, Clone, PartialEq)]
pub struct WhenBranch {
    pub predicate: Expr,
    pub body: Statement,
}

/// MATCH clause.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchClause {
    pub optional: bool,
    /// CIP-51/CIP-60 match mode: whether relationship uniqueness (the
    /// default `DIFFERENT RELATIONSHIPS`) is enforced across the whole
    /// comma-separated graph pattern, or relaxed (`REPEATABLE ELEMENTS`).
    pub match_mode: MatchMode,
    pub pattern: Vec<Spanned<PatternPath>>,
    /// CIP-79 variables named by a `USING SCAN <var>:<Label>` hint.
    /// Relate's planner is not cost-based, but a scan hint is not a
    /// mere plan preference here: an indexed equality seek and a label
    /// scan genuinely answer differently for a zoned-datetime DST overlap
    /// (the index keys on instant plus zone, `=` on the wall clock), so
    /// the hint must reach the executor — the one hint family that does;
    /// `USING INDEX` stops at the front-end fulfillability check and
    /// `USING JOIN ON` at the plan-time notification, per the two
    /// fields below.
    pub using_scan: Vec<ScanHint>,
    /// CIP-79 `USING INDEX [SEEK] <var>:<Label>(<prop>[, …])` hints. The
    /// planner is not cost-based so they steer nothing, but the front end
    /// still validates that each hint is *fulfillable* — Neo4j rejects an
    /// undefined hint variable and an unfulfillable hint at compile time
    /// (SemanticErrorPart2 "An index hint … is rejected"), which needs the
    /// hint preserved here.
    pub using_index: Vec<IndexHint>,
    /// CIP-79 `USING JOIN ON <var>[, <var>…]` hints. The planner is not
    /// cost-based so a join hint steers nothing — every one is
    /// unfulfillable, which the `01N30` plan-time notification reports
    /// (ADR-0363); retaining the hint here is what lets the IR carry it
    /// to that detector.
    pub using_join: Vec<JoinHint>,
    pub where_expr: Option<Expr>,
    /// `<search clause>`: `SEARCH <binding var ref> IN (VECTOR
    /// INDEX <index name> FOR <expr> LIMIT <expr>) [SCORE AS <var>]`, a
    /// subclause of `<match statement>`. The grammar allows the `<graph
    /// pattern where clause>` to appear either before or after the search
    /// clause with no semantic difference (CIP-224 "Canonical syntax"), so
    /// the parser folds both orderings into this same `where_expr` field --
    /// the source order isn't tracked in the AST.
    pub search: Option<SearchClause>,
}

/// One `USING SCAN <variable>:<Label>` hint. The label is retained at the
/// same fidelity as [`IndexHint`]'s properties, so the hint family keeps
/// one shape; the planner's scan fork keys on the variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanHint {
    /// Where the hint (`USING ...`) and its variable were written (ADR-0867).
    pub span: SourceSpan,
    pub variable_span: SourceSpan,
    pub variable: SmallName,
    pub label: SmallName,
}

/// The index kind a `USING INDEX`-family hint names: the plain
/// `USING INDEX` form, the explicit-seek `USING INDEX SEEK` form, the
/// range-typed `USING RANGE INDEX` form, the text-typed `USING TEXT INDEX`
/// form, or the point-typed `USING POINT INDEX` form. The kinds differ in
/// the spelling rendered back to the user via [`IndexHintKind::as_written`]
/// and in the predicate-serving and conflict rules enforced by the front end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexHintKind {
    Index,
    IndexSeek,
    RangeIndex,
    TextIndex,
    PointIndex,
}

impl IndexHintKind {
    /// The kind as written between `USING` and the variable — `INDEX`,
    /// `INDEX SEEK`, `RANGE INDEX`, `TEXT INDEX`, or `POINT INDEX` — the
    /// one spelling the front end's unfulfillable-hint error (42N76), the
    /// plan-time `01N31` description and the parser's after-USING
    /// expected-list render; every consumer reads it here, none re-stores it.
    pub fn as_written(&self) -> &'static str {
        match self {
            IndexHintKind::Index => "INDEX",
            IndexHintKind::IndexSeek => "INDEX SEEK",
            IndexHintKind::RangeIndex => "RANGE INDEX",
            IndexHintKind::TextIndex => "TEXT INDEX",
            IndexHintKind::PointIndex => "POINT INDEX",
        }
    }
}

/// One index hint — `USING INDEX [SEEK]`, `USING RANGE INDEX`, `USING TEXT
/// INDEX`, or `USING POINT INDEX` — naming
/// `<variable>:<Label>(<property>[, …])`; the `SEEK` modifier belongs to
/// the plain spelling only (`IndexHintKind::IndexSeek`; the RANGE, TEXT,
/// and POINT spellings take no modifier).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexHint {
    /// Where the hint (`USING ...`) and its variable were written (ADR-0867).
    pub span: SourceSpan,
    pub variable_span: SourceSpan,
    pub kind: IndexHintKind,
    pub variable: SmallName,
    pub label: SmallName,
    pub properties: Vec<SmallName>,
}

impl IndexHint {
    /// The hinted property list as one text — `name`, `name, surname` —
    /// the one spelling both the front end's unfulfillable-hint error
    /// (42N76) and the plan-time `01N31` description render. Each name
    /// goes through the canonical display quoting
    /// (`quote_identifier_shaped`: bare when plain, backtick-escaped
    /// otherwise), so an exotic name cannot break the message carrying
    /// it.
    pub fn properties_text(&self) -> String {
        self.properties
            .iter()
            .map(|property| property.with_str(quote_identifier_shaped))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// One `USING JOIN ON <variable>[, <variable>…]` hint: the join key
/// identifiers, in written order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinHint {
    /// Where the hint (`USING ...`) was written (ADR-0867).
    pub span: SourceSpan,
    pub variables: Vec<SmallName>,
}

/// CIP-51/CIP-60 match mode: governs the default relationship-uniqueness
/// pool that spans one MATCH clause's entire comma-separated graph pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// `MATCH DIFFERENT RELATIONSHIPS ...` (also the implicit default): no
    /// two relationship slots anywhere in the graph pattern may bind to the
    /// same physical relationship.
    #[default]
    DifferentRelationships,
    /// `MATCH REPEATABLE ELEMENTS ...`: relaxes the relationship-uniqueness
    /// pool entirely -- nodes and relationships may repeat freely, subject
    /// only to each path's own path mode (which must resolve to `WALK`
    /// under this match mode).
    RepeatableElements,
}

/// CIP-51 path mode: an explicit restrictor on one path pattern's candidate
/// bindings. `PatternPath::mode` is `None` when no explicit keyword was
/// written -- the resolved default is `Walk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMode {
    /// Nodes and relationships may repeat freely (subject to the enclosing
    /// match mode's own relationship-uniqueness pool, which under the
    /// default `DIFFERENT RELATIONSHIPS` match mode still applies).
    Walk,
    /// No two relationship bindings in this one path may bind the same
    /// relationship (already the effective default under `DIFFERENT
    /// RELATIONSHIPS`, since that pool subsumes a single path's own).
    Trail,
    /// No two node bindings in this one path may bind the same node, except
    /// where two connectors are juxtaposed at a shared boundary node.
    Acyclic,
    /// Like `Acyclic`, but the very first and very last node of the path may
    /// coincide (an equijoin on the endpoints).
    Simple,
}

impl PathMode {
    /// The one path-mode table: every mode, declaration order, beside its
    /// keyword as written. Iteration ([`Self::modes`]) and the spelling
    /// ([`Self::keyword`]) both read it.
    const TABLE: &'static [(PathMode, &'static str)] = &[
        (PathMode::Walk, "WALK"),
        (PathMode::Trail, "TRAIL"),
        (PathMode::Acyclic, "ACYCLIC"),
        (PathMode::Simple, "SIMPLE"),
    ];

    /// Every path mode, declaration order.
    pub fn modes() -> impl Iterator<Item = PathMode> {
        Self::TABLE.iter().map(|(mode, _)| *mode)
    }

    /// The mode's keyword as written (`WALK`, `TRAIL`, `ACYCLIC`, `SIMPLE`).
    pub fn keyword(self) -> &'static str {
        Self::TABLE
            .iter()
            .find(|(mode, _)| *mode == self)
            .map(|(_, keyword)| *keyword)
            .expect("every PathMode variant has a TABLE row")
    }
}

/// The `<number of paths>`/`<number of groups>` non-terminal (extended
/// by CIP-191 to accept a `$parameter`). A literal is validated
/// (`> 0`) at parse time; a parameter is validated at runtime once its value
/// is known (CIP-191 "Non-negative integer" rule).
#[derive(Debug, Clone, PartialEq)]
pub enum PathCount {
    Literal(u32),
    Parameter(String),
}

/// CIP-73 path selector prefix (`<path search prefix>`). `PatternPath` has
/// no selector when this is `None` -- the path pattern is then
/// non-selective, equivalent to an implicit `ALL`.
#[derive(Debug, Clone, PartialEq)]
pub enum PathSelector {
    /// `ALL [path mode] [PATH|PATHS]` -- also the implicit default.
    All,
    /// `ANY [<number of paths>] [path mode] [PATH|PATHS]`; `None` count
    /// defaults to 1.
    Any(Option<PathCount>),
    /// `ANY SHORTEST [path mode] [PATH|PATHS]` -- normalizes to `SHORTEST 1
    /// [path mode] PATH`.
    AnyShortest,
    /// `ALL SHORTEST [path mode] [PATH|PATHS]` -- normalizes to `SHORTEST 1
    /// [path mode] GROUP`.
    AllShortest,
    /// `SHORTEST <number of paths> [path mode] [PATH|PATHS]` (`group` false)
    /// or `SHORTEST [<number of groups>] [path mode] [PATH|PATHS]
    /// (GROUP|GROUPS)` (`group` true); `count` is `None` only in the GROUP
    /// form (defaults to 1).
    Shortest {
        count: Option<PathCount>,
        group: bool,
    },
}

impl PathSelector {
    /// Whether this selector chooses a subset across candidate paths rather
    /// than emitting every candidate (`ANY`, `ANY SHORTEST`, `ALL SHORTEST`,
    /// `SHORTEST <n>`). `ALL` emits every candidate, matching an absent
    /// selector.
    pub fn is_selective(&self) -> bool {
        match self {
            Self::All => false,
            Self::Any(_) | Self::AnyShortest | Self::AllShortest | Self::Shortest { .. } => true,
        }
    }
}

/// CREATE clause.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateClause {
    pub pattern: Vec<Spanned<PatternPath>>,
    /// True when this clause was written as `INSERT` (CIP-114) rather than
    /// `CREATE` -- executed identically in every other respect, but the
    /// `+labels` side-effect stat is *not* subject to CREATE's row-scoped
    /// same-label-name dedup (empirically, INSERT counts every label
    /// application on every node it creates, unlike CREATE/MERGE).
    pub is_insert: bool,
}

/// MERGE clause.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeClause {
    pub pattern: Spanned<PatternPath>,
    pub on_create: Vec<SetItem>,
    pub on_match: Vec<SetItem>,
}

/// DELETE clause.
#[derive(Debug, Clone, PartialEq)]
pub struct DeleteClause {
    pub detach: bool,
    pub expressions: Vec<Expr>,
}

/// SET clause.
#[derive(Debug, Clone, PartialEq)]
pub struct SetClause {
    pub items: Vec<SetItem>,
}

/// Assignment operator of a `SET <variable> = / += <value>` item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableSetOp {
    /// `=` -- replace every property on the target entity.
    Assign,
    /// `+=` -- merge properties into the target entity.
    Merge,
}

/// Syntax spelling of a `SET`/`REMOVE` label-set item (`:` vs `IS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSetSyntax {
    Colon,
    Is,
}

/// Shared payload of a `SET` or `REMOVE` label-set item.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelSet {
    pub variable: SmallName,
    pub labels: Vec<LabelExpr>,
    pub syntax: LabelSetSyntax,
}

impl LabelSet {
    pub fn targets(&self, var: &SmallName) -> bool {
        &self.variable == var
    }
}

fn expr_targets_variable(expr: &Expr, var: &SmallName) -> bool {
    matches!(&expr.unparen().kind, ExprKind::Variable(v) if v == var)
}

fn property_targets_variable(target: &PropertyAccess, var: &SmallName) -> bool {
    expr_targets_variable(&target.expr, var)
}

/// A single item in a SET clause.
#[derive(Debug, Clone, PartialEq)]
pub struct SetItem {
    /// Where the item was written (ADR-0867).
    pub span: SourceSpan,
    pub kind: SetItemKind,
}

/// The four mutually exclusive forms of a `SET` item.
#[derive(Debug, Clone, PartialEq)]
pub enum SetItemKind {
    /// `SET <property> = <value>`.
    Property { target: PropertyAccess, value: Expr },
    /// `SET <variable> = <value>` or `SET <variable> += <value>`.
    Variable {
        variable: SmallName,
        value: Expr,
        op: VariableSetOp,
    },
    /// `SET <variable>:<labels>` or `SET <variable> IS <labels>`.
    Labels(LabelSet),
    /// `SET labels(<target>) <op> <value>`.
    LabelsFunction {
        target: Expr,
        op: LabelsFunctionOp,
        value: Expr,
    },
}

impl SetItem {
    pub fn new(span: SourceSpan, kind: SetItemKind) -> Self {
        Self { span, kind }
    }

    pub fn value(&self) -> Option<&Expr> {
        match &self.kind {
            SetItemKind::Property { value, .. }
            | SetItemKind::Variable { value, .. }
            | SetItemKind::LabelsFunction { value, .. } => Some(value),
            SetItemKind::Labels(_) => None,
        }
    }

    pub(crate) fn label_set(&self) -> Option<&LabelSet> {
        match &self.kind {
            SetItemKind::Labels(set) => Some(set),
            SetItemKind::Property { .. }
            | SetItemKind::Variable { .. }
            | SetItemKind::LabelsFunction { .. } => None,
        }
    }

    pub fn labels(&self) -> &[LabelExpr] {
        match &self.kind {
            SetItemKind::Labels(set) => &set.labels,
            SetItemKind::Property { .. }
            | SetItemKind::Variable { .. }
            | SetItemKind::LabelsFunction { .. } => &[],
        }
    }

    pub fn targets_variable(&self, var: &SmallName) -> bool {
        match &self.kind {
            SetItemKind::Variable { variable, .. } => variable == var,
            SetItemKind::Labels(set) => set.targets(var),
            SetItemKind::Property { target, .. } => property_targets_variable(target, var),
            SetItemKind::LabelsFunction { target, .. } => expr_targets_variable(target, var),
        }
    }
}

/// The operator of a `SET labels(<expr>) <op> <expr>` item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelsFunctionOp {
    /// `=` -- replace the full label set.
    Overwrite,
    /// `+=` -- add every listed label, keep existing ones.
    Extend,
    /// `-=` -- remove every listed label that is present.
    Remove,
}

/// REMOVE clause.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoveClause {
    pub items: Vec<RemoveItem>,
}

/// A single item in a REMOVE clause.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoveItem {
    /// Where the item was written (ADR-0867).
    pub span: SourceSpan,
    pub kind: RemoveItemKind,
}

/// The two mutually exclusive forms of a `REMOVE` item.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoveItemKind {
    /// `REMOVE <property>`.
    Property(PropertyAccess),
    /// `REMOVE <variable>:<labels>` or `REMOVE <variable> IS <labels>`.
    Labels(LabelSet),
}

impl RemoveItem {
    pub fn new(span: SourceSpan, kind: RemoveItemKind) -> Self {
        Self { span, kind }
    }

    pub(crate) fn label_set(&self) -> Option<&LabelSet> {
        match &self.kind {
            RemoveItemKind::Labels(set) => Some(set),
            RemoveItemKind::Property(_) => None,
        }
    }

    pub fn labels(&self) -> &[LabelExpr] {
        match &self.kind {
            RemoveItemKind::Labels(set) => &set.labels,
            RemoveItemKind::Property(_) => &[],
        }
    }

    pub fn targets_variable(&self, var: &SmallName) -> bool {
        match &self.kind {
            RemoveItemKind::Labels(set) => set.targets(var),
            RemoveItemKind::Property(target) => property_targets_variable(target, var),
        }
    }
}

/// RETURN clause.
#[derive(Debug, Clone, PartialEq)]
pub struct ReturnClause {
    pub group_by: Option<GroupBySpec>,
    pub distinct: bool,
    pub items: Vec<ReturnItem>,
    pub order_by: Vec<OrderByItem>,
    pub skip: Option<Expr>,
    pub limit: Option<Expr>,
}

/// A single item in a RETURN clause.
#[derive(Debug, Clone, PartialEq)]
pub struct ReturnItem {
    pub expr: Expr,
    pub alias: Option<SmallName>,
    /// Where the alias name was written (ADR-0867).
    pub alias_span: SourceSpan,
    pub all: bool,
    pub source_text: Option<String>,
}

impl ReturnItem {
    /// The implicit name an unaliased item carries: its bare variable, or
    /// the variable a map projection is a view of (both paren-transparent).
    /// The one derivation of the implicit-name vocabulary.
    pub fn implicit_name(&self) -> Option<&SmallName> {
        let expr = self.expr.unparen();
        match &expr.kind {
            ExprKind::Variable(v) => Some(v),
            _ => expr.map_projection_var(),
        }
    }

    /// The column name the item projects: its alias, else
    /// [`Self::implicit_name`], else its verbatim source text. `None` only
    /// for an item that carries none of the three (never a parsed one). The
    /// one home of the output-name rule: the parser's UNION column check and
    /// the front's scope passes both read it.
    pub fn output_name(&self) -> Option<SmallName> {
        self.alias
            .clone()
            .or_else(|| self.implicit_name().cloned())
            .or_else(|| self.source_text.as_deref().map(SmallName::from_name))
    }
}

/// An item in ORDER BY.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderByItem {
    /// Where the item was written (ADR-0867).
    pub span: SourceSpan,
    pub expr: Expr,
    pub descending: bool,
}

/// Which surface syntax produced a `WithClause`. Plain `WITH`, CIP-206's
/// `LET`, and CIP-203's `FILTER` all desugar into the same `WithClause` so
/// they share WITH's projection/aggregation/ORDER BY/SKIP/LIMIT/WHERE
/// execution machinery and its generic variable-scope tracking -- but LET
/// and FILTER each carry restrictions ordinary WITH does not (LET: no
/// shadowing of an in-scope variable, no sibling/forward/self reference
/// within one LET's item list, no aggregation function in a value
/// expression; FILTER: its search condition's declared type must be
/// Boolean). The origin is recorded so the validation passes enforcing
/// those extra rules only fire for the syntax that actually carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WithOrigin {
    #[default]
    Explicit,
    Let,
    Filter,
}

/// `<group by clause>` on RETURN/WITH.
#[derive(Debug, Clone, PartialEq)]
pub enum GroupBySpec {
    /// `GROUP BY <expr> [, <expr>...]`
    Keys(Vec<Expr>),
    /// `GROUP BY ()` -- the empty grouping set: one global group.
    Empty,
    /// `GROUP BY ALL` -- every non-aggregating return item is a key.
    All,
}

/// WITH clause.
#[derive(Debug, Clone, PartialEq)]
pub struct WithClause {
    pub group_by: Option<GroupBySpec>,
    pub distinct: bool,
    pub items: Vec<ReturnItem>,
    pub order_by: Vec<OrderByItem>,
    pub skip: Option<Expr>,
    pub limit: Option<Expr>,
    pub where_expr: Option<Expr>,
    pub origin: WithOrigin,
}

/// One stage of a CIP-168 standalone `<order by and page statement>`.
/// Neo4j 2026.05 accepts `ORDER BY`/`OFFSET`/`SKIP`/`LIMIT` in any order
/// at the start of the clause and applies them sequentially in the order
/// written -- not the fixed ORDER-BY-then-OFFSET-then-LIMIT semantic
/// order the CIP-168 text describes (e.g. `LIMIT 3 OFFSET 1` keeps 3
/// rows then drops the first 1 of those, rather than offsetting first).
/// A `Vec<PageStage>` records exactly the
/// written sequence so execution can replay it faithfully.
#[derive(Debug, Clone, PartialEq)]
pub enum PageStage {
    OrderBy(Vec<OrderByItem>),
    Skip(Expr),
    Limit(Expr),
}

/// CIP-168: a standalone `<order by and page statement>`. See
/// `Clause::StandaloneOrderBy`.
#[derive(Debug, Clone, PartialEq)]
pub struct StandaloneOrderByClause {
    pub stages: Vec<PageStage>,
}

/// UNWIND clause. A `FOR <variable> IN <expression>`
/// clause normalizes here at parse time -- the same expr/alias pair with
/// [`UnwindClause::for_syntax`] recording the source spelling -- so every
/// downstream consumer (validation, lowering, planning, execution) treats
/// the two spellings identically, exactly as the CIP requires (no new
/// operators). The flag is the parse-spelling record the FOREACH-body
/// renderer reads (`FOR`, not `UNWIND`, in the 42I01 text) — the one
/// consumer that must distinguish the spellings.
#[derive(Debug, Clone, PartialEq)]
pub struct UnwindClause {
    pub expr: Expr,
    pub alias: SmallName,
    /// Where the alias name was written (ADR-0867).
    pub alias_span: SourceSpan,
    /// True when the clause was written `FOR <variable> IN <expression>`
    /// (CIP-250) rather than `UNWIND <expression> AS <variable>`.
    pub for_syntax: bool,
}

/// FOREACH clause.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeachClause {
    pub variable: SmallName,
    /// Where the loop variable was written (ADR-0867).
    pub variable_span: SourceSpan,
    pub list_expr: Expr,
    pub clauses: Vec<Clause>,
}

/// LOAD CSV clause.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadCSVClause {
    pub with_headers: bool,
    pub source: Expr,
    pub alias: SmallName,
    /// Where the alias name was written (ADR-0867).
    pub alias_span: SourceSpan,
    pub field_terminator: Option<String>,
}

/// `USE <graph-expr>` clause.
#[derive(Debug, Clone, PartialEq)]
pub struct UseClause {
    pub graph_expr: Expr,
}

impl UseClause {
    /// The static catalog name the graph expression spells, or `None` for a
    /// computed one: a bare name (`neo4j`), a string literal, or a dotted
    /// chain of names (`composite.constituent`), however parenthesized —
    /// rendered as the dotted text. A static name names a graph and carries
    /// no row variable to read (the planner's `static_graph_name` rule over
    /// the IR, ADR-0116 §3); a computed expression (`graph.byName(x)`, a
    /// dynamic `a[k]` key) is not one. The one reading of how a parsed `USE`
    /// carries its target over the parser AST: the scope walk's variable
    /// check and the front-end's `USE system` composability rule both ask
    /// it, so every spelling the planner routes on (its rule, over the
    /// lowered IR, which has no parenthesis node) is judged alike — pinned
    /// end to end by `use_routing.rs`.
    pub fn static_graph_name(&self) -> Option<String> {
        fn name(expr: &Expr) -> Option<String> {
            match &expr.unparen().kind {
                ExprKind::Variable(name) => Some(name.to_string()),
                ExprKind::Literal(LiteralValue::String(text)) => Some(text.clone()),
                ExprKind::Property(access) => {
                    let property = access.static_property()?;
                    Some(format!("{}.{}", name(&access.expr)?, property))
                }
                _ => None,
            }
        }
        name(&self.graph_expr)
    }
}

// -- Pattern nodes --
