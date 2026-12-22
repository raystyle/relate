//! The literal-kind vocabulary: which `Value` kinds a Cypher literal can
//! spell. The front end's static-type inference reads it from here, so the
//! literal-type spelling has one home.

use crate::Value;

/// The authored detail the `toString()` value-level type error carries after
/// its `InvalidArgumentValue:` token — one home for the executor's refusal
/// of the one kind with no string form (a byte array).
pub const TOSTRING_TYPE_ERROR_DETAIL: &str = "toString()";

/// The kinds a Cypher literal can spell — the one `Value` → literal-kind
/// table. Exhaustive over `Value`, so a new variant makes its author state
/// whether a literal can spell it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LiteralValueKind {
    Null,
    Boolean,
    Integer,
    Float,
    String,
    List,
    Map,
}

impl LiteralValueKind {
    /// The kind of a value a literal can spell; `None` for every
    /// runtime-only kind (an entity, a path, a temporal, a point, a UUID, a
    /// vector, a byte array).
    pub fn of_value(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Boolean,
            Value::Int(_) => Self::Integer,
            Value::Float(_) => Self::Float,
            Value::String(_) => Self::String,
            Value::List(_) => Self::List,
            Value::Map(_) => Self::Map,
            Value::Node(_)
            | Value::Relationship(_)
            | Value::Path(_)
            | Value::Temporal(_)
            | Value::Point(_)
            | Value::Uuid(_)
            | Value::Vector { .. }
            | Value::Bytes(_) => return None,
        })
    }

    /// The kind's Cypher type-name spelling — the one vocabulary the static
    /// rules' rejection details render.
    pub fn name(self) -> &'static str {
        self.spellings().0
    }

    /// The kind's name as live's `Type mismatch: … but was <Type>`
    /// sentences spell it (CamelCase, not [`Self::name`]'s UPPER wire
    /// name) — the rendering the static argument checks use when they
    /// quote a kind in an authored mismatch sentence (other sites render
    /// their own live texts).
    pub fn camel_name(self) -> &'static str {
        self.spellings().1
    }

    /// The kind's two spellings — the UPPER wire name and live's CamelCase
    /// mismatch-text name — from one table, so a variant is named once.
    fn spellings(self) -> (&'static str, &'static str) {
        match self {
            Self::Null => ("NULL", "Null"),
            Self::Boolean => ("BOOLEAN", "Boolean"),
            Self::Integer => ("INTEGER", "Integer"),
            Self::Float => ("FLOAT", "Float"),
            Self::String => ("STRING", "String"),
            Self::List => ("LIST", "List"),
            Self::Map => ("MAP", "Map"),
        }
    }

    /// Whether the kind is a number (INTEGER or FLOAT).
    pub fn is_numeric(self) -> bool {
        matches!(self, Self::Integer | Self::Float)
    }
}

/// The one operator-type table over statically-known kinds — the policy
/// both the front's operand typing (relate-front's `static_type_in`) and
/// the plan-cache hit veto's re-derivation (relate-planner's pin-model
/// fold, the cold-compile twin's mirror) consult, so the cold compile
/// and the veto's re-fold can never disagree. Deliberately one-sided
/// (the front's recorded contract): each fold answers only where the
/// operator's result kind is certain for the operand kinds — boolean
/// operators are Boolean, arithmetic follows the Int/Float promotion
/// with `+`'s String concatenation, a sign keeps a numeric operand's
/// kind — and declines (`None`) everywhere else (a container or null
/// operand may be append/propagation, an unknown operator, an
/// undecided operand: the runtime's). The operator *lexicons* other
/// rules read (a rule's membership set) stay with those rules; this
/// table is the kind fold alone.
pub fn unary_operator_kind(
    op: &str,
    operand: Option<LiteralValueKind>,
) -> Option<LiteralValueKind> {
    match op {
        "NOT" => Some(LiteralValueKind::Boolean),
        // A sign is transparent to the operand's numeric type.
        "-" | "+" => operand.filter(|kind| kind.is_numeric()),
        _ => None,
    }
}

/// Unary minus over a float: a subtraction from zero, the reference's
/// rewrite of `-x`. It is IEEE negation everywhere but at zero, where
/// both `-(0.0)` and `-(-0.0)` answer `0.0`. A minus written directly on a
/// number token is part of the literal instead (`-0.0` is negative zero) —
/// the front end lowers that spelling to the literal itself. The one rule
/// every evaluator and constant fold of a negated float calls.
pub fn negate_float(value: f64) -> f64 {
    0.0 - value
}

