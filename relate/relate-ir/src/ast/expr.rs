//! The expression model: [`Expr`] and the small types its variants
//! carry ([`MapProjectionItem`], [`VectorMetric`], the list-predicate
//! quantifier [`QuantifierKind`], and the type expressions
//! [`TypeExpr`]/[`PredefinedType`] its `::`-typed variants read), with
//! the methods that answer questions about an expression itself, plus
//! the binary-operator vocabulary's shared facts ([`BinaryOp`]'s token
//! spelling, boolean connectives, and absorbing-constant fold). Split
//! from [`super`] so the statement/clause vocabulary and the
//! expression vocabulary stay one concern per file; [`super`]
//! re-exports every item, so the public path is unchanged
//! (`ast::call` sets the same precedent).

use super::{BinaryOp, ChronoOp, LabelExpr, PathPattern, Query, UnaryOp};
use relate_names::{FunctionName, PropKeyId, SmallName, Token};

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Executor-internal eager value; never produced by either parser.
    RuntimeValue(relate_core::Value),
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Parameter(String),
    Variable(SmallName),
    Star,
    Property {
        expr: Box<Expr>,
        key: SmallName,
        /// Token of `key`, set when planning resolves it against a store
        /// (ADR-0541); `Unresolved` before.
        key_id: Token<PropKeyId>,
    },
    DynamicProperty {
        expr: Box<Expr>,
        key: Box<Expr>,
    },
    LabelPredicate {
        expr: Box<Expr>,
        label_expr: LabelExpr,
        strict: bool,
    },
    Map(Vec<(String, Expr)>),
    List(Vec<Expr>),
    /// `PATH [n1, r1, n2, ...]`: the path constructor over its element list.
    PathConstruct {
        elements: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Function {
        /// Compares ASCII case-insensitively for identity while `Display` and
        /// `with_str` preserve the authored spelling.
        name: FunctionName,
        distinct: bool,
        args: Vec<Expr>,
    },
    CountStar,
    /// The value of the enclosing [`Expr::Case::operand`]: names the
    /// once-evaluated test operand inside the arm predicates. The executor
    /// evaluates the operand first, parks its value in a hidden row column,
    /// and runs the arm predicates against that row, where this node reads
    /// it back. Evaluated anywhere else it is an internal error, never a
    /// value.
    CaseOperand,
    Case {
        /// The simple form's test operand when it is not a stable read: the
        /// executor evaluates it once per CASE evaluation and every arm
        /// predicate reads that value through [`Expr::CaseOperand`]. `None`
        /// for the searched form and for a stable operand, which the parser
        /// repeats in each predicate.
        operand: Option<Box<Expr>>,
        /// `(predicate, result)` pairs, evaluated as booleans in order. The
        /// parser lowers a simple-CASE test operand into each arm's
        /// predicate, so every arm is a predicate whatever the CASE form.
        when_then: Vec<(Expr, Expr)>,
        else_expr: Option<Box<Expr>>,
    },
    Subscript {
        expr: Box<Expr>,
        index: Box<Expr>,
    },
    Slice {
        expr: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
    },
    ListComp {
        ident: SmallName,
        list: Box<Expr>,
        predicate: Option<Box<Expr>>,
        projection: Box<Expr>,
    },
    /// CIP-272 map comprehension (lowered from the parser's
    /// `MapComprehension`).
    MapComp {
        /// Key binding of a map source (`None` for a list source).
        key_ident: Option<SmallName>,
        value_ident: SmallName,
        source: Box<Expr>,
        predicate: Option<Box<Expr>>,
        key_expr: Box<Expr>,
        value_expr: Box<Expr>,
    },
    Quantifier {
        kind: QuantifierKind,
        ident: SmallName,
        list: Box<Expr>,
        predicate: Box<Expr>,
    },
    Reduce {
        accumulator: SmallName,
        initial: Box<Expr>,
        ident: SmallName,
        list: Box<Expr>,
        expression: Box<Expr>,
    },
    AllReduce {
        accumulator: SmallName,
        initial: Box<Expr>,
        ident: SmallName,
        list: Box<Expr>,
        expression: Box<Expr>,
        predicate: Box<Expr>,
    },
    IsType {
        expr: Box<Expr>,
        type_expr: TypeExpr,
        negated: bool,
    },
    IsNormalized {
        expr: Box<Expr>,
        form: Option<String>,
        negated: bool,
    },
    ChronoCompare {
        left: Box<Expr>,
        op: ChronoOp,
        right: Box<Expr>,
        negated: bool,
    },
    /// Map projection `expr { key: value, .key, var, .* }`. Typed form of
    /// what used to be tunnelled through a `__map_projection` pseudo-call.
    MapProjection {
        expr: Box<Expr>,
        items: Vec<MapProjectionItem>,
    },
    /// CIP-214 distance-metric keyword (e.g. the `EUCLIDEAN` in
    /// `vector_distance(a, b, EUCLIDEAN)`), resolved at lowering from the
    /// bare identifier in the final argument of `vector_distance` /
    /// `vector_norm`. Only meaningful as an argument to those functions.
    DistanceMetric(VectorMetric),
    PatternPred {
        path: PathPattern,
    },
    ShortestPath {
        all: bool,
        path: PathPattern,
    },
    ExistsSubquery {
        query: Query,
        origin: SubqueryOrigin,
    },
    CountSubquery {
        query: Query,
        origin: SubqueryOrigin,
    },
    CollectSubquery {
        query: Query,
        origin: SubqueryOrigin,
    },
}

