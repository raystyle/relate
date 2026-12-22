use relate_model::{HasSpan, SourceSpan, Spanned};
use relate_names::SmallName;

mod call;
mod catalog_params;
pub use call::*;
pub use catalog_params::{catalog_options_forms, catalog_parameter_names};
mod clause;
pub use clause::*;
mod expr;
pub use expr::*;
mod graph_type;
pub use graph_type::*;
mod pattern;
pub use pattern::*;
mod schema;
pub use schema::*;
mod search;
pub use search::*;
mod show;
pub use show::*;

/// The statement preamble mode (CIP-150): which of `EXPLAIN`/`PROFILE`
/// heads the statement, or neither. The preamble grammar is top-level
/// only and each keyword is admitted at most once, so exactly one mode
/// heads a statement — never a pair of flags that could disagree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreambleMode {
    /// No preamble keyword: the statement executes.
    #[default]
    Execute,
    /// An `EXPLAIN` preamble: the statement compiles and its plan renders,
    /// never executes.
    Explain,
    /// A `PROFILE` preamble: the statement executes with per-operator
    /// metrics attached.
    Profile,
}

/// AST node types for the Cypher parser.
///
/// The AST uses enums for Clause, Expr, and PatternElement to avoid trait objects.
/// Literal values use native Rust types (not CypherValue) since the AST is a compile-time concept.
///
/// Top-level AST node for a Cypher statement.
#[derive(Debug, Clone, Default)]
pub struct Statement {
    pub clauses: Vec<Clause>,
    pub union: Option<Box<UnionPart>>,
    /// The CIP-150 preamble mode — top-level only; every nested body
    /// carries [`PreambleMode::Execute`].
    pub preamble: PreambleMode,
    /// CIP-213 `<statement block> ::= <statement> [<next statement>...]`,
    /// `<next statement> ::= NEXT <statement>`. `next` chains this
    /// statement (which may itself carry its own `.union` chain, or be a
    /// sole `Clause::Conditional`) to the following NEXT stage's own
    /// statement (which may in turn have a `.next` of its own). `None`
    /// means this is either not part of a NEXT chain, or is its final
    /// stage. Deliberately a *sibling* field to `union`/`Conditional`
    /// rather than nested inside them: per the CIP grammar, NEXT operates
    /// on a whole `<statement>` (union-chain-or-conditional), one level
    /// above where UNION/WHEN operate, so it's threaded through the
    /// outermost `Statement` of each stage only -- a stage's own `.union`
    /// arms never carry their own independent `.next` chain.
    pub next: Option<Box<Statement>>,
    /// CIP-146/CIP-242: true when this `SingleQuery` was written as
    /// `[ USE <graph-expr> ] '{' <RegularQuery> '}'` -- top-level braces --
    /// rather than the plain unbraced form. The brace form's *content* is
    /// otherwise indistinguishable from an unbraced statement (same clause
    /// list, same `.union` chain) once parsed, but CIP-242's SHOW/TERMINATE
    /// composability rule ("Composing a SHOW command without YIELD fails")
    /// treats an explicitly brace-wrapped bare `SHOW` (e.g. `{ SHOW INDEXES
    /// }`) as *composed*, requiring `YIELD`, even though the identical
    /// clause list unbraced (`SHOW INDEXES` alone) is the lenient
    /// "canonical standalone" form that doesn't need one -- so this needs
    /// its own marker distinct from clause shape. Set only by
    /// `parse_braced_single_query`; every other `Statement` constructor
    /// leaves it `false` (via `#[derive(Default)]` field-by-field
    /// construction elsewhere).
    pub brace_wrapped: bool,
    /// CIP-231: the `DEFINE <procedure definition> | <function
    /// definition>` block parsed at the head of this statement block (only
    /// the top-level statement and braced nested bodies carry definitions;
    /// every statement-block parse site funnels through
    /// `parse_statement_block`, where they are parsed). Rewritten away --
    /// definitions and their call sites eliminated -- by the front-end
    /// resolver (`relate-front`'s `local_callables`) before lowering;
    /// the planner/executor never see local callables. `Default`-empty so
    /// the derived and hand-written constructors of un-gated statements
    /// are unchanged.
    pub definitions: Vec<LocalDefinition>,
    /// Procedure-specification-level `VALUE` definitions, scoping across the
    /// whole statement block (`clauses`, `union` arms, and `next` stages).
    pub value_defs: Vec<ValueClause>,
    /// Brace-isolated `VALUE` definitions on a single-part arm, scoping only
    /// over `clauses` of this arm.
    pub arm_value_defs: Vec<ValueClause>,
}

