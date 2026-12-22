//! The literal-type and constant vocabulary the static validation rules
//! share: the statically-known kind and value of a literal expression (the
//! core [`LiteralValueKind`] table), the arithmetic, concat, regex and
//! negate operator sets, the list-operand
//! gate ([`require_list_operand`] with the temporal-domain rejection
//! [`reject_temporal_operand`]), the operand-level temporal
//! classification ([`temporal_operand_kind`]), the deny-set static rejection
//! ([`reject_static_type_in`]), and the constant fold. The one
//! lower home [`super::static_types`] (the operator gate),
//! [`super::static_calls`] (the builtin-call argument rules) and
//! [`super::static_arithmetic`] (the quantifier/`reduce()` arithmetic
//! rules) build on, so none imports the other's vocabulary — and the
//! boolean-position policy ([`super::boolean_position`]) sits above.

use relate_core::{temporal::TemporalKind, LiteralValueKind, Value};
use relate_error::{EngineError, ErrorKind};
use relate_parser::{Expr, ExprKind, LiteralValue};

use crate::ast::number_token::{number_token, NumberToken};
use crate::ast::tree::unparen;

/// The env-less default of [`static_type_in`]: every variable is
/// runtime-decided.
pub(super) fn static_literal_type(expr: &Expr) -> Option<LiteralValueKind> {
    static_type_in(expr, &|_| None)
}

/// The one expression-type resolver, with an optional variable
/// environment: a caller holding decided variable types — `reduce`'s
/// accumulator and element — supplies them here and the resolver answers
/// the body's type through the same operator table.
///
/// The static type of an expression, or `None` when the type cannot be
/// determined without evaluation (an unbound variable, a parameter,
/// property access, function calls, `CASE`, ...). `Paren` is transparent.
///
/// Literals are the base case; the operators extend it, so a constant
/// expression whose *value* a content check cannot materialize (mixed
/// Int/Float arithmetic, division, a comparison, `NOT`) still has a
/// decided type. Inference is deliberately one-sided: it only answers
/// where the operator's result type is certain for the operand types
/// (numeric arithmetic over numerics, `+`'s String concatenation over
/// non-container scalars, comparisons and boolean operators), and returns
/// `None` everywhere else (`+` with a container or null operand may be
/// append/propagation, so it stays runtime-decided).
pub(super) fn static_type_in(
    expr: &Expr,
    env: &impl Fn(&relate_names::SmallName) -> Option<LiteralValueKind>,
) -> Option<LiteralValueKind> {
    match &unparen(expr).kind {
        // A literal, or a plan-cache placeholder for one (ADR-0503): the
        // value fold decides the type. A caller's own parameter is `None`
        // and is checked at runtime.
        ExprKind::Literal(_) | ExprKind::Parameter(_) => static_value_kind(expr),
        ExprKind::Variable(name) => env(name),
        // The shape-decided arms read relate-core's one shape home —
        // the same mapping the plan-cache hit veto's pin-model mirror
        // reads, so the two folds can never disagree about a shape.
        ExprKind::List(_) => Some(relate_core::shape_kind(relate_core::DecidedShape::List)),
        ExprKind::Map(_) => Some(relate_core::shape_kind(relate_core::DecidedShape::Map)),
        // The operator arms fold through relate-core's one operator
        // table — the same policy the plan-cache hit veto's
        // re-derivation folds through, so the cold compile and the
        // veto's re-fold can never disagree.
        ExprKind::Unary(unary) => {
            relate_core::unary_operator_kind(unary.op, static_type_in(&unary.expr, env))
        }
        ExprKind::Binary(binary) => relate_core::binary_operator_kind(
            binary.op,
            static_type_in(&binary.left, env),
            static_type_in(&binary.right, env),
        ),
        ExprKind::Comparison(_) => Some(relate_core::shape_kind(
            relate_core::DecidedShape::Comparison,
        )),
        _ => None,
    }
}