/// The spelling an expression-subquery body (`EXISTS`/`COUNT`/`COLLECT`)
/// was lowered from: the two differ in what the body's pattern may do with
/// an outer name.
#[derive(Debug, Clone, PartialEq)]
pub enum SubqueryOrigin {
    /// A user-written `EXISTS`/`COUNT`/`COLLECT { … }`: its pattern may
    /// shadow an outer non-entity name, and rebinding an outer entity name
    /// is the `VariableAlreadyBound` error.
    Subquery,
    /// The body the front synthesized from a pattern comprehension
    /// (ADR-0685), or the `EXISTS` body an emptiness test over one reduces
    /// it to: every outer name its pattern mentions joins, so an outer
    /// non-entity name there is a type conflict. `path_shadow` is the
    /// comprehension's path variable, which shadows any outer name of the
    /// same spelling for the body's whole scope, so the nested seed must
    /// not import it.
    Comprehension { path_shadow: Option<SmallName> },
}

impl SubqueryOrigin {
    /// The name the body's own path variable shadows, if any — only a
    /// comprehension's body carries one.
    pub fn path_shadow(&self) -> Option<&SmallName> {
        match self {
            SubqueryOrigin::Subquery => None,
            SubqueryOrigin::Comprehension { path_shadow } => path_shadow.as_ref(),
        }
    }
}

/// One entry of a map projection (`Expr::MapProjection`).
#[derive(Debug, Clone, PartialEq)]
pub enum MapProjectionItem {
    /// Explicit `key: value` entry.
    KeyValue { key: SmallName, value: Expr },
    /// `.key` property shorthand, read from the projection target.
    Property { key: SmallName },
    /// Bare variable entry: `var` shorthand for `var: var`.
    Variable { name: SmallName },
    /// `.*`: every property of the target.
    AllProperties,
}

/// CIP-214 distance metric for `vector_distance` / `vector_norm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorMetric {
    Euclidean,
    EuclideanSquared,
    Manhattan,
    Cosine,
    Dot,
    Hamming,
}