/// Manual `PartialEq`: every field participates except `brace_wrapped`,
/// the one deliberate exclusion — a field added to `Statement` joins this
/// comparison or the omission is a bug. `brace_wrapped` stays out because
/// the unwrap rule -- and the parser tests pinning it
/// (`test_brace_enclosed_top_level_query_is_transparent` and friends) --
/// treat a brace-wrapped `SingleQuery` as producing an AST indistinguishable
/// from its unbraced spelling; it is out-of-band provenance a couple of
/// CIP-242 composability checks read directly off the field
/// (`validate_show_composability`), not part of that observable-content
/// equivalence.
impl Statement {
    /// The end of this statement's `NEXT` chain: its true terminal stage
    /// (CIP-213), not its own first stage.
    pub fn tail_stage(&self) -> &Statement {
        let mut stage = self;
        while let Some(next) = &stage.next {
            stage = next;
        }
        stage
    }

    /// The mutable end of this statement's `NEXT` chain — [`Self::tail_stage`]'s
    /// mutable twin, the one accessor every "walk to the chain's tail and
    /// append" site routes through.
    pub fn tail_stage_mut(&mut self) -> &mut Statement {
        let mut stage = self;
        while stage.next.is_some() {
            stage = stage.next.as_deref_mut().expect("next checked is_some");
        }
        stage
    }

    /// The stage whose clauses decide what the statement projects (CIP-213):
    /// a UNION head owns the whole composite, so it stands for itself; every
    /// other statement projects through the tail of its own `NEXT` chain
    /// (`A UNION B NEXT C` parses as `(A UNION B) NEXT C`).
    pub fn projection_stage(&self) -> &Statement {
        if self.union.is_some() {
            self
        } else {
            self.tail_stage()
        }
    }

    /// The result shape of the statement's projection stage — the one
    /// derivation, over [`Self::projection_stage`] and [`branch_shape`],
    /// that the result-header naming paths read (the facade's
    /// authored-column restore, ADR-0663), never a hand-rolled walk
    /// beside it. A UNION head's own arm is the shape the composite
    /// stands for; a sole conditional's is its representative body's.
    pub fn projection_shape(&self) -> BranchShape<'_> {
        branch_shape(&self.projection_stage().clauses)
    }

    /// Whether the statement's final stage projects columns: it ends in a
    /// `RETURN`, or in a conditional / nested `CALL` subquery that does. A
    /// unit subquery call with no `RETURN` makes the enclosing arm a
    /// no-column arm.
    pub fn projects_columns(&self) -> bool {
        match self.projection_stage().clauses.last() {
            Some(Clause::Return(_)) => true,
            Some(Clause::Conditional(cc)) => {
                // The grammar guarantees at least one WHEN branch
                // (`parse_when_query` pushes one before its loop can
                // break), so an empty branch list is a broken invariant to
                // surface -- never a fabricated "does not project" verdict.
                cc.branches
                    .first()
                    .expect("a WHEN clause has at least one branch")
                    .body
                    .projects_columns()
            }
            Some(Clause::CallSubquery(inner)) => inner.statement.projects_columns(),
            _ => false,
        }
    }

    /// Whether this arm carries brace-isolated `VALUE` definitions: the
    /// arm-scope marker, stated as a named fact rather than inferred from
    /// `arm_value_defs` emptiness at each reader. Such an arm's constants
    /// scope over its own clauses only — never over sibling `UNION` arms,
    /// whose seeds start beneath them.
    pub fn is_value_isolated_arm(&self) -> bool {
        !self.arm_value_defs.is_empty()
    }

    /// This statement's whole VALUE-definition list — the
    /// procedure-specification-level `value_defs` then the brace-isolated
    /// `arm_value_defs` — the one enumeration every VALUE pass walks (the
    /// validators, the lowering and the resolver alike), so the two
    /// lists' order and pairing are stated once, never re-split per
    /// consumer.
    pub fn all_value_defs(&self) -> impl Iterator<Item = &ValueClause> {
        self.value_defs.iter().chain(&self.arm_value_defs)
    }

    /// [`Self::all_value_defs`]'s mutable twin — the one enumeration the
    /// passes that *rewrite* VALUE definitions walk (the local-callable
    /// resolver's expression rewrite), beside the read side so the pair
    /// has one home.
    pub fn all_value_defs_mut(&mut self) -> impl Iterator<Item = &mut ValueClause> {
        self.value_defs.iter_mut().chain(&mut self.arm_value_defs)
    }
}

