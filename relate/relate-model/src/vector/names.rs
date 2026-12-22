//! Vector coordinate-type name vocabularies and vector value text rendering.
//!
//! One home for every [`VectorCoordKind`] naming vocabulary (canonical
//! `VECTOR<…>` type names, `toString()` / display names with explicit 64-bit
//! widths `INTEGER64`/`FLOAT64`, Query API wire names, and constructor
//! aliases) and the single `vector([…], N, COORD…)` text renderer shared by
//! `toString()`, Cypher-literal rendering, and [`crate::CypherValue`]'s
//! `Display`.

use std::fmt;

use crate::value::VectorCoordKind;
use crate::vector::coords::VectorCoords;

/// The three name vocabularies a [`VectorCoordKind`] carries: the canonical
/// `VECTOR<…>` type/durable name, the value `toString`/display name (explicit
/// 64-bit widths `INTEGER64`/`FLOAT64`), and the typed Query API wire name.
struct CoordNames {
    canonical: &'static str,
    display: &'static str,
    query_api: Option<&'static str>,
}

impl CoordNames {
    const fn new(
        canonical: &'static str,
        display: &'static str,
        query_api: Option<&'static str>,
    ) -> Self {
        Self {
            canonical,
            display,
            query_api,
        }
    }
}

impl VectorCoordKind {
    /// One table for every `VectorCoordKind` naming vocabulary so the eight
    /// variants are enumerated once and the three accessors stay in sync.
    const fn names(self) -> CoordNames {
        match self {
            Self::Int8 => CoordNames::new("INTEGER8", "INTEGER8", Some("INT8")),
            Self::Int16 => CoordNames::new("INTEGER16", "INTEGER16", Some("INT16")),
            Self::Int32 => CoordNames::new("INTEGER32", "INTEGER32", Some("INT32")),
            Self::Int64 => CoordNames::new("INTEGER", "INTEGER64", Some("INT64")),
            Self::Float16 => CoordNames::new("FLOAT16", "FLOAT16", None),
            Self::BFloat16 => CoordNames::new("BFLOAT16", "BFLOAT16", None),
            Self::Float32 => CoordNames::new("FLOAT32", "FLOAT32", Some("FLOAT32")),
            Self::Float64 => CoordNames::new("FLOAT", "FLOAT64", Some("FLOAT64")),
        }
    }

    /// Canonical coordinate name inside `VECTOR<...>` type expressions and
    /// durable/wire metadata: `Int64`/`Float64` render as `INTEGER`/`FLOAT`.
    /// For vector value rendering (`vector([…], N, COORD)`), use
    /// [`VectorCoordKind::value_display_name`]. A `const fn` so a catalog
    /// row can name [`DEFAULT_STORED_VECTOR_KIND`](crate::DEFAULT_STORED_VECTOR_KIND)
    /// rather than re-spell its canonical name.
    pub const fn canonical_name(&self) -> &'static str {
        self.names().canonical
    }

    /// Coordinate-type spelling rendered inside a vector value's string form
    /// (`vector([…], N, COORD)`), shared by `toString()`, `Display`, and
    /// Cypher-literal rendering: spells 64-bit widths explicitly (`INTEGER64`
    /// and `FLOAT64`), matching Neo4j.
    pub fn value_display_name(&self) -> &'static str {
        self.names().display
    }

    /// Reverse of `canonical_name`, understanding only the canonical
    /// (non-aliased) spelling -- derived from [`VectorCoordKind::from_alias`]
    /// and [`VectorCoordKind::canonical_name`].
    pub fn from_canonical_name(name: &str) -> Option<Self> {
        let kind = Self::from_alias(name)?;
        (kind.canonical_name() == name).then_some(kind)
    }

    /// The Query API's `coordinatesType` spelling (ADR-0181 item 6): `INT8`,
    /// `INT16`, `INT32`, `INT64`, `FLOAT32`, `FLOAT64`; `None` for the kinds
    /// with no wire name (`FLOAT16`, `BFLOAT16`). Decode side:
    /// [`VectorCoordKind::from_query_api_name`].
    pub fn query_api_name(&self) -> Option<&'static str> {
        self.names().query_api
    }

    /// The inverse of [`VectorCoordKind::query_api_name`]: the kind a
    /// wire `coordinatesType` name spells, `None` for anything else.
    /// Derived from [`VectorCoordKind::from_alias`] and
    /// [`VectorCoordKind::query_api_name`] so the two directions cannot drift.
    pub fn from_query_api_name(name: &str) -> Option<Self> {
        let kind = Self::from_alias(name)?;
        (kind.query_api_name() == Some(name)).then_some(kind)
    }

    /// Resolves the full alias vocabulary accepted by the `vector()`
    /// constructor's `coordinateType` keyword argument (case-sensitive,
    /// already-uppercased input expected), not just the canonical spelling.
    pub fn from_alias(name: &str) -> Option<Self> {
        Some(match name {
            "INT8" | "INTEGER8" => VectorCoordKind::Int8,
            "INT16" | "INTEGER16" => VectorCoordKind::Int16,
            "INT32" | "INTEGER32" => VectorCoordKind::Int32,
            "INT" | "INTEGER" | "INT64" | "INTEGER64" | "SIGNED INTEGER" => VectorCoordKind::Int64,
            "FLOAT16" => VectorCoordKind::Float16,
            "BFLOAT16" => VectorCoordKind::BFloat16,
            "FLOAT32" => VectorCoordKind::Float32,
            "FLOAT" | "FLOAT64" => VectorCoordKind::Float64,
            _ => return None,
        })
    }
}