/// The literal kind of the statically-known *value* `expr` spells — the one
/// "folded value's kind" derivation, read by [`static_literal_type`]'s
/// literal/placeholder arm and by [`require_integer_argument`].
pub(super) fn static_value_kind(expr: &Expr) -> Option<LiteralValueKind> {
    static_value(expr).and_then(|value| LiteralValueKind::of_value(&value))
}

/// The element literal kinds of a list *literal*, or of the plan-cache
/// placeholder that replaced one (ADR-0503); `None` for any other spelling.
/// The one list-source derivation both list predicates read, so the
/// placeholder rule lives once.
pub(super) fn static_list_element_kinds(list: &Expr) -> Option<Vec<Option<LiteralValueKind>>> {
    match &unparen(list).kind {
        ExprKind::List(items) => Some(items.iter().map(static_literal_type).collect()),
        ExprKind::Parameter(name) => match relate_core::auto_literal(name) {
            Some(Value::List(items)) => {
                Some(items.iter().map(LiteralValueKind::of_value).collect())
            }
            _ => None,
        },
        _ => None,
    }
}

/// The statically-known *value* an expression spells: a literal, a list
/// literal of them, a sign over one, and a plan-cache placeholder (ADR-0503).
/// A caller's own parameter and every non-literal expression are `None`.
/// [`constant_value`] layers its map marker and arithmetic fold on top.
pub(super) fn static_value(expr: &Expr) -> Option<Value> {
    match &unparen(expr).kind {
        ExprKind::Literal(LiteralValue::Null) => Some(Value::Null),
        ExprKind::Literal(LiteralValue::Bool(value)) => Some(Value::Bool(*value)),
        ExprKind::Literal(LiteralValue::Integer(value)) => Some(Value::Int(*value)),
        ExprKind::Literal(LiteralValue::Float(value)) => Some(Value::Float(*value)),
        ExprKind::Literal(LiteralValue::String(value)) => {
            Some(Value::String(value.as_str().into()))
        }
        ExprKind::List(items) => {
            Value::checked_list(items.iter().map(static_value).collect::<Option<Vec<_>>>()?).ok()
        }
        ExprKind::Parameter(name) => relate_core::auto_literal(name),
        ExprKind::Unary(unary) if is_unary_plus_operator(unary.op) => static_value(&unary.expr),
        ExprKind::Unary(unary) if is_negate_operator(unary.op) => match number_token(&unary.expr) {
            Some(NumberToken::Float(value)) => Some(Value::Float(-value)),
            _ => relate_core::negate_number(&static_value(&unary.expr)?),
        },
        _ => None,
    }
}

/// Whether `expr` is a literal *spelling* — a literal, a list or map
/// literal, a sign over a literal, a plan-cache placeholder: the
/// vocabulary the planner's predicate-root rejection answers itself. A
/// constant expression over literals (`1 + 1`) is not one.
pub(super) fn is_literal_spelling(expr: &Expr) -> bool {
    match &unparen(expr).kind {
        ExprKind::List(_) | ExprKind::Map(_) => true,
        _ => static_value(unparen(expr)).is_some(),
    }
}

/// The statically-known integer value of `expr` ([`static_value`] projected
/// to `i64`); `None` for anything else.
pub(super) fn static_int_value(expr: &Expr) -> Option<i64> {
    match static_value(expr)? {
        Value::Int(value) => Some(value),
        _ => None,
    }
}

/// The statically-known string value of `expr` ([`static_value`] projected
/// to a string); `None` for anything else.
pub(super) fn static_string_value(expr: &Expr) -> Option<String> {
    match static_value(expr)? {
        Value::String(value) => Some(value.to_string()),
        _ => None,
    }
}

/// The one membership predicate: `Some(ty)` when `ty` is known and outside
/// `allowed`; an undecided type is deferred to the runtime. Read per
/// expression by [`static_type_outside`] and per list element by the
/// index-hint rule.
pub(super) fn outside(
    ty: Option<LiteralValueKind>,
    allowed: &[LiteralValueKind],
) -> Option<LiteralValueKind> {
    ty.filter(|ty| !allowed.contains(ty))
}