impl VectorMetric {
    /// Every metric with its keyword — the one vocabulary table
    /// [`from_name`](Self::from_name) parses and [`name`](Self::name)
    /// renders, so a new variant cannot parse without also rendering.
    /// Public beyond the crate so downstream storable-subset tests
    /// iterate the table itself: a new variant is covered by
    /// construction, never by a re-derived literal list.
    pub const ALL: [(&'static str, Self); 6] = [
        ("EUCLIDEAN", Self::Euclidean),
        ("EUCLIDEAN_SQUARED", Self::EuclideanSquared),
        ("MANHATTAN", Self::Manhattan),
        ("COSINE", Self::Cosine),
        ("DOT", Self::Dot),
        ("HAMMING", Self::Hamming),
    ];

    /// Parse the bare metric keyword (case-insensitive). `None` when the
    /// identifier is not a known metric, in which case lowering leaves it as
    /// an ordinary variable reference for the binder to reject.
    pub fn from_name(name: &str) -> Option<Self> {
        let upper = name.to_ascii_uppercase();
        Self::ALL
            .into_iter()
            .find(|(keyword, _)| *keyword == upper)
            .map(|(_, metric)| metric)
    }

    pub fn name(self) -> &'static str {
        Self::ALL
            .into_iter()
            .find(|(_, metric)| *metric == self)
            .map(|(keyword, _)| keyword)
            .expect("every VectorMetric is listed in ALL")
    }
}

/// One scope-bearing payload: the subquery body or the pattern payload
/// a scope-bearing variant carries — the two halves
/// [`Expr::bearing`](Expr::bearing) unifies for the payload-bearing
/// walkers.
// `Eq` stays off: the payloads it borrows (`Query`, `PathPattern`)
// implement `PartialEq` only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bearing<'a> {
    Subquery {
        query: &'a Query,
        shadow: Option<&'a SmallName>,
    },
    Pattern(&'a PathPattern),
}

impl Expr {
    /// A static property access `expr.key`, its key token minted
    /// [`Token::Unresolved`] (planning resolves it, ADR-0541).
    pub fn property(expr: Expr, key: SmallName) -> Expr {
        Expr::Property {
            expr: Box::new(expr),
            key,
            key_id: Token::Unresolved,
        }
    }

    /// One boolean expression folded from `parts` as a left-associative
    /// `AND` chain — the one constructor every conjunct-list folder calls
    /// (the planner's WHERE conjunct folding, the SEARCH window split's
    /// score half), nesting exactly the way the planner's original fold
    /// did so plans are unchanged. `None` when `parts` is empty: no
    /// conjuncts are no expression, never a fabricated `true`.
    pub fn conjunction(parts: impl IntoIterator<Item = Expr>) -> Option<Expr> {
        let mut parts = parts.into_iter();
        let first = parts.next()?;
        Some(parts.fold(first, |combined, next| Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(combined),
            right: Box::new(next),
        }))
    }

    /// Fold a seek predicate into a value. Literals fold directly.
    /// Parameters resolve through `params`. `RuntimeValue` is already a
    /// value. `None` means the expression is not a seek constant.
    pub fn seek_value(
        &self,
        params: &std::collections::BTreeMap<String, relate_core::Value>,
    ) -> Option<relate_core::Value> {
        use relate_core::Value;
        match self {
            Expr::Null => Some(Value::Null),
            Expr::Bool(value) => Some(Value::Bool(*value)),
            Expr::Int(value) => Some(Value::Int(*value)),
            Expr::Float(value) => Some(Value::Float(*value)),
            Expr::String(value) => Some(Value::String(std::sync::Arc::from(value.as_str()))),
            Expr::Parameter(name) => params.get(name).cloned(),
            Expr::RuntimeValue(value) => Some(value.clone()),
            _ => None,
        }
    }

    /// A literal or parameter that a planner may store on a pattern
    /// property map: the value forms [`seek_value`](Self::seek_value) folds
    /// without a runtime row. `Parameter` is a seek constant even though its
    /// value is only known at run time; `RuntimeValue` folds through
    /// `seek_value` but is too late for the planner.
    ///
    /// The set is stated directly instead of probed through `seek_value`,
    /// so a future parameterless arm there does not silently widen what the
    /// planner folds.
    pub fn is_seek_const(&self) -> bool {
        matches!(
            self,
            Expr::Null
                | Expr::Bool(_)
                | Expr::Int(_)
                | Expr::Float(_)
                | Expr::String(_)
                | Expr::Parameter(_)
        )
    }

    /// The one scope-bearing payload classification: the subquery body (with
    /// any path-comprehension shadow binding it introduces) or the pattern
    /// payload a scope-bearing variant carries, so a payload-bearing walker's
    /// prologue is one exhaustive match on [`bearing`](Self::bearing) instead
    /// of one accessor probe per half.
    pub fn bearing(&self) -> Option<Bearing<'_>> {
        if let Some(path) = self.pattern_path() {
            return Some(Bearing::Pattern(path));
        }
        match self {
            Expr::ExistsSubquery { query, origin }
            | Expr::CountSubquery { query, origin }
            | Expr::CollectSubquery { query, origin } => Some(Bearing::Subquery {
                query,
                shadow: origin.path_shadow(),
            }),
            _ => None,
        }
    }

    /// The pattern payload this expression carries, if it is a
    /// pattern-carrying variant (a pattern predicate, or the
    /// expression-form `shortestPath`), else `None` — the pattern half's
    /// twin of [`subquery_body`](Self::subquery_body), so a fold needing
    /// the path consults one accessor instead of re-listing the variants
    /// in every consumer's match.
    pub fn pattern_path(&self) -> Option<&PathPattern> {
        match self {
            Expr::PatternPred { path } | Expr::ShortestPath { path, .. } => Some(path),
            _ => None,
        }
    }

    /// The subquery body this expression opens, if it is an
    /// expression-subquery variant (`EXISTS`/`COUNT`/`COLLECT`), else
    /// `None` — projected from [`bearing`](Self::bearing) so subquery-variant
    /// recognition stays in one place.
    pub fn subquery_body(&self) -> Option<&Query> {
        match self.bearing() {
            Some(Bearing::Subquery { query, .. }) => Some(query),
            Some(Bearing::Pattern(_)) | None => None,
        }
    }
}