impl PartialEq for Statement {
    fn eq(&self, other: &Self) -> bool {
        self.clauses == other.clauses
            && self.union == other.union
            && self.preamble == other.preamble
            && self.next == other.next
            && self.definitions == other.definitions
            && self.value_defs == other.value_defs
            && self.arm_value_defs == other.arm_value_defs
    }
}

/// One `<value initializer>` (`<binding variable> = <value expression>`) inside
/// a GQL `VALUE` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueBinding {
    pub name: SmallName,
    pub expr: Expr,
}

/// One `VALUE <binding> = <expr> [, <binding> = <expr> ...]` definition clause.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueClause {
    pub bindings: Vec<ValueBinding>,
}

/// CIP-231 `DEFINE` block entry: one local callable definition, parsed at
/// the head of a `<statement block>` (top level or a braced nested body)
/// and rewritten away by the front-end resolver
/// (`relate-front`'s `local_callables`) before lowering -- the
/// planner/executor never see local callables.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalDefinition {
    /// `PROCEDURE` or `FUNCTION`.
    pub kind: LocalCallableKind,
    /// The fully-qualified callable name as written (`foo.bar`), namespace
    /// segments joined on `.`. Matched against call-site names verbatim.
    pub name: SmallName,
    /// The `<callable input signature>`: parameters in declaration order.
    pub params: Vec<LocalParam>,
    /// The declared `<procedure output type>` (`(field :: T, ...)`) or
    /// `<function output type>` (`:: T`), when written.
    pub output: Option<LocalOutput>,
    /// `= <value expression>` (simple function body) or a braced
    /// `<procedure specification>` (procedure body or subquery function
    /// body).
    pub body: LocalDefinitionBody,
}

/// `DEFINE PROCEDURE` vs `DEFINE FUNCTION` (CIP-231). The two namespaces
/// are independent (CIP-230: a procedure and a function may share a name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalCallableKind {
    Procedure,
    Function,
}

/// One `<input field signature>` of a local callable (CIP-231): a field
/// name, an optional `[<typed>] <value type>`, and an optional
/// `= <value expression>` default (which makes the parameter optional).
#[derive(Debug, Clone, PartialEq)]
pub struct LocalParam {
    pub name: SmallName,
    /// The written value type, `None` when omitted (implicitly ANY).
    /// Parsed and syntactically validated, deliberately not enforced at
    /// runtime (ADR-0382).
    pub type_expr: Option<TypeExpr>,
    /// `= <value expression>`; `None` for a mandatory parameter. Defaults
    /// may not reference variables (checked at parse time).
    pub default: Option<Expr>,
}