/// The statically-known type of `expr` when it is outside `allowed` — the one
/// view of [`outside`] the operator checks read: an undecided type is
/// deferred to the runtime, and so is any type the site admits (`Null` is
/// listed by each site that accepts it). The caller authors the rejection.
pub(super) fn static_type_outside(
    expr: &Expr,
    allowed: &[LiteralValueKind],
) -> Option<LiteralValueKind> {
    outside(static_literal_type(expr), allowed)
}

/// Attaches `node`'s source span to a rejection that carries none
/// (ADR-0800): the one spelling of "locate this check's error at this
/// node", so the operand-level gates and the per-node visitors cannot
/// drift. An error an inner gate already located keeps its tighter span.
pub(super) fn at_node<T>(node: &Expr, result: Result<T, EngineError>) -> Result<T, EngineError> {
    result.map_err(|e| e.located(node.span))
}

/// The one static-argument rejection decision every gate below spells: an
/// undecided type is deferred to the runtime, a known type inside `allowed`
/// passes, and anything else is the caller's authored sentence under the
/// caller's error class.
fn reject_static_type(
    ty: Option<LiteralValueKind>,
    allowed: &[LiteralValueKind],
    kind: ErrorKind,
    detail: impl FnOnce(&LiteralValueKind) -> String,
) -> Result<(), EngineError> {
    match outside(ty, allowed) {
        Some(ty) => Err(EngineError::semantic(kind, detail(&ty))),
        None => Ok(()),
    }
}

/// Reject `expr` when its static type is outside `allowed`, with the
/// caller's authored sentence, under the `InvalidArgumentType` class. An
/// undecided type is deferred to the runtime. The one gate most static
/// checks spell.
pub(super) fn require_static_type(
    expr: &Expr,
    allowed: &[LiteralValueKind],
    detail: impl FnOnce(&LiteralValueKind) -> String,
) -> Result<(), EngineError> {
    require_static_type_kind(expr, allowed, ErrorKind::InvalidArgumentType, detail)
}

/// The one list-operand gate the `IN`, quantifier and `allReduce()` list
/// positions read, both halves stated once: a statically-known operand
/// outside `LIST_OR_NULL` is the position's rejection, and a
/// temporal-returning builtin call is the same rejection —
/// [`reject_temporal_operand`] owns that half, the list positions
/// keeping their own sentence. `phrase` is the position's own sentence
/// head (`"IN requires a list"`, `"quantifier needs a list"`), so each
/// position keeps its authored wording while one gate owns the rule.
pub(super) fn require_list_operand(operand: &Expr, phrase: &str) -> Result<(), EngineError> {
    require_static_type(operand, LIST_OR_NULL, |ty| {
        format!("{phrase}, got {}", ty.name())
    })?;
    reject_temporal_operand(operand, |_| format!("{phrase}, got a temporal value"))
}

/// The one spelling of live's STRING-operand mismatch sentence — `Type
/// mismatch: expected String but was Integer`, the offending kind in its
/// CamelCase name — that every STRING-requiring static site renders (the
/// `=~` operand, the temporal constructors' pattern, the statically-typed
/// STRING builtin inputs); each site keeps its own error class.
pub(super) fn string_type_mismatch(ty: &LiteralValueKind) -> String {
    format!("Type mismatch: expected String but was {}", ty.camel_name())
}

/// The temporal kind a direct builtin call's catalog-declared return
/// type carries: the constructors, the clock spellings (`date.realtime()`,
/// `datetime.transaction()`, …) and the value-accessing builtins
/// (`duration.between()`, `<kind>.truncate()`, `datetime.fromepoch()`, …)
/// all declare one temporal value or null as their result domain,
/// knowable by the call's name alone, whatever its arguments spell
/// (REL8-2761 — the constructor-only classification let the accessor
/// spellings past the absorbing-constant fold). The classifier is
/// case-insensitive and allocates nothing, so no caller folds or copies
/// the name first. `None` for every other call; the static rules read
/// it through [`temporal_operand_kind`], its operand-level shape.
fn temporal_return_kind(call: &relate_parser::FunctionCallExpr) -> Option<TemporalKind> {
    call.name
        .with_str(relate_core::temporal::builtin_temporal_kind)
}

