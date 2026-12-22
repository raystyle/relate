//! The free detail/Display composition block of
//! [`Error`](super::Error): the pinned class tokens and shared detail
//! constants, the one rendering per shared detail, and the Display
//! compositions the enum's attributes call — kept out of `error.rs`
//! (as `error/capacity.rs` already splits `capacity_detail`, stellar
//! F-2-1) so the enum, its variants and its constructors don't compete
//! with the composition helpers for headroom.

use crate::error_kinds::ErrorKind;

use super::{ArithmeticFailure, TruncationCondition};

/// The pinned class token of a uniqueness-constraint violation, shared by
/// [`Error::UniquenessViolation`](super::Error::UniquenessViolation)'s
/// Display composition and
/// [`Error::typed_detail`](super::Error::typed_detail) so both spell it
/// from one place.
pub(super) const CONSTRAINT_VALIDATION_FAILED: &str = "ConstraintValidationFailed";

/// The Type-class Display prefix, shared by
/// [`Error::Type`](super::Error::Type)'s attribute and the other
/// Type-class details composed beside it (ADR-0338), so none of them can
/// spell the class differently.
pub(super) const TYPE_ERROR_PREFIX: &str = "type error";

/// The one negative-`SKIP`/`LIMIT` detail, shared by the front end's
/// compile-time rule, the planner's rule and the executor's runtime guard:
/// the layer that fires decides the class, never the wording.
pub const NEGATIVE_PAGE_BOUND_DETAIL: &str = "SKIP/LIMIT must be non-negative";

/// The one detail for a subscript whose operand is neither a list nor a
/// map, shared by the executor's runtime single-index rejection and the
/// front end's compile-time string-slice rule: the layer that fires
/// decides the class, never the wording (the [`NEGATIVE_PAGE_BOUND_DETAIL`]
/// shape).
pub const SUBSCRIPT_LIST_OR_MAP_DETAIL: &str = "subscript requires a list or map";

/// [`NEGATIVE_PAGE_BOUND_DETAIL`] under its pinned `NegativeIntegerArgument`
/// token — the one composition both stringly layers use: the planner wraps
/// it in the compile-time `Syntax` class, the executor's runtime guard in its
/// `Execution` class.
pub fn negative_page_bound_text() -> String {
    kind_prefixed(
        ErrorKind::NegativeIntegerArgument,
        NEGATIVE_PAGE_BOUND_DETAIL,
    )
}

/// A `CALL { … } IN TRANSACTIONS` modifier's positive-integer sentence
/// ([`crate::integer_args`]) under the pinned `InvalidArgument` token —
/// the one composition the planner's non-positive literal arms call (the
/// SKIP/LIMIT shape: the token's single home is here, the layer that
/// fires decides only the class).
pub fn invalid_argument_text(detail: impl Into<String>) -> String {
    token_prefixed("InvalidArgument", detail)
}

/// A modifier's range sentence under the pinned `NumberOutOfRange` token —
/// the sibling of [`invalid_argument_text`] for the sites whose plan-time
/// rejection carries that token (the retry duration); the layer that fires
/// decides only the class.
pub fn number_out_of_range_text(detail: impl Into<String>) -> String {
    kind_prefixed(ErrorKind::NumberOutOfRange, detail)
}

/// The one spelling of the wrong-type sentence the 22N01 argument errors
/// and the SEARCH validators share. The expected set is the caller's own
/// signature; the actual type name is the caller's vocabulary
/// ([`crate::value_type_name`], or a SEARCH source-kind display name).
pub fn expected_type_detail(expected: &str, actual: &str) -> String {
    format!("Expected the value to be of type {expected}, but was of type {actual}")
}

/// The one spelling of the map-entity operand mismatch — `Type mismatch:
/// expected Map, Node or Relationship but was <Type>` — that `keys()`'s
/// compile-time literal gate (relate-front) and its executor runtime arm
/// share, so the two layers cannot drift. The actual name is the caller's
/// vocabulary: [`crate::LiteralValueKind::camel_name`] at the static gate,
/// [`crate::camel_value_name`] per row.
pub fn map_entity_mismatch_detail(actual: &str) -> String {
    format!("Type mismatch: expected Map, Node or Relationship but was {actual}")
}