/// A declared output type of a local callable (CIP-231): the procedure
/// form `:: (a :: INT, ...)` or the function form `:: STRING`.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalOutput {
    /// `:: (<mandatory field signature>, ...)` on a procedure.
    Fields(Vec<LocalOutputField>),
    /// `:: <value type>` on a function.
    Type(TypeExpr),
}

/// One field of a procedure's `:: (a :: INT, ...)` output signature.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalOutputField {
    pub name: SmallName,
    pub type_expr: Option<TypeExpr>,
}

/// The body of a local callable definition (CIP-231).
#[derive(Debug, Clone, PartialEq)]
pub enum LocalDefinitionBody {
    /// `FUNCTION f(...) = <value expression>` (simple function body).
    Expression(Expr),
    /// A braced `<procedure specification>`: a procedure body, or a
    /// subquery function body.
    Query(Statement),
}

/// Represents a UNION or UNION ALL between statements.
#[derive(Debug, Clone, PartialEq)]
pub struct UnionPart {
    /// Where the `UNION [ALL | DISTINCT]` keywords were written (ADR-0867).
    pub span: SourceSpan,
    pub all: bool,
    pub statement: Statement,
}

/// All clause types in the Cypher language.
#[derive(Debug, Clone, PartialEq)]
pub enum Clause {
    Match(Spanned<MatchClause>),
    Create(Spanned<CreateClause>),
    Merge(Spanned<MergeClause>),
    Delete(Spanned<DeleteClause>),
    Set(Spanned<SetClause>),
    Remove(Spanned<RemoveClause>),
    Return(Spanned<ReturnClause>),
    With(Spanned<WithClause>),
    Unwind(Spanned<UnwindClause>),
    CreateIndex(Spanned<CreateIndexClause>),
    DropIndex(Spanned<DropIndexClause>),
    CreateConstraint(Spanned<CreateConstraintClause>),
    DropConstraint(Spanned<DropConstraintClause>),
    Foreach(Spanned<ForeachClause>),
    LoadCSV(Spanned<LoadCSVClause>),
    CallSubquery(Spanned<CallSubqueryClause>),
    CallProcedure(Spanned<CallProcedureClause>),
    ShowFunctions(Spanned<ShowFunctionsClause>),
    ShowConstraints(Spanned<ShowConstraintsClause>),
    ShowIndexes(Spanned<ShowIndexesClause>),
    /// `SHOW DATABASE[S] [<name>] [YIELD ...] [WHERE ...]` / `SHOW DEFAULT
    /// DATABASE` / `SHOW HOME DATABASE` (CIP-68's singular/plural KIND
    /// acceptance; CIP-42's four non-default columns). A minimal virtual
    /// catalog -- Relate is a single-database engine, so this reports a
    /// small set of deterministic built-in databases rather than modeling
    /// real multi-database administration.
    ShowDatabases(Spanned<ShowDatabasesClause>),
    /// `SHOW [ALL|POPULATED] ROLE[S] [WITH USER[S]] [YIELD ...] [WHERE ...]`
    /// (CIP-68). A minimal virtual catalog of built-in roles.
    ShowRoles(Spanned<ShowRolesClause>),
    /// `SHOW SERVER[S] [YIELD ...] [WHERE ...]` (CIP-68). Reports a single
    /// row, matching a single-process embedded engine.
    ShowServers(Spanned<ShowServersClause>),
    /// `SHOW USER[S] [YIELD ...] [WHERE ...]` / `SHOW CURRENT USER`
    /// (CIP-68). A minimal virtual catalog of a single built-in user.
    ShowUsers(Spanned<ShowUsersClause>),
    /// `SHOW PROCEDURE[S] [YIELD ...] [WHERE ...]` (CIP-68 grammar
    /// foundation). Lists the built-in procedure names the engine's `CALL`
    /// handler recognizes.
    ShowProcedures(Spanned<ShowProceduresClause>),
    /// `SHOW SETTING[S] [<names>] [YIELD ...] [WHERE ...]` (CIP-68 grammar
    /// foundation). Relate has no configurable settings surface, so
    /// this always reports an empty catalog.
    ShowSettings(Spanned<ShowSettingsClause>),
    /// `SHOW TRANSACTION[S] [<ids>] [YIELD ...] [WHERE ...]` (CIP-68
    /// grammar foundation). Relate executes each statement to
    /// completion without exposing concurrent transaction identifiers, so
    /// this always reports an empty catalog.
    ShowTransactions(Spanned<ShowTransactionsClause>),
    /// `TERMINATE TRANSACTION[S] <ids> [YIELD ...]` (CIP-68 grammar
    /// foundation). Since `ShowTransactions` never reports a live
    /// transaction, every requested id is reported as not found.
    TerminateTransactions(Spanned<TerminateTransactionsClause>),
    /// `USE <graph-expr>` (CIP-141 feature-interaction scenarios) -- a
    /// graph-selector clause. Relate is a single-database engine, so
    /// this is parsed and scope-checked (its expression's variables must
    /// be in scope, same as any other clause) but has no runtime effect
    /// beyond that: there is no composite/multi-graph database to switch
    /// to.
    Use(Spanned<UseClause>),
    /// `FINISH` (CIP-140) -- a terminal clause producing a truly empty
    /// result (0 rows, 0 columns) instead of RETURN's projected rows,
    /// while still running any earlier updating clauses. Only the minimal
    /// semantics needed by CIP-218's `CALL (a) { FINISH }` scenario are
    /// implemented: cardinality is preserved (one output row per input
    /// row) but that row carries no columns, so it contributes nothing
    /// when merged back into an enclosing CALL's outer row.
    Finish(Spanned<()>),
    /// CIP-168: a standalone `<order by and page statement>` -- e.g.
    /// `ORDER BY n.name SKIP 1 LIMIT 3` appearing as its own clause, not
    /// attached to WITH/RETURN/YIELD. Acts as an implicit `WITH *`
    /// horizon clause: changes row order/count but never the column set,
    /// and may sit between any two other clauses (including two write
    /// clauses). See `StandaloneOrderByClause` for why this is a sequence
    /// of stages rather than three fixed fields.
    StandaloneOrderBy(Spanned<StandaloneOrderByClause>),
    /// CIP-135: a standalone conditional clause chain --
    /// `<when query> ::= <when>, {<when>}, [<else>]`. This is a *sibling*
    /// alternative to `<union query>`/`<single query>` at the `<regular
    /// query>` grammar level (see `parse_regular_query`), not an ordinary
    /// mid-statement clause -- so this variant only ever appears as the
    /// sole element of a `Statement.clauses` vec, never alongside other
    /// clauses in the same statement.
    Conditional(Spanned<ConditionalClause>),
    /// `ALTER CURRENT GRAPH TYPE SET/ADD/ALTER/DROP { <graph type
    /// specification body> }` (CIP-176/182/183's mechanism; CIP-187's
    /// constraint derivation builds on it). `body` is the full CIP-178
    /// `<graph type specification body>` grammar (node/edge type specs,
    /// property types, and constraint specs) -- see `GraphTypeBody`.
    AlterCurrentGraphType(Spanned<AlterCurrentGraphTypeClause>),
    /// `CREATE GRAPH TYPE <name> [AS] { <graph type specification body> }`
    /// (CIP-178 grammar; the `AS` keyword is CIP-180's spelling of the same
    /// body-introducing form). Registers a *named* graph type, independent
    /// of the database's single unnamed "current" graph type that `ALTER
    /// CURRENT GRAPH TYPE` manages.
    CreateGraphType(Spanned<CreateGraphTypeClause>),
    /// `SHOW GRAPH TYPE <name> [YIELD ...]` (CIP-180's SHOW surface): a
    /// single-row catalog whose `name`/`body` columns report the named
    /// graph type's own name and its CIP-180 canonical specification
    /// string.
    ShowGraphType(Spanned<ShowGraphTypeClause>),
    /// `SHOW CURRENT GRAPH TYPE [YIELD ...]` (CIP-176 overview / CIP-184):
    /// the database's persistent current graph type, reported as a single
    /// `specification` column (the CIP-180 canonical body string wrapped in
    /// `{ }`, or the literal `{}` when empty).
    ShowCurrentGraphType(Spanned<ShowCurrentGraphTypeClause>),
    /// `ALTER DATABASE <name> [IF EXISTS] SET DEFAULT LANGUAGE CYPHER
    /// <n>` (CIP-170). Under ADR-0116 §2's fixed namespaces this is the
    /// only supported `ALTER DATABASE` form; every other form is
    /// recognized and rejected at parse time with CE's
    /// `UnsupportedAdministrationCommand`.
    AlterDatabase(Spanned<AlterDatabaseClause>),
}