/// The temporal kind an *operand* spells when it is a direct builtin
/// call — [`temporal_return_kind`]'s paren-transparent operand shape, the
/// one classification walk (`unparen` → call → classifier) the static
/// rules read, so the walk cannot fork per rule: the `IN` list rule
/// ([`reject_temporal_operand`]) and the unary-minus duration rule
/// (`static_types`' negation gate). `None` for every other operand —
/// the kind of a row-decided value is the runtime's to answer.
pub(super) fn temporal_operand_kind(operand: &Expr) -> Option<TemporalKind> {
    match &unparen(operand).kind {
        ExprKind::FunctionCall(call) => temporal_return_kind(call),
        _ => None,
    }
}

/// The temporal-domain rejection, stated once: a temporal-returning
/// builtin call's declared result domain is one temporal value or null,
/// never what a value-reading position requires, so the position rejects
/// it with its own sentence — live Neo4j 2026.11 (Cypher 25) reports the
/// same compile-time mismatch (`Type mismatch: expected List<T> but was
/// Date`). The result type is the call's declared one, not the
/// arguments', so every argument spelling qualifies — a folding
/// constant, a parameter, a clock map, null — and the classification is
/// the one [`temporal_operand_kind`] walk, constructors and accessor
/// spellings alike (REL8-2761). `detail` receives the classified kind,
/// so a position either names it (the unary-minus arm's `expected Float
/// or Integer but was <Kind>`) or keeps its own sentence (the list
/// positions' `got a temporal value`). A list operand of temporal
/// *elements* (`x IN [date('2024-01-01')]`) is a list and stays the
/// runtime's to answer, as does every operand whose type only a row
/// decides.
pub(super) fn reject_temporal_operand(
    operand: &Expr,
    detail: impl FnOnce(TemporalKind) -> String,
) -> Result<(), EngineError> {
    if let Some(kind) = temporal_operand_kind(operand) {
        return at_node(
            operand,
            Err(EngineError::semantic(
                ErrorKind::InvalidArgumentType,
                detail(kind),
            )),
        );
    }
    Ok(())
}

/// [`require_static_type`] under a caller-chosen error class — the
/// operand-mismatch sites Neo4j reports as `UnexpectedSyntax` or
/// `InvalidConcatenationOperand` rather than `InvalidArgumentType`.
pub(super) fn require_static_type_kind(
    expr: &Expr,
    allowed: &[LiteralValueKind],
    kind: ErrorKind,
    detail: impl FnOnce(&LiteralValueKind) -> String,
) -> Result<(), EngineError> {
    at_node(
        expr,
        reject_static_type(static_literal_type(expr), allowed, kind, detail),
    )
}

/// The deny-set sibling of [`require_static_type_kind`]: reject `expr`
/// when its statically-known type is one of `denied` — the membership a
/// position that admits every kind but one reads, which no allowed set
/// can spell — under the caller's class with the caller's authored
/// detail. An undecided type is deferred to the runtime, as in every
/// gate here; the one deny-set reader today is the range-subscript
/// STRING rule (`static_types`). Its deny set lives here, beside the
/// gate that reads it — never in the allowed-set block, whose `*_OR_*`
/// shape names the opposite polarity.
pub(super) fn reject_static_type_in(
    expr: &Expr,
    denied: &[LiteralValueKind],
    kind: ErrorKind,
    detail: impl FnOnce() -> String,
) -> Result<(), EngineError> {
    match static_literal_type(expr) {
        Some(ty) if denied.contains(&ty) => {
            at_node(expr, Err(EngineError::semantic(kind, detail())))
        }
        _ => Ok(()),
    }
}

