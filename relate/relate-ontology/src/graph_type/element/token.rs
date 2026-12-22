//! The per-token classification of the element compiler (ADR-0667,
//! ADR-0744 §4): what one `Neo4jType` token compiles to in a CIP-176
//! property type — the one exhaustive decision the declaration path
//! reads. Split from `element.rs` so the element compiler, the token
//! classification and the constraint correspondence sit one per file.
//!
//! The classification is dimension-free: the vector forms answer their
//! coordinate kind alone, and the dimension policy — absent is the
//! unrepresentable form, non-positive the loud refusal — is decided
//! once, at the declaration boundary that reads the property's
//! `dimension`.

use std::borrow::Cow;

use ontology_graph_spec::model::property::Neo4jType;
use relate_parser::{PredefinedKind, VectorCoordKind};

/// What one `Neo4jType` token compiles to in a CIP-176 property type.
///
/// The classification ([`token_mapping`]) covers every token the
/// published enum names, plus a named unrepresentable arm for a token a
/// later crate release adds — the enum is `#[non_exhaustive]`, so the
/// wildcard is required and classifies rather than drops.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum TokenMapping {
    /// A predefined CIP-176 leaf of the same name.
    Predefined(PredefinedKind),
    /// `LIST<X>`: CIP-176 property types are closed, so the element is
    /// always `NOT NULL`.
    List(PredefinedKind),
    /// `VECTOR<X>`: the coordinate kind — the dimension is the
    /// declaration boundary's policy, where the property's `dimension`
    /// is read.
    Vector(VectorCoordKind),
    /// `ANY`, `LIST<ANY>`, and any token a later crate release adds:
    /// the document's claim is "unconstrained" (or not one the body
    /// knows), which no graph-type property type expresses. The
    /// carried words name the form in the skip report; the property is
    /// reported as skipped, and a required one keeps its requirement
    /// as `ANY NOT NULL`.
    Unrepresentable(Cow<'static, str>),
}

/// The ONE token classification, read everywhere the mapping decides
/// between a declaration and a skipped entry. The enum's
/// `#[non_exhaustive]` wildcard names the token it classifies: a
/// future variant is reported as skipped — `ANY NOT NULL` when
/// required — never silently dropped.
pub(super) fn token_mapping(token: Neo4jType) -> TokenMapping {
    use Neo4jType as T;
    match token {
        T::Any => TokenMapping::Unrepresentable(Cow::Borrowed("untyped property")),
        T::ListAny => TokenMapping::Unrepresentable(Cow::Borrowed("untyped list property")),
        T::Boolean => TokenMapping::Predefined(PredefinedKind::Boolean),
        T::ListBoolean => TokenMapping::List(PredefinedKind::Boolean),
        T::Date => TokenMapping::Predefined(PredefinedKind::Date),
        T::ListDate => TokenMapping::List(PredefinedKind::Date),
        T::Duration => TokenMapping::Predefined(PredefinedKind::Duration),
        T::ListDuration => TokenMapping::List(PredefinedKind::Duration),
        // The narrow numerics widen for scalars and lists (ADR-0667):
        // the property-type constraint still holds for narrower
        // values, so the widening never asserts less than the
        // document.
        T::Float32 => TokenMapping::Predefined(PredefinedKind::Float),
        T::ListFloat32 => TokenMapping::List(PredefinedKind::Float),
        T::Float => TokenMapping::Predefined(PredefinedKind::Float),
        T::ListFloat => TokenMapping::List(PredefinedKind::Float),
        T::Integer8 | T::Integer16 | T::Integer32 => {
            TokenMapping::Predefined(PredefinedKind::Integer)
        }
        T::ListInteger8 | T::ListInteger16 | T::ListInteger32 => {
            TokenMapping::List(PredefinedKind::Integer)
        }
        T::Integer => TokenMapping::Predefined(PredefinedKind::Integer),
        T::ListInteger => TokenMapping::List(PredefinedKind::Integer),
        T::LocalDatetime => TokenMapping::Predefined(PredefinedKind::LocalDateTime),
        T::ListLocalDatetime => TokenMapping::List(PredefinedKind::LocalDateTime),
        T::LocalTime => TokenMapping::Predefined(PredefinedKind::LocalTime),
        T::ListLocalTime => TokenMapping::List(PredefinedKind::LocalTime),
        T::Point => TokenMapping::Predefined(PredefinedKind::Point),
        T::ListPoint => TokenMapping::List(PredefinedKind::Point),
        T::String => TokenMapping::Predefined(PredefinedKind::String),
        T::ListString => TokenMapping::List(PredefinedKind::String),
        T::VectorFloat => TokenMapping::Vector(VectorCoordKind::Float64),
        T::VectorFloat32 => TokenMapping::Vector(VectorCoordKind::Float32),
        T::VectorInteger => TokenMapping::Vector(VectorCoordKind::Int64),
        T::VectorInteger32 => TokenMapping::Vector(VectorCoordKind::Int32),
        T::VectorInteger16 => TokenMapping::Vector(VectorCoordKind::Int16),
        T::VectorInteger8 => TokenMapping::Vector(VectorCoordKind::Int8),
        T::ZonedDatetime => TokenMapping::Predefined(PredefinedKind::ZonedDateTime),
        T::ListZonedDatetime => TokenMapping::List(PredefinedKind::ZonedDateTime),
        T::ZonedTime => TokenMapping::Predefined(PredefinedKind::ZonedTime),
        T::ListZonedTime => TokenMapping::List(PredefinedKind::ZonedTime),
        T::Uuid => TokenMapping::Predefined(PredefinedKind::Uuid),
        // A token a later crate release adds: visible, never silent.
        other => {
            TokenMapping::Unrepresentable(Cow::Owned(format!("property type '{}'", other.as_str())))
        }
    }
}