/// Unary minus over a number value: an Int's checked negation (`None` on
/// `i64::MIN`), a Float's [`negate_float`]; `None` for every other kind.
/// The one numeric negation policy the evaluator and both constant folds
/// share.
pub fn negate_number(value: &Value) -> Option<Value> {
    match value {
        Value::Int(value) => value.checked_neg().map(Value::Int),
        Value::Float(value) => Some(Value::Float(negate_float(*value))),
        _ => None,
    }
}

/// [`unary_operator_kind`]'s binary twin: the boolean spellings are
/// Boolean by shape, the arithmetic table below folds, the `||`
/// concatenation folds through [`concat_result`], everything else (a
/// regex match, an unknown spelling) declines.
pub fn binary_operator_kind(
    op: &str,
    left: Option<LiteralValueKind>,
    right: Option<LiteralValueKind>,
) -> Option<LiteralValueKind> {
    if matches!(op, "NOT" | "AND" | "OR" | "XOR") {
        return Some(LiteralValueKind::Boolean);
    }
    let (Some(left), Some(right)) = (left, right) else {
        return None;
    };
    match op {
        "+" | "-" | "*" | "/" | "%" | "^" => arithmetic_result(op, left, right),
        "||" => concat_result(left, right),
        _ => None,
    }
}

/// The `||` concatenation's result kind: certain only when both operands
/// are statically the same string-or-list kind — two STRINGs make a
/// STRING, two LISTs a LIST. Every other pair (a null or mixed pair, a
/// runtime mismatch) stays runtime-decided, so an undecided side never
/// marks the result STRING for the range-subscript gate.
fn concat_result(left: LiteralValueKind, right: LiteralValueKind) -> Option<LiteralValueKind> {
    use LiteralValueKind::*;
    match (left, right) {
        (String, String) => Some(String),
        (List, List) => Some(List),
        _ => None,
    }
}

/// The expression shapes whose kind is decided by shape alone — the
/// third arm of the operator table's family (beside
/// [`unary_operator_kind`] and [`binary_operator_kind`]): the front's
/// operand typing and the plan-cache hit veto's pin-model mirror map
/// their AST's arm to one of these and read the kind here, so the
/// shape vocabulary has one home and the two folds can never disagree
/// about a shape.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecidedShape {
    /// A list expression — `List`, whatever its entries.
    List,
    /// A map literal — `Map`.
    Map,
    /// A comparison — `Boolean` by shape.
    Comparison,
}

/// [`DecidedShape`]'s kind — the one shape→kind mapping.
pub fn shape_kind(shape: DecidedShape) -> LiteralValueKind {
    match shape {
        DecidedShape::List => LiteralValueKind::List,
        DecidedShape::Map => LiteralValueKind::Map,
        DecidedShape::Comparison => LiteralValueKind::Boolean,
    }
}

/// The numeric promotion of a binary arithmetic over two *numeric* kinds —
/// the one Int/Float decision, with the numeric precondition in the same
/// home: `None` unless both operands are numeric.
fn numeric_result(left: LiteralValueKind, right: LiteralValueKind) -> Option<LiteralValueKind> {
    if !left.is_numeric() || !right.is_numeric() {
        return None;
    }
    Some(
        if left == LiteralValueKind::Float || right == LiteralValueKind::Float {
            LiteralValueKind::Float
        } else {
            LiteralValueKind::Integer
        },
    )
}

/// The one `+` operand-pair classification (Neo4j's result rule): a
/// container or null operand stays runtime-decided (append/propagation);
/// a String operand makes it a String concatenation; two numerics take
/// the numeric promotion; every other pair is runtime-decided. The
/// operator table's `+` arm is its one consumer.
fn plus_result(left: LiteralValueKind, right: LiteralValueKind) -> Option<LiteralValueKind> {
    use LiteralValueKind::*;
    match (left, right) {
        // `+` with null propagates null at runtime — the pair stays
        // runtime-decided, the table's convention for every null.
        (Null, _) | (_, Null) => None,
        // A container operand makes the sum an append/merge the static
        // rule cannot rank.
        (List, _) | (_, List) | (Map, _) | (_, Map) => None,
        (String, _) | (_, String) => Some(String),
        _ => numeric_result(left, right),
    }
}

/// The one arithmetic-operator result policy: `+` takes the
/// concatenation/append classification, `^` always Float, every other
/// operator the numeric promotion — with the numeric precondition
/// [`numeric_result`] owns.
fn arithmetic_result(
    op: &str,
    left: LiteralValueKind,
    right: LiteralValueKind,
) -> Option<LiteralValueKind> {
    if op == "+" {
        return plus_result(left, right);
    }
    if op == "^" {
        return numeric_result(left, right).map(|_| LiteralValueKind::Float);
    }
    numeric_result(left, right)
}