/// The range-subscript rule's deny set — the one statically-known kind
/// that position refuses (a STRING operand): every other kind stays the
/// runtime's, null included, so no allowed set can spell the membership.
pub(super) const STRING_DENIED: &[LiteralValueKind] = &[LiteralValueKind::String];

/// The class a list element must not have for quantifier arithmetic: a
/// statically known literal type that is neither numeric nor null (STRING,
/// BOOLEAN, a nested LIST, a MAP). Shared by the AST arm and the plan-cache
/// `Value` arm of [`list_literal_all_non_numeric`], and by
/// `static_calls`' numeric-list gate.
pub(super) fn non_numeric_leaf_class(ty: LiteralValueKind) -> bool {
    !ty.is_numeric() && ty != LiteralValueKind::Null
}

/// The types an integer argument site admits as a statically-known literal:
/// the integer itself.
pub(super) const INTEGER_ONLY: &[LiteralValueKind] = &[LiteralValueKind::Integer];

/// [`INTEGER_ONLY`] plus a literal NULL, which the runtime owns per row.
pub(super) const INTEGER_OR_NULL: &[LiteralValueKind] =
    &[LiteralValueKind::Integer, LiteralValueKind::Null];

/// A STRING operand, plus NULL (which propagates).
pub(super) const STRING_OR_NULL: &[LiteralValueKind] =
    &[LiteralValueKind::String, LiteralValueKind::Null];

/// A LIST operand, plus NULL (which propagates).
pub(super) const LIST_OR_NULL: &[LiteralValueKind] =
    &[LiteralValueKind::List, LiteralValueKind::Null];

/// A MAP operand, plus NULL (which propagates).
pub(super) const MAP_OR_NULL: &[LiteralValueKind] =
    &[LiteralValueKind::Map, LiteralValueKind::Null];

/// `||`'s operand set: a STRING or a LIST, plus NULL.
pub(super) const STRING_OR_LIST_OR_NULL: &[LiteralValueKind] = &[
    LiteralValueKind::String,
    LiteralValueKind::List,
    LiteralValueKind::Null,
];

/// The types a boolean position admits: BOOLEAN, plus NULL (three-valued
/// logic). The one table the boolean-position policy's derived types
/// read (`static_result`'s `may_be_boolean`).
pub(super) const BOOLEAN_OR_NULL: &[LiteralValueKind] =
    &[LiteralValueKind::Boolean, LiteralValueKind::Null];

/// The list-by-construction shapes, as data: the one vocabulary the
/// boolean-position policy (`boolean_position`) and the system-database
/// graph-read policy (`validate::show`'s phrase, through
/// [`is_graph_reading_construction`]) both read, so the "a list by
/// construction" fact is asked once.
#[derive(Clone, Copy)]
pub(super) enum ListConstruction {
    /// A list comprehension (`[x IN xs | …]`).
    Comprehension,
    /// A `COLLECT { … }` subquery expression.
    CollectSubquery,
    /// A pattern comprehension (`[(n)-->(m) | m]`).
    PatternComprehension,
}

impl ListConstruction {
    /// Whether the construction reads the graph by itself — a `COLLECT
    /// { }` subquery or a pattern comprehension do, a list comprehension
    /// does not. Exhaustive, so a new shape decides here.
    fn reads_graph(self) -> bool {
        match self {
            Self::CollectSubquery | Self::PatternComprehension => true,
            Self::Comprehension => false,
        }
    }
}

/// The list-construction shape `expr` spells, or `None` for any other
/// expression. Paren-transparent at entry, like the module's other shape
/// resolvers (`static_type_in`, `static_value`, `constant_value`), so
/// every reader answers the same expression identically and no caller
/// remembers a precondition.
pub(super) fn list_construction(expr: &Expr) -> Option<ListConstruction> {
    match &unparen(expr).kind {
        ExprKind::ListComprehension(_) => Some(ListConstruction::Comprehension),
        ExprKind::CollectSubquery(_) => Some(ListConstruction::CollectSubquery),
        ExprKind::PatternComprehension(_) => Some(ListConstruction::PatternComprehension),
        _ => None,
    }
}