impl Clause {
    /// The clause's predicate-position `WHERE` root — the `WHERE` that
    /// filters the clause's own rows and so is a boolean position: the
    /// `WHERE` of a `MATCH`, a `WITH` or a `CALL … YIELD … WHERE`. The
    /// `SHOW` forms' `WHERE` is a catalogue filter, not a row predicate,
    /// and no other clause carries one. This is the one table of which
    /// clauses carry a predicate root: walkers and validators read it
    /// instead of re-matching the vocabulary.
    pub fn predicate_where(&self) -> Option<&Expr> {
        match self {
            Clause::Match(m) => m.where_expr.as_ref(),
            Clause::With(w) => w.where_expr.as_ref(),
            Clause::CallProcedure(c) => c.where_expr.as_ref(),
            _ => None,
        }
    }

    /// The clause's SET items — a `SET` clause's own items, a `MERGE`'s
    /// `ON CREATE SET` then `ON MATCH SET` items; empty for every other
    /// clause.
    pub fn set_items(&self) -> impl Iterator<Item = &SetItem> {
        let (first, second): (&[SetItem], &[SetItem]) = match self {
            Clause::Set(s) => (&s.items, &[]),
            Clause::Merge(m) => (&m.on_create, &m.on_match),
            _ => (&[], &[]),
        };
        first.iter().chain(second)
    }

