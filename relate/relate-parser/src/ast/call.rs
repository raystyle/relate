//! The `CALL` clause family: the procedure call and the subquery call
//! with its scope clause and transaction modifiers, split from
//! [`super::clause`] so the clause vocabulary stays one concern per file
//! (the `relate-ir` `ast/call.rs` precedent); [`super`] re-exports every
//! item, so the public path is unchanged.

use super::*;

/// CALL { ... } subquery clause.
#[derive(Debug, Clone, PartialEq)]
pub struct CallSubqueryClause {
    pub statement: Statement,
    /// CIP-141 variable scope clause: `None` for a naked `CALL { ... }`
    /// (the deprecated legacy form, where an `IMPORTING WITH` as the
    /// subquery's own first clause is the only way to correlate outer
    /// variables in); `Some(CallScope::...)` for `CALL (...) { ... }`.
    pub scope: CallScope,
    /// `OPTIONAL CALL { ... }` -- when the inline subquery yields
    /// zero rows for a given outer row, that outer row is null-padded
    /// (every column the subquery would export set to `NULL`) instead of
    /// being dropped.
    pub optional: bool,
    /// CIP-32/CIP-34/CIP-198/CIP-30 trailing `IN [<concExpr>] CONCURRENT?
    /// TRANSACTIONS [OF <n> ROW(S)] [ON ERROR ...] [REPORT STATUS AS
    /// <var>]` production. `None` for a plain `CALL { ... }` subquery.
    pub in_transactions: Option<InTransactionsClause>,
    /// Where the clause came from: written as `CALL { ... }`, an internal
    /// shell the local-callables rewrite built, or the shell a
    /// local-procedure call was rewritten into (the front end's rewrite
    /// stamps the latter two; the parser always writes
    /// [`CallOrigin::Written`]).
    pub origin: CallOrigin,
}

/// The origin of a `CALL` subquery clause: the typed fact the
/// redundant-`OPTIONAL` notification reads instead of sniffing the
/// rewritten shell.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOrigin {
    /// A `CALL { ... }` the user wrote.
    Written,
    /// The parser's synthetic wrapper around a brace-enclosed composite
    /// query (`{ … UNION … }` or `{ … NEXT … }`) appearing as a `UNION` arm
    /// or before `NEXT` with brace-isolated `VALUE` definitions. Unlike a
    /// user-written `CALL (*)`, its result replaces the arm's row rather
    /// than merging back into an enclosing row, so re-binding an outer name
    /// in its final projection is not `CALL` variable shadowing. Never
    /// user-authored, never `OPTIONAL`.
    BracedBlock,
    /// An internal shell the local-callables rewrite built that is not a
    /// procedure call itself (a local function's collect shell, a
    /// procedure body's isolating wrapper): never user-authored, never
    /// `OPTIONAL`.
    Synthesized,
    /// The inline shell a call of the named local procedure was rewritten
    /// into, with what the procedure's body outputs.
    LocalProcedure {
        name: SmallName,
        output: ProcedureOutput,
    },
    /// The parameter-importing scope call of a local-callable rewrite
    /// (`CALL (<temps>) { … }` importing the argument temps): one import
    /// per parameter that declares a type — the imported temp, the
    /// parameter's written name, and its declared type — the contract the
    /// executor's import binding type-checks per row against each row's
    /// value (an untyped parameter rides no import). Never user-authored,
    /// never `OPTIONAL`.
    LocalCallableImport { imports: Vec<ScopeImport> },
}

/// One import of a local-callable rewrite's parameter-importing scope
/// call: the fresh internal name the argument is bound to, the written
/// name of the parameter it materializes (the name a rejection reports),
/// and the parameter's declared type.
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeImport {
    pub name: SmallName,
    pub param: SmallName,
    pub type_expr: TypeExpr,
}

/// What a local procedure's body outputs: no columns (a void procedure),
/// or a column set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcedureOutput {
    Void,
    Yields,
}

/// The full `IN [<concExpr>] CONCURRENT? TRANSACTIONS [OF <n> ROW|ROWS] [ON
/// ERROR ...] [REPORT STATUS AS <var>]` production trailing a CALL
/// subquery. Parsed in its entirety (CIP-32 base batching, CIP-34
/// concurrency, CIP-198 retry, CIP-30 status/error) so later CIPs only need
/// to add validation/execution on top of this AST -- CIP-32 itself only
/// implements sequential batching plus the nesting/preceding-write
/// restrictions; concurrency and retry are parsed but currently execute as
/// plain sequential batching (see `Engine`'s `Clause::CallSubquery` arm).
#[derive(Debug, Clone, PartialEq)]
pub struct InTransactionsClause {
    /// `IN TRANSACTIONS` (no `CONCURRENT`) vs `IN [<expr>] CONCURRENT
    /// TRANSACTIONS` (CIP-34).
    pub concurrency: Concurrency,
    /// `OF <n> ROW|ROWS`. `None` means the batch size is
    /// implementation-chosen (batching[6]).
    pub batch_size: Option<Expr>,
    /// `ON ERROR CONTINUE|BREAK|FAIL|RETRY ...`. Defaults to `Fail` when
    /// `ON ERROR` is omitted.
    pub on_error: OnErrorMode,
    /// `REPORT STATUS AS <var>` (CIP-30).
    pub report_status: Option<SmallName>,
    /// CIP-260 `DISJOINT BY <exprs> | AUTO | NONE`. A concurrency hint that
    /// partitions the input rows by the listed key expressions (or lets the
    /// implementation choose / disables disjointness); it never changes the
    /// statement's result. Only legal on the `CONCURRENT` form.
    pub disjoint: Option<DisjointBy>,
}