/// The binary-operator vocabulary's shared facts, beside the operators they
/// name: the token spelling every rendering and operator-naming message
/// reads, the boolean-connective set, and the absorbing-constant fold.
impl BinaryOp {
    /// The operator's Cypher token — the one spelling every message naming
    /// an operator reads (ADR-0511's boolean-operand rejection among them)
    /// and the one expression rendering spells, so no site re-spells the
    /// vocabulary.
    pub fn as_str(self) -> &'static str {
        match self {
            BinaryOp::Or => "OR",
            BinaryOp::Xor => "XOR",
            BinaryOp::And => "AND",
            BinaryOp::Eq => "=",
            BinaryOp::Neq => "<>",
            BinaryOp::Lt => "<",
            BinaryOp::Gt => ">",
            BinaryOp::Lte => "<=",
            BinaryOp::Gte => ">=",
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Pow => "^",
            BinaryOp::Concat => "+",
            BinaryOp::In => "IN",
            BinaryOp::StartsWith => "STARTS WITH",
            BinaryOp::EndsWith => "ENDS WITH",
            BinaryOp::Contains => "CONTAINS",
            BinaryOp::Regex => "=~",
        }
    }

    /// Whether the operator is a boolean connective (`AND`/`OR`/`XOR`):
    /// exactly the operators whose operands are predicate positions.
    pub fn is_boolean(self) -> bool {
        matches!(self, BinaryOp::And | BinaryOp::Or | BinaryOp::Xor)
    }

    /// The constant this binary node folds to when an operand is the
    /// operator's absorbing boolean constant (`x OR true` → `true`,
    /// `x AND false` → `false`), or `None` when it does not fold. Exact
    /// under Cypher's three-valued logic (`null OR true` is `true`,
    /// `null AND false` is `false`). A runtime-value shortcut only: both
    /// operands are still lowered and variable-resolved first, unconditionally
    /// (REL8-2583: `true OR zz` still raises `Variable 'zz' not defined`) —
    /// this never exempts an operand from name resolution. Two readers apply
    /// it after that resolution: the planner (`relate-planner::expr_check`)
    /// exempts a folded-away operand from the static boolean-operand *type*
    /// rule (ADR-0511), and the executor (`relate-executor`'s scalar and
    /// aggregate evaluators) skips *evaluating* the folded-away operand's
    /// value, so `count(*) OR true` never runs the count.
    pub fn absorbing_constant(self, left: &Expr, right: &Expr) -> Option<bool> {
        let decisive = self.decisive_value()?;
        matches!(
            (left, right),
            (Expr::Bool(b), _) | (_, Expr::Bool(b)) if *b == decisive
        )
        .then_some(decisive)
    }

    /// The value that decides the connective's result on its own — `false`
    /// for `AND`, `true` for `OR`, `None` for every other operator. The one
    /// fact behind both the literal fold ([`BinaryOp::absorbing_constant`])
    /// and the runtime short-circuit once a left operand evaluates to it
    /// (ADR-0761).
    pub fn decisive_value(self) -> Option<bool> {
        match self {
            BinaryOp::And => Some(false),
            BinaryOp::Or => Some(true),
            _ => None,
        }
    }
}

