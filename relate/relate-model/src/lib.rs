//! Relate data model types.
//!
//! Defines the core value type system used throughout Relate,
//! including the `CypherValue` enum that replaces Go's `interface{}`.

mod bytes_text;
pub mod canonical_key;
pub mod folder_codec;
pub mod identifier;
pub mod mcp_tools;
pub mod name_list;
mod offset;
pub mod point;
pub mod schema;
pub mod serde_value;
mod span;
mod spanned;
pub mod uuid;
pub mod value;
mod vector;
pub mod wire;

pub use bytes_text::{bytes_from_base64, bytes_to_base64};
pub use indexmap::IndexMap;
pub use schema::{
    Constraint, ConstraintClassification, ConstraintType, EnforcedLabelSite, EntityKind,
};
pub use span::{Position, Span};
pub use spanned::{HasSpan, SourceSpan, Spanned};
pub use value::{CoordError, CypherValue, GeometryValue, VectorCoordKind, SIGNED_INTEGER_ALIAS};
pub use vector::coordinates::{
    arrow_vector_value_type, dimension_range_text, VectorCoordToken, ARROW_VALUE_TYPE_KEY,
    ARROW_VECTOR_VALUE_TYPE_PREFIX, VECTOR_DIMENSION_RANGE,
};
pub use vector::coords::{Coord, PackError, VectorCoords, DEFAULT_STORED_VECTOR_KIND};
pub use vector::durable::{decode_durable, decode_durable_bytes, DurableError};
pub use vector::family::VectorFamily;
pub use vector::float16::{bf16_bits_to_f32, f16_bits_to_f32};