/// `DISJOINT BY` operand.
#[derive(Debug, Clone, PartialEq)]
pub enum DisjointBy {
    /// `DISJOINT BY (<expr>, ...)`: partition rows by these deterministic
    /// key expressions.
    Expressions(Vec<Expr>),
    /// `DISJOINT BY AUTO`: the implementation picks the partitioning.
    Auto,
    /// `DISJOINT BY NONE`: no disjointness requirement.
    None,
}

impl InTransactionsClause {
    /// Every value expression of the `IN TRANSACTIONS` tail, in visit
    /// order: the CIP-34 concurrency value, the CIP-32 batch size, the
    /// CIP-198 retry duration and the `DISJOINT BY` key
    /// expressions. The exhaustive matches on the three operand enums are
    /// the slot list: a new operand variant is a compile error here until
    /// its expression is enumerated, so a consumer cannot drift from the
    /// parser shape.
    pub fn exprs(&self) -> Vec<&Expr> {
        let mut out = Vec::new();
        match &self.concurrency {
            Concurrency::Value(expr) => out.push(expr),
            Concurrency::Sequential | Concurrency::DefaultUnspecified => {}
        }
        out.extend(self.batch_size.as_ref());
        match &self.on_error {
            OnErrorMode::Retry { duration, .. } => out.extend(duration.as_ref()),
            OnErrorMode::Fail | OnErrorMode::Continue | OnErrorMode::Break => {}
        }
        match &self.disjoint {
            Some(DisjointBy::Expressions(keys)) => out.extend(keys),
            Some(DisjointBy::Auto | DisjointBy::None) | None => {}
        }
        out
    }
}

/// CIP-34 `IN [<concExpr>] CONCURRENT? TRANSACTIONS` concurrency modifier.
#[derive(Debug, Clone, PartialEq)]
pub enum Concurrency {
    /// No `CONCURRENT` keyword -- sequential (base CIP-32 form).
    Sequential,
    /// `CONCURRENT` with no explicit value -- implementation-chosen
    /// concurrency.
    DefaultUnspecified,
    /// `<expr> CONCURRENT` -- an explicit concurrency value.
    Value(Expr),
}

/// `ON ERROR ...` mode.
#[derive(Debug, Clone, PartialEq)]
pub enum OnErrorMode {
    /// The default when `ON ERROR` is omitted entirely.
    Fail,
    Continue,
    Break,
    /// CIP-198 `RETRY [FOR]? [<dur> SEC|SECOND|SECONDS]? [THEN
    /// CONTINUE|BREAK|FAIL]?`.
    Retry {
        /// `FOR <dur> SEC[OND[S]]`; `None` means the retry duration is
        /// implementation-chosen.
        duration: Option<Expr>,
        /// The mode to fall back to once retries are exhausted. Defaults to
        /// `Fail` when no `THEN` clause is given (CIP-198's documented
        /// deviation from a naive "defaults to CONTINUE" reading).
        fallback: RetryFallback,
    },
}

/// The `THEN CONTINUE|BREAK|FAIL` fallback mode of `ON ERROR RETRY`.
#[derive(Debug, Clone, PartialEq)]
pub enum RetryFallback {
    Fail,
    Continue,
    Break,
}

/// The `(...)` variable scope clause on a `CALL` subquery (CIP-141).
#[derive(Debug, Clone, PartialEq)]
pub enum CallScope {
    /// Naked `CALL { ... }` -- no scope clause at all.
    None,
    /// `CALL (*) { ... }` -- import every variable currently in scope.
    Wildcard,
    /// `CALL (a, b) { ... }` / `CALL () { ... }` -- import exactly these
    /// variables (the list may be empty).
    Vars(Vec<SmallName>),
}

impl CallScope {
    /// Whether the subquery carries a scope clause (`CALL (…) { … }` /
    /// `CALL (*) { … }`) rather than the naked `CALL { … }`. Mirrors
    /// `relate_ir::CallScope::has_scope_clause`.
    pub fn has_scope_clause(&self) -> bool {
        !matches!(self, Self::None)
    }
}

/// CALL db.procedure() YIELD ... clause.
#[derive(Debug, Clone, PartialEq)]
pub struct CallProcedureClause {
    pub procedure: SmallName,
    pub args: Vec<Expr>,
    /// Whether the procedure name was followed by an explicit argument list,
    /// including an empty `()`. Relate needs this to distinguish `CALL p`
    /// (implicit arguments) from `CALL p()` (no arguments).
    pub explicit_args: bool,
    pub yields: YieldList,
    /// CIP-159: `OPTIONAL CALL proc(...)` -- when the procedure call yields
    /// zero rows (after any `WHERE` in `YIELD`) for a given outer row, that
    /// outer row is null-padded instead of being dropped. Void-procedure
    /// and zero-outer-row semantics are handled by the engine.
    pub optional: bool,
    /// CIP-159: `WHERE` inside the `YIELD` clause -- part of the
    /// `<procedure call>` production, filtering the procedure's own result
    /// rows (may reference the outer row's variables) before they're
    /// merged into the pipeline.
    pub where_expr: Option<Expr>,
}