    /// The Cypher clause keyword(s) for this clause — e.g. `"MATCH"`,
    /// `"SHOW INDEXES"`, `"LOAD CSV"`. Exhaustive over the enum, so a new
    /// clause cannot ship without a renderable name; the planner's
    /// `clause_keyword` delegates here rather than keeping a second table.
    pub fn keyword(&self) -> &'static str {
        match self {
            Clause::Match(_) => "MATCH",
            Clause::Create(_) => "CREATE",
            Clause::Merge(_) => "MERGE",
            Clause::Delete(_) => "DELETE",
            Clause::Set(_) => "SET",
            Clause::Remove(_) => "REMOVE",
            Clause::Return(_) => "RETURN",
            Clause::With(_) => "WITH",
            Clause::Unwind(_) => "UNWIND",
            Clause::CreateIndex(_) => "CREATE INDEX",
            Clause::DropIndex(_) => "DROP INDEX",
            Clause::CreateConstraint(_) => "CREATE CONSTRAINT",
            Clause::DropConstraint(_) => "DROP CONSTRAINT",
            Clause::Foreach(_) => "FOREACH",
            Clause::LoadCSV(_) => "LOAD CSV",
            Clause::CallSubquery(_) | Clause::CallProcedure(_) => "CALL",
            Clause::ShowFunctions(_) => "SHOW FUNCTIONS",
            Clause::ShowConstraints(_) => "SHOW CONSTRAINTS",
            Clause::ShowIndexes(_) => "SHOW INDEXES",
            Clause::ShowDatabases(_) => "SHOW DATABASES",
            Clause::ShowRoles(_) => "SHOW ROLES",
            Clause::ShowServers(_) => "SHOW SERVERS",
            Clause::ShowUsers(_) => "SHOW USERS",
            Clause::ShowProcedures(_) => "SHOW PROCEDURES",
            Clause::ShowSettings(_) => "SHOW SETTINGS",
            Clause::ShowTransactions(_) => "SHOW TRANSACTIONS",
            Clause::TerminateTransactions(_) => "TERMINATE TRANSACTIONS",
            Clause::Use(_) => "USE",
            Clause::Finish(_) => "FINISH",
            Clause::StandaloneOrderBy(_) => "ORDER BY",
            Clause::Conditional(_) => "WHEN",
            Clause::AlterCurrentGraphType(_) => "ALTER CURRENT GRAPH TYPE",
            Clause::CreateGraphType(_) => "CREATE GRAPH TYPE",
            Clause::ShowGraphType(_) => "SHOW GRAPH TYPE",
            Clause::ShowCurrentGraphType(_) => "SHOW CURRENT GRAPH TYPE",
            Clause::AlterDatabase(_) => "ALTER DATABASE",
        }
    }
}

