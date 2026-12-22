//! The arithmetic-operand half of the derived-type model: one
//! operand's resolved type ([`OperandType`], the lattice and the
//! expression resolver staying the parent
//! [`static_result`](super::)'s), the operators' result domains over
//! operand pairs ([`arithmetic_type`], [`pair_result`]), and the
//! operand-level mismatch a decided operand that admits no valid pair
//! raises ([`arithmetic_operand_mismatch`],
//! [`arithmetic_node_mismatch`]) — the reference's own sentences.
//!
//! An arithmetic operand whose type is decided and admits no valid pair
//! is its own rejection — the reference's operand error
//! ([`arithmetic_operand_mismatch`]: `WHERE 'a' * 2` is `Type mismatch:
//! expected Float, Integer or Duration but was String`), which the
//! boolean-position policy surfaces ahead of its own mismatch sentence.
//! The rule's shape is the reference's own asymmetry (probed 2026.10.2):
//! the left operand is judged against the operator's full operand
//! signature, the right against the left's resolved domain — `date() - 2`
//! names `Duration` (the right an instant admits), `size('a') -
//! duration('P1D')` names `Float or Integer` (the right a number
//! admits), while `'a' - 2` names the eight-kind left signature. `+`
//! carries its own right-operand rule ([`add_node_mismatch`], REL8-2891
//! item 4: the concatenating/append operator judges only its right
//! operand, only when the left is decided, against the left-domain set
//! the reference's sentences name), and the unary-minus temporal rule is
//! [`super::super::static_literal::reject_temporal_operand`]'s.

use relate_core::StaticArgKind;
use relate_error::{EngineError, ErrorKind};
use relate_model::Span;
use relate_parser::{BinaryExpr, Expr, ExprKind};

use crate::ast::tree::unparen;

use super::super::static_literal::ArithmeticOp;
use super::{derived_type_in, DerivedType, TypeEnv, TypeMember, TypeUnion, ANY, NUMBER};

/// One arithmetic operand's resolved type: unknown-but-quantifiable
/// (every member — a null literal, a property read, an unbound caller
/// parameter), a decided union of lattice members, a decided kind
/// outside the lattice (carried for the operand error's sentence), or
/// undecided — an expression whose type no rule knows, which declines
/// the arithmetic (no result type) without violating any operand
/// signature (the reference's own split: `timestamp() - date()` still
/// names the right operand's mismatch, `timestamp() * 2` still answers
/// no rows, probed 2026.10.2). `pub(super)` for the parent's unary-sign
/// arm, which resolves an operand and reads its domain; invisible
/// everywhere else.
pub(super) enum OperandType {
    Any,
    Members(TypeUnion),
    Outside(StaticArgKind),
    /// The `collect()` return over a property read (ADR-0803): decided,
    /// outside the lattice, and rendered by the candidates enumeration —
    /// the reference's own sentence for the shape (live 2026.10.2:
    /// `collect(n.x) * 2` answers `… but was List<Boolean>, … or
    /// List<List<DateTime>>`).
    PropertyDomainCandidates,
    Undecided,
}

impl OperandType {
    /// The operand's domain for a pair fold: every member for an
    /// unknown operand, the decided union, `None` outside the lattice
    /// (no pair applies — the operand error names the kind instead) and
    /// for an undecided operand (the arithmetic declines). The parent's
    /// unary-sign arm reads it beside this module's own folds.
    pub(super) fn domain(&self) -> Option<TypeUnion> {
        match self {
            Self::Any => Some(ANY),
            Self::Members(members) => Some(*members),
            Self::Outside(_) | Self::PropertyDomainCandidates | Self::Undecided => None,
        }
    }
}