/// The one spelling of the unary-minus operand mismatch — `Type mismatch:
/// expected Float or Integer but was <Type>` — that the compile-time
/// duration gate (relate-front) and the executor's negation arm share, so
/// the two layers cannot drift. The actual name is the caller's
/// vocabulary: [`crate::temporal::TemporalKind::camel_name`] at the
/// static gate, [`crate::camel_value_name`] per row.
pub fn negate_mismatch_detail(actual: &str) -> String {
    format!("Type mismatch: expected Float or Integer but was {actual}")
}

/// [`Error::Type`](super::Error::Type)'s Display: the shared Type-class
/// prefix and the detail.
pub(super) fn type_error_display(detail: &str) -> String {
    format!("{TYPE_ERROR_PREFIX}: {detail}")
}

/// [`Error::VectorDimensionMismatch`](super::Error::VectorDimensionMismatch)'s
/// Display: the type-class prefix over the reference engine's sentence.
pub(super) fn vector_dimension_mismatch_display(
    index: &str,
    configured: usize,
    query: usize,
) -> String {
    type_error_display(&format!(
        "Vector index '{index}' has a configured dimensionality of {configured}, \
         but the provided vector has dimension {query}."
    ))
}

/// The one composition of the Type-class prefix and a pinned detail token
/// — `type error: <Token>: <detail>` — the shape every token-carrying
/// Type variant's Display spells through, so the prefix and each token
/// have one source.
fn type_error_token_display(token: &str, detail: &str) -> String {
    format!("{}: {detail}", type_error_display(token))
}

/// [`Error::InvalidArgumentType`](super::Error::InvalidArgumentType)'s
/// Display: the variant's pinned detail token on the one Type-class
/// prefix.
pub(super) fn invalid_argument_type_display(detail: &str) -> String {
    type_error_token_display(ErrorKind::InvalidArgumentType.as_str(), detail)
}

/// [`Error::TypeError`](super::Error::TypeError)'s Display: the variant's
/// pinned detail token on the one Type-class prefix.
pub(super) fn type_error_variant_display(detail: &str) -> String {
    type_error_token_display(ErrorKind::TypeError.as_str(), detail)
}

/// [`Error::TruncationUnit`](super::Error::TruncationUnit)'s Display:
/// the typed temporal-truncation condition's pinned token on the one
/// Type-class prefix, the detail carrying the reference message
/// (REL8-2829) — the token read from the kind vocabulary
/// ([`TruncationCondition::kind`]), as the other token-carrying Type
/// variants' helpers read theirs.
pub(super) fn truncation_unit_display(condition: TruncationCondition, detail: &str) -> String {
    type_error_token_display(condition.kind().as_str(), detail)
}

/// [`Error::Arithmetic`](super::Error::Arithmetic)'s Display: the
/// historical rendering of each [`ArithmeticFailure`] —
/// [`type_error_display`] for the two division failures, the bare
/// `ArithmeticError: …` payload for rounding (ADR-0307, ADR-0338).
pub(super) fn arithmetic_detail(failure: &ArithmeticFailure) -> String {
    match failure {
        ArithmeticFailure::DivisionByZero | ArithmeticFailure::ModuloByZero => {
            type_error_display(failure.detail())
        }
        ArithmeticFailure::RoundingNecessary => failure.detail().to_string(),
    }
}