/// Whether the expression is a list construction that reads the graph
/// ([`ListConstruction::reads_graph`]) — the projection the
/// system-database graph-read policy
/// (`validate::show::system_graph_read_phrase`) reads.
pub(super) fn is_graph_reading_construction(expr: &Expr) -> bool {
    list_construction(expr).is_some_and(ListConstruction::reads_graph)
}

/// The one spelling of "this argument must be an integer": reject a
/// statically-known *literal* (or plan-cache placeholder) whose type is
/// outside `allowed` ([`INTEGER_ONLY`] or [`INTEGER_OR_NULL`] — a literal
/// NULL is either deferred to the runtime, which owns the per-row decision,
/// or a compile-time type error, CIP-34's concurrency value). An expression
/// whose value the fold declines — a variable, a parameter, a constant
/// *expression* — keeps its runtime decision (ADR-0175's recorded deviation
/// for `SKIP 0.0/0.0`).
pub(super) fn require_integer_argument(
    expr: &Expr,
    what: &str,
    allowed: &[LiteralValueKind],
) -> Result<(), EngineError> {
    reject_static_type(
        static_value_kind(expr),
        allowed,
        ErrorKind::InvalidArgumentType,
        |ty| format!("{what} requires an integer value, got {}", ty.name()),
    )
}

/// The arithmetic-operator vocabulary: the six binary operators whose result
/// type their operands decide, and that the static rejection rules search
/// a body for. The one table, as a type, so a reader matching on it is
/// exhaustive; the quantifier rule's failing-operator set is this one minus
/// `+`, which is also string concatenation and list append and so is not a
/// guaranteed type error.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArithmeticOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Power,
}

impl ArithmeticOp {
    /// The operator `op` spells, `None` for any non-arithmetic spelling.
    pub(super) fn of(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Subtract,
            "*" => Self::Multiply,
            "/" => Self::Divide,
            "%" => Self::Modulo,
            "^" => Self::Power,
            _ => return None,
        })
    }

    /// The operator's AST spelling — the text relate-core's operator
    /// table keys on, so a reader holding the enum never re-derives it.
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Subtract => "-",
            Self::Multiply => "*",
            Self::Divide => "/",
            Self::Modulo => "%",
            Self::Power => "^",
        }
    }

    /// Whether the operator also concatenates and appends: `+` alone.
    /// Only two decided scalars give its result a type (the
    /// strict-arithmetic readers' row); its operand mismatch is the
    /// `+` rule in `static_result::operand` (REL8-2891 item 4), not the
    /// pairwise signature the other operators read.
    pub(super) fn is_concatenating(self) -> bool {
        self == Self::Add
    }
}

/// Whether `op` is one of the [`ArithmeticOp`]s.
pub(super) fn is_arithmetic_op(op: &str) -> bool {
    ArithmeticOp::of(op).is_some()
}

/// The list/string concatenation operator (`||`): the static-layer
/// operator lexicon beside [`is_arithmetic_op`], so an operator spelling
/// lives beside the checks that read it — never inline at a use site.
pub(super) fn is_concat_operator(op: &str) -> bool {
    op == "||"
}

/// The regex match operator (`=~`): the [`is_concat_operator`] contract.
pub(super) fn is_regex_operator(op: &str) -> bool {
    op == "=~"
}

/// The unary negation operator (`-`): the [`is_concat_operator`] contract
/// — an operator spelling lives beside the checks that read it, never
/// inline at a use site.
pub(super) fn is_negate_operator(op: &str) -> bool {
    op == "-"
}

/// The unary plus operator (`+`): the [`is_negate_operator`] sibling —
/// the pair is the module's sign vocabulary, so the value fold's two
/// guards and the type resolver's sign arm read the lexicon instead of
/// re-deriving a spelling inline.
pub(super) fn is_unary_plus_operator(op: &str) -> bool {
    op == "+"
}