/// The one operand resolution every arithmetic rule reads: the null
/// literal, a property read and an unbound caller parameter stand for
/// every member; every other expression reads its derived type — a
/// variable through the environment, a decided kind through the lattice
/// (outside it, the kind itself), and an undecided expression stays
/// undecided. A null-typed operand stands for every member too:
/// arithmetic over it answers null, which a boolean position admits.
pub(super) fn operand_type(operand: &Expr, env: TypeEnv<'_>) -> OperandType {
    let derived = derived_type_in(operand, env);
    match &unparen(operand).kind {
        // A property read stays unconstrained unless the base's carried
        // type decides it (a LOAD CSV row's field is a String, an
        // entity's read the property domain).
        ExprKind::Property(_) if derived.is_none() => OperandType::Any,
        ExprKind::Parameter(name) if relate_core::auto_literal(name).is_none() => OperandType::Any,
        _ => match derived {
            // The null literal reads this arm too: `derived_type_in`
            // answers `Kind(Null)` for it (live 2026.10.2: arithmetic
            // over it answers null, which a boolean position admits).
            Some(DerivedType::Kind(StaticArgKind::Null)) => OperandType::Any,
            Some(DerivedType::Kind(kind)) => {
                TypeUnion::of_kind(&kind).map_or(OperandType::Outside(kind), OperandType::Members)
            }
            Some(DerivedType::Union(members)) => OperandType::Members(members),
            // A whole map literal is the Map kind's own outside answer
            // (live 2026.10.2: `{k: 'a'} * 2` names Map, as the plain
            // kind always did); a whole row keeps the undecided answer
            // it had before rows were typed — only its fields are
            // decided.
            Some(DerivedType::MapEntries(_)) => OperandType::Outside(StaticArgKind::Map),
            Some(DerivedType::CsvRow) | None => OperandType::Undecided,
            // A property-domain read stands for every member, exactly as
            // the undecided read always did.
            Some(DerivedType::PropertyDomain) => OperandType::Any,
            // The collect listing over a property read is decided
            // outside the lattice — the operand error's own sentence
            // names the candidates.
            Some(DerivedType::PropertyDomainCandidates) => OperandType::PropertyDomainCandidates,
        },
    }
}

/// The result type of an arithmetic operator over two operands — one
/// dispatch over [`ArithmeticOp`]. `+` also concatenates and appends, so
/// only two decided scalars give it a decided result (relate-core's one
/// operator table answers it). Every other operator quantifies over the
/// operands' domains: the union of each member pair's result, the
/// numeric pairs answered by the same core table and the rest by
/// [`pair_result`]. `None` when no pair has a result — the operand
/// error's own sentence is the caller's (from a boolean position,
/// [`arithmetic_operand_mismatch`]).
pub(super) fn arithmetic_type(
    op: ArithmeticOp,
    left: &Expr,
    right: &Expr,
    env: TypeEnv<'_>,
) -> Option<DerivedType> {
    if op.is_concatenating() {
        let left = derived_type_in(left, env)?.literal_kind()?;
        let right = derived_type_in(right, env)?.literal_kind()?;
        return relate_core::binary_operator_kind(op.text(), Some(left), Some(right))
            .map(|kind| DerivedType::Kind(kind.into()));
    }
    let left = operand_type(left, env).domain()?;
    let right = operand_type(right, env).domain()?;
    left.members()
        .flat_map(|l| right.members().map(move |r| (l, r)))
        .filter_map(|(l, r)| pair_result(op, l, r))
        .reduce(TypeUnion::union)
        .map(DerivedType::Union)
}

/// One member pair's arithmetic result, total over the lattice (the
/// probed 2026.10.2 table): the numeric pairs through relate-core's
/// operator table; a duration scaled by a number on either side (`*`),
/// divided by a number (`/`), or minus a duration (`-`); an instant
/// minus a duration (`-`) is the same instant. Nothing else pairs — an
/// instant minus an instant, a duration minus an instant, a number
/// against a duration outside `*` and `/`, a string or a boolean against
/// anything.
fn pair_result(op: ArithmeticOp, left: TypeMember, right: TypeMember) -> Option<TypeUnion> {
    use TypeMember::{Date, DateTime, Duration, Float, Integer, LocalDateTime, LocalTime, Time};
    match (left, right) {
        (Float | Integer, Float | Integer) => relate_core::binary_operator_kind(
            op.text(),
            left.kind().literal_kind(),
            right.kind().literal_kind(),
        )
        .and_then(TypeUnion::of_literal),
        // A duration scaled by a number (`*`, either side), or divided
        // by a number (`/`, the duration on the left only) — a number
        // divided by a duration is no pair (probed 2026.10.2:
        // `2 / duration('P1D')` names the duration).
        (Duration, Float | Integer)
            if matches!(op, ArithmeticOp::Multiply | ArithmeticOp::Divide) =>
        {
            Some(Duration.domain())
        }
        (Float | Integer, Duration) if op == ArithmeticOp::Multiply => Some(Duration.domain()),
        // A duration minus a duration.
        (Duration, Duration) if op == ArithmeticOp::Subtract => Some(Duration.domain()),
        // An instant minus a duration is the same instant.
        (instant @ (Date | Time | LocalTime | LocalDateTime | DateTime), Duration)
            if op == ArithmeticOp::Subtract =>
        {
            Some(instant.domain())
        }
        _ => None,
    }
}