impl VectorCoords {
    /// Writes `vector([c0, c1, ...], N, COORD[type_suffix])` into `f` — the
    /// single vector-value text renderer shared by `toString()` / literal
    /// rendering (`""`) and [`crate::CypherValue`]'s `Display` (`" NOT NULL"`).
    fn write_value_text(
        &self,
        f: &mut fmt::Formatter<'_>,
        coord: VectorCoordKind,
        type_suffix: &str,
    ) -> fmt::Result {
        f.write_str("vector([")?;
        for (i, c) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{c}")?;
        }
        write!(
            f,
            "], {}, {}{})",
            self.len(),
            coord.value_display_name(),
            type_suffix
        )
    }

    /// Writes `vector([…], N, COORD NOT NULL)` for [`crate::CypherValue`]'s
    /// `Display` implementation.
    pub(crate) fn fmt_display(
        &self,
        f: &mut fmt::Formatter<'_>,
        coord: VectorCoordKind,
    ) -> fmt::Result {
        self.write_value_text(f, coord, " NOT NULL")
    }

    /// Renders `vector([…], N, COORD)` with explicit 64-bit widths
    /// (`INTEGER64`/`FLOAT64`) and without a `NOT NULL` suffix — the one text
    /// form shared by `toString()` and Cypher-literal rendering (ADR-0706).
    pub fn value_text(&self, coord: VectorCoordKind) -> String {
        fmt::from_fn(|f| self.write_value_text(f, coord, "")).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_coord_kind_aliases_and_names() {
        assert_eq!(
            VectorCoordKind::from_alias("INT8"),
            Some(VectorCoordKind::Int8)
        );
        assert_eq!(
            VectorCoordKind::from_alias("INTEGER8"),
            Some(VectorCoordKind::Int8)
        );
        assert_eq!(
            VectorCoordKind::from_alias("SIGNED INTEGER"),
            Some(VectorCoordKind::Int64)
        );
        assert_eq!(
            VectorCoordKind::from_alias("FLOAT64"),
            Some(VectorCoordKind::Float64)
        );
        assert_eq!(VectorCoordKind::from_alias("STRING"), None);

        // Every kind's canonical, value-display, and wire spellings agree with
        // their inverses and alias table.
        use VectorCoordKind::*;
        for (kind, canonical, display, wire) in [
            (Int8, "INTEGER8", "INTEGER8", Some("INT8")),
            (Int16, "INTEGER16", "INTEGER16", Some("INT16")),
            (Int32, "INTEGER32", "INTEGER32", Some("INT32")),
            (Int64, "INTEGER", "INTEGER64", Some("INT64")),
            (Float16, "FLOAT16", "FLOAT16", None),
            (BFloat16, "BFLOAT16", "BFLOAT16", None),
            (Float32, "FLOAT32", "FLOAT32", Some("FLOAT32")),
            (Float64, "FLOAT", "FLOAT64", Some("FLOAT64")),
        ] {
            assert_eq!(kind.canonical_name(), canonical);
            assert_eq!(VectorCoordKind::from_canonical_name(canonical), Some(kind));
            assert_eq!(kind.value_display_name(), display);
            assert_eq!(VectorCoordKind::from_alias(display), Some(kind));
            assert_eq!(kind.query_api_name(), wire);
            if let Some(w) = wire {
                assert_eq!(VectorCoordKind::from_query_api_name(w), Some(kind));
            }
        }
        assert_eq!(VectorCoordKind::from_canonical_name("INTEGER64"), None);
        assert_eq!(VectorCoordKind::from_canonical_name("FLOAT64"), None);
    }

    #[test]
    fn vector_value_text_matches_display_minus_not_null() {
        let cases = [
            (
                VectorCoordKind::Int64,
                VectorCoords::from_int(vec![1, 2, 3]),
                "vector([1, 2, 3], 3, INTEGER64)",
                "vector([1, 2, 3], 3, INTEGER64 NOT NULL)",
            ),
            (
                VectorCoordKind::Float64,
                VectorCoords::from_f64(vec![1.0, 2.0]),
                "vector([1.0, 2.0], 2, FLOAT64)",
                "vector([1.0, 2.0], 2, FLOAT64 NOT NULL)",
            ),
            (
                VectorCoordKind::Float32,
                VectorCoords::from_f32(vec![1.0, 2.5]),
                "vector([1.0, 2.5], 2, FLOAT32)",
                "vector([1.0, 2.5], 2, FLOAT32 NOT NULL)",
            ),
        ];
        for (coord, coords, expected_text, expected_display) in cases {
            assert_eq!(coords.value_text(coord), expected_text);
            assert_eq!(
                fmt::from_fn(|f| coords.fmt_display(f, coord)).to_string(),
                expected_display
            );
        }
    }
}