/// A constant operand's fold outcome. `Map` is a map literal: its *type* is
/// decided by syntax alone (and rejected by the type rule at the operand or
/// as a list member), but the fold never materializes it — neither its
/// entries nor an empty-map placeholder stand in for the real value.
#[derive(Debug)]
pub(super) enum FoldedConstant {
    Value(Value),
    /// A map literal, at the operand itself or nested in a constant list.
    /// `{a: $p}` is as constant-typed as `{a: 1}`: the entries are never
    /// read, so their foldability is irrelevant.
    Map,
}

/// The constant subset the compile-time fold evaluates: [`static_value`]'s
/// literal vocabulary plus the map marker and checked arithmetic. `None` is a
/// fold decline, never an error: the expression keeps its runtime semantics,
/// and the executor's shared rule checks it on each row. A map literal
/// anywhere in a constant list is reported as [`FoldedConstant::Map`], so it
/// cannot slip past both the fold and the type check.
pub(super) fn constant_value(expr: &Expr) -> Option<FoldedConstant> {
    match &unparen(expr).kind {
        ExprKind::Map(_) => Some(FoldedConstant::Map),
        ExprKind::List(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                match constant_value(item)? {
                    FoldedConstant::Value(value) => values.push(value),
                    FoldedConstant::Map => return Some(FoldedConstant::Map),
                }
            }
            Value::checked_list(values).ok().map(FoldedConstant::Value)
        }
        ExprKind::Binary(binary) => match (
            constant_value(&binary.left)?,
            constant_value(&binary.right)?,
        ) {
            (FoldedConstant::Value(left), FoldedConstant::Value(right)) => {
                constant_binary(binary.op, left, right).map(FoldedConstant::Value)
            }
            // A map literal under an operator is not a statically-typed
            // operand of this module's contract; the runtime decides it.
            _ => None,
        },
        _ => static_value(unparen(expr)).map(FoldedConstant::Value),
    }
}

/// Checked constant arithmetic and string concatenation. Anything whose
/// result is not decided here (mixed numeric types, division, overflow)
/// declines the fold; its *type* is still decided by
/// [`static_literal_type`], so the operand cannot escape validation.
pub(super) fn constant_binary(op: &str, left: Value, right: Value) -> Option<Value> {
    match (op, left, right) {
        ("+" | "||", Value::String(a), Value::String(b)) => {
            Some(Value::String(format!("{a}{b}").into()))
        }
        ("+", Value::Int(a), Value::Int(b)) => a.checked_add(b).map(Value::Int),
        ("-", Value::Int(a), Value::Int(b)) => a.checked_sub(b).map(Value::Int),
        ("*", Value::Int(a), Value::Int(b)) => a.checked_mul(b).map(Value::Int),
        ("+", Value::Float(a), Value::Float(b)) => Some(Value::Float(a + b)),
        ("-", Value::Float(a), Value::Float(b)) => Some(Value::Float(a - b)),
        ("*", Value::Float(a), Value::Float(b)) => Some(Value::Float(a * b)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::tree::tests::return_expr_of;

    /// The recognizer owns the paren transparency: a parenthesised
    /// construction answers exactly like its bare twin, and the
    /// graph-reading projection excludes the list comprehension.
    #[test]
    fn the_list_construction_recognizer_is_paren_transparent() {
        for (query, reads_graph) in [
            ("RETURN COLLECT { MATCH (m) RETURN m } AS c", true),
            ("RETURN (COLLECT { MATCH (m) RETURN m }) AS c", true),
            ("RETURN ([(n)-->(m) | m]) AS c", true),
            ("RETURN ([x IN [1] | x]) AS c", false),
            ("RETURN [1] AS c", false),
        ] {
            let expr = return_expr_of(query);
            assert_eq!(
                is_graph_reading_construction(&expr),
                reads_graph,
                "`{query}`"
            );
        }
        assert!(matches!(
            list_construction(&return_expr_of("RETURN ([x IN [1] | x]) AS c")),
            Some(ListConstruction::Comprehension)
        ));
    }
}