/// The operand-level arithmetic mismatch inside `expr`, if any: a
/// decided operand that admits no valid pair under the operator, with
/// the reference's own sentence (`Type mismatch: expected <signature>
/// but was <kind>`) and its own asymmetry — the left operand is judged
/// against the operator's full operand signature (an undecided right
/// operand included), the right against the left's resolved domain. The
/// walk recurses into an outer operator's operands, so a mismatch inside
/// a `+` or beside a declining shape still surfaces; `+` itself and the
/// unary signs carry no operand rule here (the module header records
/// why). A boolean position reads the whole operand's walk; every other
/// expression node answers its own operator through
/// [`arithmetic_node_mismatch`].
pub(in crate::validate) fn arithmetic_operand_mismatch(
    expr: &Expr,
    env: TypeEnv<'_>,
) -> Option<EngineError> {
    let ExprKind::Binary(binary) = &unparen(expr).kind else {
        return None;
    };
    node_mismatch(binary, env)
        .or_else(|| arithmetic_operand_mismatch(&binary.left, env))
        .or_else(|| arithmetic_operand_mismatch(&binary.right, env))
}

/// One arithmetic node's own operand mismatch, without descending: the
/// left operand against the operator's full signature, then the right
/// against the left's resolved domain. The reference types arithmetic
/// wherever it is written (probed 2026.10.1: `WITH 'a' AS s RETURN s *
/// 2` is the compile-time `Type mismatch: expected Float, Integer or
/// Duration but was String`, ahead of any run-time failure such as an
/// overflowing literal pair), so the scope-ordered pass reads this at
/// every node.
pub(in crate::validate) fn arithmetic_node_mismatch(
    expr: &Expr,
    env: TypeEnv<'_>,
) -> Option<EngineError> {
    let ExprKind::Binary(binary) = &unparen(expr).kind else {
        return None;
    };
    node_mismatch(binary, env)
}

/// The one node rule both readers share — the operand walk's root and
/// every recursed node — so the binary shape is matched once per node:
/// the left first, against the operator's full signature, then the
/// right against the left's resolved domain. `+` reads its own rule
/// ([`add_node_mismatch`]); the unary signs carry none.
fn node_mismatch(binary: &BinaryExpr, env: TypeEnv<'_>) -> Option<EngineError> {
    // One resolution; `+` (the lexicon's concatenating row) reads its own
    // rule, the unary signs are not arithmetic here.
    let op = ArithmeticOp::of(binary.op)?;
    if op.is_concatenating() {
        return add_node_mismatch(binary, env);
    }
    let left = operand_type(&binary.left, env);
    let right = operand_type(&binary.right, env);
    // The left first, against the operator's full signature.
    mismatch_of(
        &binary.left,
        &left,
        op,
        operand_signature(op, OperandSide::Left, ANY),
    )
    .or_else(|| {
        // Then the right, against the left's resolved domain.
        let left_domain = left.domain().unwrap_or(ANY);
        mismatch_of(
            &binary.right,
            &right,
            op,
            operand_signature(op, OperandSide::Right, left_domain),
        )
    })
}

/// `+`'s rows, keyed by the left domain: the right-operand members that
/// pass (a String or List on either side was rescued earlier; `None` =
/// no member passes) and the reference's spelling (probed 2026.10.2,
/// 2026-12-10).
const ADD_NUMERIC: (TypeUnion, Option<TypeUnion>, &str) =
    (NUMBER, Some(NUMBER), "Float, Integer, String or List<T>");
const ADD_DURATION: (TypeUnion, Option<TypeUnion>, &str) = (
    TypeMember::Duration.domain(),
    Some(TypeUnion::from_members(&[
        TypeMember::Duration,
        TypeMember::Date,
        TypeMember::Time,
        TypeMember::LocalTime,
        TypeMember::LocalDateTime,
        TypeMember::DateTime,
    ])),
    "String, Duration, Date, Time, LocalTime, LocalDateTime, DateTime or List<T>",
);
const ADD_INSTANT: (TypeUnion, Option<TypeUnion>, &str) = (
    TypeUnion::from_members(&[
        TypeMember::Date,
        TypeMember::Time,
        TypeMember::LocalTime,
        TypeMember::LocalDateTime,
        TypeMember::DateTime,
    ]),
    Some(TypeMember::Duration.domain()),
    "String, Duration or List<T>",
);
/// The fallback row: a decided left outside those families (a Boolean,
/// a point) judges the right against the wide set — the reference's own
/// asymmetry (probed: `true + 1`, `point(...) + 1`).
const ADD_WIDE: (Option<TypeUnion>, &str) = (None, "String or List<T>");
/// An entity left (a node, relationship or path) concatenates nothing
/// and appends nothing — only a List right (the prepend) passes
/// (probed 2026-12-10: `n + 'a'` and `p + p` answer it).
const ADD_ENTITY: (Option<TypeUnion>, &str) = (None, "List<T>");
/// A String left stringifies its right — the reference's own full set:
/// every scalar, a point, a vector, a list; never an entity, never a
/// map (probed 2026-12-10: `'a' + n` answers it).
const ADD_STRING_LEFT: &str = "Boolean, Float, Integer, Point, String, Duration, Date, Time, LocalTime, LocalDateTime, DateTime, Vector or List<T>";