/// The one exhaustive match over the clause vocabulary (ADR-0867): every
/// variant's span slot, for the stamp and the [`HasSpan`] read below.
macro_rules! with_clause_span {
    ($clause:expr, $c:ident => $body:expr) => {
        match $clause {
            Clause::Match($c) => $body,
            Clause::Create($c) => $body,
            Clause::Merge($c) => $body,
            Clause::Delete($c) => $body,
            Clause::Set($c) => $body,
            Clause::Remove($c) => $body,
            Clause::Return($c) => $body,
            Clause::With($c) => $body,
            Clause::Unwind($c) => $body,
            Clause::CreateIndex($c) => $body,
            Clause::DropIndex($c) => $body,
            Clause::CreateConstraint($c) => $body,
            Clause::DropConstraint($c) => $body,
            Clause::Foreach($c) => $body,
            Clause::LoadCSV($c) => $body,
            Clause::CallSubquery($c) => $body,
            Clause::CallProcedure($c) => $body,
            Clause::ShowFunctions($c) => $body,
            Clause::ShowConstraints($c) => $body,
            Clause::ShowIndexes($c) => $body,
            Clause::ShowDatabases($c) => $body,
            Clause::ShowRoles($c) => $body,
            Clause::ShowServers($c) => $body,
            Clause::ShowUsers($c) => $body,
            Clause::ShowProcedures($c) => $body,
            Clause::ShowSettings($c) => $body,
            Clause::ShowTransactions($c) => $body,
            Clause::TerminateTransactions($c) => $body,
            Clause::Use($c) => $body,
            Clause::Finish($c) => $body,
            Clause::StandaloneOrderBy($c) => $body,
            Clause::Conditional($c) => $body,
            Clause::AlterCurrentGraphType($c) => $body,
            Clause::CreateGraphType($c) => $body,
            Clause::ShowGraphType($c) => $body,
            Clause::ShowCurrentGraphType($c) => $body,
            Clause::AlterDatabase($c) => $body,
        }
    };
}

impl Clause {
    /// Records where this clause was written: the one place the parser
    /// stamps a clause's span, after its parse completes.
    pub(crate) fn stamp_span(&mut self, span: Option<relate_model::Span>) {
        with_clause_span!(self, c => c.span = SourceSpan(span))
    }
}

/// A clause knows where it was written (ADR-0867): the span of its keyword
/// through its last token.
impl HasSpan for Clause {
    fn span(&self) -> Option<relate_model::Span> {
        with_clause_span!(self, c => c.span.0)
    }
}

mod expr_children;
pub use expr_children::{ExprEdge, ExprEdgeMut};