/// The unary-operator vocabulary's token spelling, [`BinaryOp::as_str`]'s
/// sibling — the one spelling home every unary-operator-naming site reads
/// (the plan-cache hit veto's kind fold among them), so no site re-spells
/// the vocabulary.
impl UnaryOp {
    /// The operator's Cypher token.
    pub fn as_str(self) -> &'static str {
        match self {
            UnaryOp::Not => "NOT",
            UnaryOp::Plus => "+",
            UnaryOp::Minus => "-",
            UnaryOp::IsNull => "IS NULL",
            UnaryOp::IsNotNull => "IS NOT NULL",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantifierKind {
    All,
    Any,
    None,
    Single,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    Predefined {
        kind: PredefinedType,
        not_null: bool,
    },
    List {
        element: Box<TypeExpr>,
        not_null: bool,
    },
    PropertyValue {
        not_null: bool,
    },
    Union(Vec<TypeExpr>),
    Vector {
        coord: Option<String>,
        dimension: Option<i64>,
        not_null: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredefinedType {
    Nothing,
    Null,
    Any,
    Boolean,
    String,
    Integer,
    Float,
    Date,
    Duration,
    Point,
    LocalTime,
    ZonedTime,
    LocalDateTime,
    ZonedDateTime,
    Node,
    Relationship,
    Path,
    Map,
    /// CIP-246.
    Uuid,
}

impl PredefinedType {
    /// The type's Cypher keyword — the one type→text map, so a diagnostic
    /// that echoes a type expression (`x IS :: STRING`) spells the keyword
    /// the query wrote instead of a `Debug` rendering.
    pub fn as_str(self) -> &'static str {
        match self {
            PredefinedType::Nothing => "NOTHING",
            PredefinedType::Null => "NULL",
            PredefinedType::Any => "ANY",
            PredefinedType::Boolean => "BOOLEAN",
            PredefinedType::String => "STRING",
            PredefinedType::Integer => "INTEGER",
            PredefinedType::Float => "FLOAT",
            PredefinedType::Date => "DATE",
            PredefinedType::Duration => "DURATION",
            PredefinedType::Point => "POINT",
            PredefinedType::LocalTime => "LOCAL TIME",
            PredefinedType::ZonedTime => "ZONED TIME",
            PredefinedType::LocalDateTime => "LOCAL DATETIME",
            PredefinedType::ZonedDateTime => "ZONED DATETIME",
            PredefinedType::Node => "NODE",
            PredefinedType::Relationship => "RELATIONSHIP",
            PredefinedType::Path => "PATH",
            PredefinedType::Map => "MAP",
            PredefinedType::Uuid => "UUID",
        }
    }
}

/// The lazy-source vocabulary, one row both layers read (REL8-3263):
/// `range` is the one lazy source — it streams element-wise through the
/// executor's `open_source` (`lazy_range`), so a `WITH`-bound `range`
/// whose every read is an `UNWIND` never needs its list. A new lazy
/// source extends this row AND the executor's plan selection together.
pub fn is_lazy_generator(expr: &Expr) -> bool {
    matches!(expr, Expr::Function { name, .. } if name.with_str(is_lazy_generator_name))
}

/// The name row [`is_lazy_generator`] reads; the executor's resolved
/// registry name tests the same fact (`lazy_range`).
pub fn is_lazy_generator_name(name: &str) -> bool {
    name == "range"
}