/// `+`'s own operand rule (REL8-2891 item 4; probed against live
/// Enterprise 2026.10.2, 2026-12-10): the concatenating operator judges
/// only its RIGHT operand, and only when the left is decided — a String
/// or List right always rescues (string concat / list prepend), a String
/// or List left pairs with anything, and the expected set follows the
/// left's domain ([`ADD_NUMERIC`]/[`ADD_DURATION`]/[`ADD_INSTANT`]/
/// [`ADD_WIDE`], the reference's four sentences). An undecided left
/// (`n.x + true`), a multi-member union left (`coalesce`, rare) and an
/// undecided right carry no rule — the reference declines those
/// statically too (probed 2026-12-10).
/// Wherever written, like every other operator: `RETURN true + 1` and
/// `WHERE true + 1` answer the same sentence.
fn add_node_mismatch(binary: &BinaryExpr, env: TypeEnv<'_>) -> Option<EngineError> {
    let left = operand_type(&binary.left, env);
    let right = operand_type(&binary.right, env);
    let entity = |operand: &OperandType| {
        matches!(
            operand,
            OperandType::Outside(
                StaticArgKind::Node | StaticArgKind::Relationship | StaticArgKind::Path
            )
        )
    };
    // An entity left concatenates nothing: only a List right (the
    // prepend) passes (probed 2026-12-10: `n + 'a'`, `p + p`).
    if entity(&left) {
        return match &right {
            OperandType::Outside(StaticArgKind::List(_))
            | OperandType::Any
            | OperandType::Undecided
            | OperandType::PropertyDomainCandidates => None,
            _ => Some(mismatch(
                binary.right.span,
                ADD_ENTITY.1,
                &was_name(&right)?,
            )),
        };
    }
    // A List right (the prepend) always rescues; a String right rescues
    // a non-entity left (string concat stringifies it). A String, List
    // or Map left pairs with anything scalar-shaped — the map merge is
    // Relate's CIP extension (live 2026.10.2 rejects it, `expected
    // List<T> but was Map`; the CIP corpus pins the merge) — but a
    // String left never stringifies an entity or a map (probed:
    // `'a' + n` answers the full set). The candidates enumeration is a
    // list of the property's domain (ADR-0803).
    if matches!(
        right,
        OperandType::Outside(StaticArgKind::List(_))
            | OperandType::PropertyDomainCandidates
            | OperandType::Any
            | OperandType::Undecided
    ) || matches!(&right, OperandType::Members(m) if m.contains(TypeMember::String))
    {
        return None;
    }
    match &left {
        OperandType::Outside(StaticArgKind::List(_)) | OperandType::PropertyDomainCandidates => {
            return None;
        }
        OperandType::Outside(StaticArgKind::Map) => return None,
        // A String left stringifies its right — the full scalar set
        // (Boolean included: 'a' + true answers, probed 2026-12-10);
        // an entity or map right is the reference's own longest
        // sentence.
        OperandType::Outside(StaticArgKind::String) => {
            if entity(&right) || matches!(right, OperandType::Outside(StaticArgKind::Map)) {
                return Some(mismatch(
                    binary.right.span,
                    ADD_STRING_LEFT,
                    &was_name(&right)?,
                ));
            }
            return None;
        }
        OperandType::Members(m) if m.contains(TypeMember::String) => {
            if entity(&right) || matches!(right, OperandType::Outside(StaticArgKind::Map)) {
                return Some(mismatch(
                    binary.right.span,
                    ADD_STRING_LEFT,
                    &was_name(&right)?,
                ));
            }
            return None;
        }
        OperandType::Any | OperandType::Undecided => return None,
        _ => {}
    }
    // An undecided left carries no rule (probed: `n.x + true` and
    // `WITH 1 AS x WHERE x + 1` answer the outer boolean sentence).
    let OperandType::Members(members) = left else {
        return match left {
            OperandType::Outside(_) => add_right_mismatch(&binary.right, &right, ADD_WIDE),
            _ => None,
        };
    };
    // Only a single-member left picks a row: a multi-member union is
    // one the reference declines statically (probed 2026-12-10:
    // `coalesce(duration('P1D'), 1) + 1` is live's runtime
    // `Cannot add Duration and Long`, no compile-time sentence), so the
    // union keeps the runtime answer here too.
    let member = members.single_member()?;
    let (passing, spelling) = [ADD_NUMERIC, ADD_DURATION, ADD_INSTANT]
        .into_iter()
        .find(|(key, _, _)| key.contains(member))
        .map_or(ADD_WIDE, |(_, passing, spelling)| (passing, spelling));
    add_right_mismatch(&binary.right, &right, (passing, spelling))
}

