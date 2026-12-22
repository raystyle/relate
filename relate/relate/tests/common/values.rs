//! The value-constructor family: the `relate::Value` builders and
//! parameter maps the row assertions and parameterized runs share, the
//! temporal bound-parameter fixtures, and the expected-text builders
//! the constraint suites assert against.

use std::collections::BTreeMap;

/// `Value::List` from a Rust vec (F-1-4: one definition — the three test
/// files that each copied it now share this one).
pub fn list(values: Vec<relate::Value>) -> relate::Value {
    relate::Value::List(values.into())
}

/// The `BTreeMap` parameter map the integration tests pass to
/// `query_with_params`, from `(name, value)` pairs (the hoisted twin of the
/// `params` helper `bytes_value.rs` and `parameter_missing.rs` each carried;
/// ADR-0335's round-1 stellar nit).
pub fn params(entries: &[(&str, relate::Value)]) -> BTreeMap<String, relate::Value> {
    entries
        .iter()
        .map(|(name, value)| ((*name).to_string(), value.clone()))
        .collect()
}

/// One temporal constructor's value from its ISO text — the argument
/// wrap and the parse `expect` stated once, every temporal fixture
/// delegating with its kind token.
fn temporal_value(constructor: &str, text: &str) -> relate::Value {
    relate_core::temporal::construct_named(constructor, &[relate::Value::String(text.into())])
        .expect("the fixture text parses")
}

/// A temporal DATE value built from its ISO text — the bound-parameter
/// fixture the boolean-operand and `keys()` suites share, so the
/// constructor spelling and its `expect` live once.
pub fn date_value(text: &str) -> relate::Value {
    temporal_value("date", text)
}

/// A DURATION value built from its ISO text — [`date_value`]'s duration
/// twin, the bound-parameter fixture the unary-minus suite reads.
pub fn duration_value(text: &str) -> relate::Value {
    temporal_value("duration", text)
}

/// A Cypher MAP `Value` from `(key, value)` pairs — the value-side twin of
/// [`params`], shared by the DDL and value-operator tests that assert on
/// map results or pass maps as parameters.
pub fn map(entries: &[(&str, relate::Value)]) -> relate::Value {
    relate::Value::map(params(entries))
}

/// The empty Cypher MAP: `map(&[])`.
pub fn empty_map() -> relate::Value {
    map(&[])
}

/// Builds a string value for row assertions.
pub fn string(value: &str) -> relate::Value {
    relate::Value::String(value.into())
}

/// Builds an integer value for row assertions — the one canonical spelling;
/// the per-crate `int` copies it replaced are gone.
pub fn int(value: i64) -> relate::Value {
    relate::Value::Int(value)
}

/// A `Value::List` of `Value::String` — the one canonical spelling of a
/// list-of-strings expectation (the hoisted twin of `uuid_label_predicates`'
/// `labels` and `schema_procedures`' `strings`; F-1-53).
pub fn strings(values: &[&str]) -> relate::Value {
    list(values.iter().map(|value| string(value)).collect())
}

/// A `Value::List` of `Value::Int` — the list-of-integers twin of
/// [`strings`].
pub fn ints(values: &[i64]) -> relate::Value {
    list(
        values
            .iter()
            .map(|value| relate::Value::Int(*value))
            .collect(),
    )
}

/// A `Value::Vector` at the default stored kind (FLOAT16, ADR-0772), each
/// coordinate narrowed exactly as the engine's `vector()` producer narrows
/// it — `0.1` becomes `0.0999755859375`. The expectation builder for a
/// write that goes through the two-argument constructor (ADR-0822).
pub fn default_kind_vector(values: &[f64]) -> relate::Value {
    let kind = relate_model::DEFAULT_STORED_VECTOR_KIND;
    let coords = relate_model::VectorCoords::coerce_f64s(kind, values.iter().copied())
        .expect("the fixture coordinates are in the default kind's range");
    relate::Value::vector(kind, coords)
}

/// A `Value::List` of `Value::Float` — the float twin of [`strings`] and
/// [`ints`], the canonical spelling of an embedding-list expectation
/// (the compat-callables suite's `db.create.set*VectorProperty` rows).
pub fn floats(values: &[f64]) -> relate::Value {
    list(
        values
            .iter()
            .map(|value| relate::Value::Float(*value))
            .collect(),
    )
}

/// The error text of a `unique` or `key` violation of constraint `name`
/// over `label` and `properties` (ADR-0172, ADR-0913). The layout is spelled
/// here as a literal on purpose: the tests pin the public text independently
/// of the engine's own rendering.
pub fn uniqueness(name: &str, label: &str, properties: &[&str]) -> String {
    let properties = properties
        .iter()
        .map(|property| format!("`{property}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "semantic error: ConstraintValidationFailed: `{name}` uniqueness \
         (label `{label}`, properties {properties})"
    )
}

/// The error text of a missing `key` or `exists` property of constraint
/// `name` (ADR-0172).
pub fn requires(name: &str) -> String {
    format!("semantic error: ConstraintValidationFailed: `{name}` requires properties")
}

/// The error text of a `propertyType` violation of constraint `name`
/// (ADR-0172): `entity` is the rendered offender (`Node(0) with label \`P\``),
/// then the property, the declared type and the offending value's type.
pub fn property_type(
    name: &str,
    entity: &str,
    property: &str,
    required: &str,
    actual: &str,
) -> String {
    format!(
        "semantic error: ConstraintValidationFailed: {entity} required the property \
         `{property}` to be of type `{required}`, but was of type `{actual}` \
         (constraint `{name}`)"
    )
}

/// The error text of a constraint *creation* failure over violating data
/// (ADR-0172): the creation condition wraps the violation's own *rendered*
/// text. The two builders above disagree on the rendering — a `Semantic`
/// payload carries the `semantic error: ` prefix and an `Execution` one
/// does not — so the prefix is stripped where present and re-applied once
/// under the creation condition.
pub fn creation_failure(violation: String) -> String {
    let detail = violation
        .strip_prefix("semantic error: ")
        .unwrap_or(&violation);
    format!("semantic error: ConstraintCreationFailed: {detail}")
}