/// The `` `<name>` uniqueness (label `<L>`, properties `<p1>`, `<p2>`) ``
/// detail of a uniqueness violation (ADR-0913): the pinned prefix, then the
/// constraint's label and property keys. Shared by the Display composition
/// and [`Error::typed_detail`](super::Error::typed_detail); no property
/// value is ever rendered.
pub(super) fn uniqueness_detail(name: &str, label: &str, properties: &[String]) -> String {
    let properties = properties
        .iter()
        .map(|property| format!("`{property}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("`{name}` uniqueness (label `{label}`, properties {properties})")
}

/// The one `"<token>: <detail>"` join — the composition every pinned
/// token ahead of a detail spells: [`kind_prefixed`]'s kind rows, the
/// literal tokens ([`invalid_argument_text`], the constraint class in
/// [`uniqueness_violation_detail`]) and
/// [`Error::typed_detail_text`](super::Error::typed_detail_text)'s
/// legacy re-rendering of the typed detail variants.
pub(super) fn token_prefixed(token: &str, detail: impl Into<String>) -> String {
    format!("{token}: {}", detail.into())
}

/// The bare `ConstraintValidationFailed` detail of a uniqueness violation —
/// [`Error::UniquenessViolation`](super::Error::UniquenessViolation)'s
/// Display without the `semantic error: ` prefix, for error composition
/// that embeds the violation's message.
pub fn uniqueness_violation_detail(name: &str, label: &str, properties: &[String]) -> String {
    token_prefixed(
        CONSTRAINT_VALIDATION_FAILED,
        uniqueness_detail(name, label, properties),
    )
}

/// The CE text of an unknown graph, `Graph not found: <name>` — the one
/// place it lives; [`Error::DatabaseNotFound`](super::Error::DatabaseNotFound)'s
/// Display and typed detail compose it (moved here from `ce_messages` so
/// the dependency stays one-way `ce_messages -> error.rs`).
pub(super) fn graph_not_found_text(name: &str) -> String {
    format!("Graph not found: {name}")
}

/// [`Error::DatabaseNotFound`](super::Error::DatabaseNotFound)'s Display
/// without the `semantic error: ` prefix — its
/// [`Error::typed_detail_text`](super::Error::typed_detail_text),
/// composed from the typed kind token and the CE text (ADR-0149).
pub(super) fn database_not_found_detail(name: &str) -> String {
    kind_prefixed(ErrorKind::DatabaseNotFound, graph_not_found_text(name))
}

/// The one composition of a kind token and its detail —
/// `"<Kind>: <detail>"` — used by every kind-carrying composition the
/// error module's constructors and detail texts spell, delegating the
/// join to the one [`token_prefixed`].
pub(super) fn kind_prefixed(kind: ErrorKind, detail: impl Into<String>) -> String {
    token_prefixed(kind.as_str(), detail)
}

/// The one `<ctx> requires a boolean` detail, shared by the runtime
/// ([`Error::requires_boolean`](super::Error::requires_boolean)) and
/// compile-time
/// ([`Error::static_requires_boolean`](super::Error::static_requires_boolean))
/// constructors so the wording cannot drift between the planner's and
/// the executor's requiring sites.
pub(super) fn requires_boolean_detail(ctx: &str) -> String {
    format!("{ctx} requires a boolean")
}

/// A refusal body with its optional `: <detail>` suffix — the one join
/// the two create-mode bodies below share, through
/// [`token_prefixed`].
fn body_with_detail(body: &str, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => token_prefixed(body, detail),
        None => body.to_string(),
    }
}

/// The one rendering of the
/// [`Error::DestinationExists`](super::Error::DestinationExists) body —
/// an optional publish verb (`clone`, `snapshot`, `restore`), then
/// `destination already exists`, plus `: <detail>` where the existing
/// destination is addressable. The variant's `Display` is its one
/// caller; the publish layers build the typed variant itself, so the
/// text cannot drift from its producer.
pub(super) fn destination_exists_text(verb: Option<&str>, detail: Option<&str>) -> String {
    let body = match verb {
        Some(verb) => format!("{verb} destination already exists"),
        None => String::from("destination already exists"),
    };
    body_with_detail(&body, detail)
}

/// The one rendering of the [`Error::StoreNotFound`](super::Error::StoreNotFound)
/// body — `store not found`, plus `: <detail>` (the path) where the missing
/// store is addressable — mirroring [`destination_exists_text`] so the two
/// create-mode refusals of ADR-0890 share one body shape.
pub(super) fn store_not_found_text(detail: Option<&str>) -> String {
    body_with_detail("store not found", detail)
}