/// The right operand against a `+` row: its decided kind outside the
/// passing members is the mismatch, the reference's sentence located at
/// the right; an undecided right never violates.
fn add_right_mismatch(
    at: &Expr,
    right: &OperandType,
    (passing, spelling): (Option<TypeUnion>, &str),
) -> Option<EngineError> {
    let was = match right {
        OperandType::Any | OperandType::Undecided | OperandType::PropertyDomainCandidates => {
            return None;
        }
        OperandType::Members(members) => {
            if passing.is_some_and(|set| members.within(set).is_some()) {
                return None;
            }
            members.camel_name()
        }
        OperandType::Outside(kind) => kind.camel_name(),
    };
    Some(mismatch(at.span, spelling, &was))
}

/// The operand side a signature is computed for: the left is judged
/// against the operator's full signature, the right against the left's
/// resolved domain — the reference's own asymmetry, named at the call
/// sites instead of a boolean.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OperandSide {
    Left,
    Right,
}

/// One side's operand signature: the members that admit at least one
/// valid pair under `op` — the left's against `other` (the caller
/// passes [`ANY`]: the operator's full signature), the right's against
/// the left's resolved domain. Never empty (every operator pairs some
/// members); `^`'s signature is its two numeric members, rendered as
/// the reference's own `Float` spelling ([`expected_spelling`]).
fn operand_signature(op: ArithmeticOp, side: OperandSide, other: TypeUnion) -> TypeUnion {
    let mut signature = Vec::new();
    for member in TypeMember::ALL {
        let pairs = other.members().any(|candidate| {
            let (l, r) = match side {
                OperandSide::Left => (member, candidate),
                OperandSide::Right => (candidate, member),
            };
            pair_result(op, l, r).is_some()
        });
        if pairs {
            signature.push(member);
        }
    }
    TypeUnion::from_members(&signature)
}

/// One resolved operand against a signature: a decided kind or union
/// with no member inside the signature is the mismatch, carrying the
/// reference's sentence; an unknown operand never violates one.
fn mismatch_of(
    at: &Expr,
    operand: &OperandType,
    op: ArithmeticOp,
    expected: TypeUnion,
) -> Option<EngineError> {
    if let OperandType::Members(members) = operand {
        if members.within(expected).is_some() {
            return None;
        }
    }
    Some(mismatch(
        at.span,
        &expected_spelling(op, expected),
        &was_name(operand)?,
    ))
}

/// The operand's `was` name, `None` for the operands that never violate
/// a signature — the one projection both mismatch rules read.
fn was_name(operand: &OperandType) -> Option<String> {
    Some(match operand {
        OperandType::Any | OperandType::Undecided => return None,
        OperandType::Members(members) => members.camel_name(),
        OperandType::Outside(kind) => kind.camel_name(),
        // The one rendering of the candidates enumeration beside the
        // kinds' own names — the collect listing's own sentence
        // (ADR-0803).
        OperandType::PropertyDomainCandidates => StaticArgKind::property_domain_candidates(),
    })
}

/// The one operand-mismatch constructor both rules author through: the
/// reference's sentence, its kind, its span.
fn mismatch(at: Option<Span>, expected: &str, was: &str) -> EngineError {
    EngineError::semantic(
        ErrorKind::InvalidArgumentType,
        format!("Type mismatch: expected {expected} but was {was}"),
    )
    .located(at)
}

/// The signature's sentence spelling: every operator renders its member
/// union, `^` the reference's own bare `Float` (an Integer operand
/// pairs — `2 ^ 2` is a Float — but the reference's sentence names
/// `Float` alone, probed 2026.10.2).
fn expected_spelling(op: ArithmeticOp, signature: TypeUnion) -> String {
    if op == ArithmeticOp::Power {
        "Float".to_string()
    } else {
        signature.camel_name()
    }
}
