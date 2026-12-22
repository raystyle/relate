//! The packed coordinate representation a `Vector` value carries
//! (ADR-0706). One `Arc`-ed slice per coordinate family, exact for every
//! `VectorCoordKind` it serves, produced only by the canonical
//! constructors (`CypherValue::vector` / `Value::vector`) — never built by
//! hand at a construction site.

use std::fmt;

use crate::value::{CypherValue, VectorCoordKind};
use crate::vector::family::VectorFamily;
use crate::vector::float16::{bf16_to_f64, f16_to_f64, f32_to_bf16_bits, f32_to_f16_bits};
use std::sync::Arc;

/// The coordinate kind a vector is stored under when its producer declares
/// none (ADR-0736 §1; the flip recorded in ADR-0772). It is FLOAT16: an
/// undeclared vector costs two bytes per coordinate
/// resident and durable, one half-width family in the codec, and a coordinate
/// the FLOAT16 kind holds round-trips exactly. A declared kind is never
/// replaced by it: an explicit FLOAT32 (or FLOAT64, or an `Int` family) stays
/// that kind and reads back the values written. A coordinate outside the
/// FLOAT16 range, or non-finite, is the existing typed inexact-coordinate
/// error — never a saturation or a silent widening (ADR-0736 §3).
///
/// An in-range coordinate FLOAT16 cannot hold exactly is narrowed, not
/// refused: the producer-facing [`VectorCoordKind::coerce`] rounds it to
/// the nearest binary16 (round to nearest, ties to even), so `0.1` stores
/// `0.0999755859375` and reads back that rounded value — the one way an
/// undeclared vector's coordinates can change on round trip. The packing
/// rule stays exact — [`VectorCoords::from_coords`] refuses the unrounded
/// value — so a producer narrows through `coerce` first and packs the
/// result.
///
/// Three in-tree producers read it: the two-argument `vector()` constructor
/// (ADR-0822), the importer's `vector{dimensions:N}` header when
/// `coordinateType` is omitted, and the Arrow reader's legacy unkinded
/// `vector-v1` marker over a float child (an integer child keeps its integer
/// kind, which is legal under every kind and exact). The rest still declare
/// or are not vectors: a declared kind is honored exactly, a driver's typed
/// vector carries its kind, and a list write stays a list — the engine never
/// infers a stored type. Flipping the stored default back is this one line.
///
/// ```
/// use relate_model::{VectorCoordKind, DEFAULT_STORED_VECTOR_KIND};
///
/// assert_eq!(DEFAULT_STORED_VECTOR_KIND, VectorCoordKind::Float16);
/// ```
pub const DEFAULT_STORED_VECTOR_KIND: VectorCoordKind = VectorCoordKind::Float16;

/// A vector's coordinates, packed per coordinate family (ADR-0706):
///
/// - `Float32` → `F32`: the kernel's `f32 → f64` widen reads the same number
///   the per-`Value` walk read.
/// - `Float16` → `F16` and `BFloat16` → `Bf16` (ADR-0736): the 16-bit
///   pattern itself, two bytes per coordinate. Every value of those kinds
///   is exactly an `f32` (10/7 mantissa bits ⊂ 23), so widening on read is
///   lossless and the kernel's one coordinate read ([`VectorCoords::coord_f64`])
///   converts in place — nothing keeps a four-byte copy.
/// - `Float64` → `F64`.
/// - `Int8`/`Int16`/`Int32`/`Int64` → `Int`: lossless as `i64`; the kind's
///   width was validated when the coordinates were coerced.
///
/// Replaces `Vec<CypherValue>` (48 bytes per coordinate) at 2/4/8/8 bytes
/// per coordinate — the value *is* the packed form, so nothing scan-side
/// copies or invalidates it: a rewrite swaps the `Arc`, and the MVCC
/// version chain hands every reader the exact buffer its snapshot should
/// see.
#[derive(Debug, Clone)]
pub enum VectorCoords {
    F32(Arc<[f32]>),
    F64(Arc<[f64]>),
    Int(Arc<[i64]>),
    /// IEEE binary16 bit patterns (`FLOAT16`), ADR-0736.
    F16(Arc<[u16]>),
    /// bfloat16 bit patterns (`BFLOAT16`), ADR-0736.
    Bf16(Arc<[u16]>),
}

/// One coordinate of a packed vector, for display and encoding: the
/// per-`Value` arms it replaces (`CypherValue::Int` / `CypherValue::Float`)
/// had distinct renderings, so the packed read keeps the distinction.
#[derive(Debug, Clone, Copy)]
pub enum Coord {
    F(f64),
    I(i64),
}

impl fmt::Display for Coord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // One rendering: `text()` is the canonical spelling, so `Display`
        // and every explicit call cannot drift.
        f.write_str(&self.text())
    }
}

/// The one coordinate equality — [`Coord::numeric_eq`], so the container
/// (`VectorCoords`' `PartialEq`) and its elements cannot disagree.
impl PartialEq for Coord {
    fn eq(&self, other: &Self) -> bool {
        Coord::numeric_eq(*self, *other)
    }
}

impl Coord {
    /// Whether this coordinate may be held under `kind` — the ONE
    /// per-coordinate rule (ADR-0706): the `Int` family at full `i64` range
    /// under a float kind, the kind's width under an integer kind, and a
    /// finite, exactly-representable float. Every decoder and constructor
    /// asks here, so the rule cannot drift between them.
    pub fn conforms_to(self, kind: crate::value::VectorCoordKind) -> Result<(), String> {
        coord_conforms(kind, self)
    }

    /// The coordinate's scalar text — the rendering the per-`Value` walk
    /// produced (`Value::Float`'s `float_text`, `Value::Int`'s
    /// `to_string`), identical for the literal and display walks.
    pub fn text(&self) -> String {
        match self {
            Coord::F(v) => crate::value::float_text(*v),
            Coord::I(i) => i.to_string(),
        }
    }

    /// The scalar numeric equality — the one elementwise rule: same forms
    /// by value, and the exact `eq_i64_f64` rule across `Int`/float (large
    /// integers stay exact past 2^53). The float arm erases the family, so
    /// the `F32` and `F64` spellings of one number compare equal and the
    /// relation stays transitive.
    pub(crate) fn numeric_eq(a: Coord, b: Coord) -> bool {
        match (a, b) {
            (Coord::I(x), Coord::I(y)) => x == y,
            (Coord::F(x), Coord::F(y)) => x == y,
            (Coord::I(x), Coord::F(y)) => crate::canonical_key::eq_i64_f64(x, y),
            (Coord::F(x), Coord::I(y)) => crate::canonical_key::eq_i64_f64(y, x),
        }
    }

    /// The coordinate's little-endian bytes — `i64`'s for an integer,
    /// `f64`'s for a float (the two share the byte mix the hash walks
    /// use, exactly as `Value::Int`/`Value::Float` always did).
    pub fn to_le_bytes(self) -> [u8; 8] {
        match self {
            Coord::I(v) => v.to_le_bytes(),
            Coord::F(v) => v.to_le_bytes(),
        }
    }
}

/// Why a coordinate sequence did not pack into a vector of its kind
/// ([`VectorCoords::try_from_coords`]): a typed cause, so a caller attaches
/// its own context without matching text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackError {
    /// The coordinate at `index` cannot be held by the kind; `reason` is the
    /// canonical per-coordinate message (non-finite, loses precision, out of
    /// range) of [`Coord::conforms_to`].
    Coordinate { index: usize, reason: String },
    /// Integer and float coordinates in one vector.
    MixedFamilies,
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::Coordinate { index, reason } => write!(f, "{reason} (coordinate {index})"),
            PackError::MixedFamilies => f.write_str("coordinates mix integer and float families"),
        }
    }
}

impl std::error::Error for PackError {}

/// The one equality: [`VectorCoords::numeric_eq`] — the elementwise
/// numeric rule every value type's vector comparison already applies, so
/// the derived variant-strict form cannot disagree with it anywhere.
impl PartialEq for VectorCoords {
    fn eq(&self, other: &Self) -> bool {
        self.numeric_eq(other)
    }
}

/// One coordinate against its kind — the family/kind pairing and the
/// per-coordinate width/precision rules, spelled once (ADR-0706). The
/// `Int` family is legal under every kind (its equality with the float
/// spelling is the exact numeric rule): under a float kind it takes the
/// full `i64` range, under an integer kind the kind's width.
fn coord_conforms(kind: crate::value::VectorCoordKind, c: Coord) -> Result<(), String> {
    match (c, kind) {
        (Coord::I(n), kind) if kind.is_integer() => {
            if kind.holds_int(n) {
                Ok(())
            } else {
                Err(format!(
                    "coordinate {n} out of {} range",
                    kind.canonical_name()
                ))
            }
        }
        // The `Int` family under a float kind is legal at full range.
        (Coord::I(_), _) => Ok(()),
        // One float rule (F-10-1): finite, and exactly representable in
        // the kind — `is_exact` answers every float kind, the message
        // names the failure the value shows.
        (Coord::F(f), kind) if !kind.is_integer() => {
            if f.is_finite() && kind.is_exact(f) {
                Ok(())
            } else if !f.is_finite() {
                Err(format!(
                    "non-finite {} coordinate {f}",
                    kind.canonical_name()
                ))
            } else {
                Err(format!(
                    "coordinate {f} loses precision in {}",
                    kind.canonical_name()
                ))
            }
        }
        (Coord::F(f), kind) => Err(format!(
            "float coordinate {f} under integer kind {}",
            kind.canonical_name()
        )),
    }
}

impl VectorCoords {
    /// The `f32` family: `Float32`. (`Float16` and `BFloat16` hold their own
    /// 16-bit families, [`VectorCoords::from_f16_bits`] and
    /// [`VectorCoords::from_bf16_bits`].)
    pub fn from_f32(coords: impl Into<Arc<[f32]>>) -> Self {
        VectorCoords::F32(coords.into())
    }

    /// The `f64` family: `Float64`.
    pub fn from_f64(coords: impl Into<Arc<[f64]>>) -> Self {
        VectorCoords::F64(coords.into())
    }

    /// The integer family: `Int8`–`Int64`, held losslessly as `i64`.
    pub fn from_int(coords: impl Into<Arc<[i64]>>) -> Self {
        VectorCoords::Int(coords.into())
    }

    /// The `Float16` family from its binary16 bit patterns (ADR-0736). The
    /// bits are the value: every 16-bit pattern is a legal binary16, and
    /// the caller (decoder or [`VectorCoords::from_coords`]) has checked the
    /// finiteness rule through the one conformance check.
    ///
    /// ```
    /// use relate_model::VectorCoords;
    ///
    /// // 1.0 and -2.0 as binary16: two bytes per coordinate.
    /// let coords = VectorCoords::from_f16_bits(vec![0x3c00u16, 0xc000]);
    /// assert_eq!(coords.byte_len(), 4);
    /// assert_eq!(coords.to_f64_vec(), vec![1.0, -2.0]);
    /// assert!(coords.is_half_width());
    /// ```
    pub fn from_f16_bits(bits: impl Into<Arc<[u16]>>) -> Self {
        VectorCoords::F16(bits.into())
    }

    /// The `BFloat16` family from its bfloat16 bit patterns (ADR-0736).
    ///
    /// ```
    /// use relate_model::VectorCoords;
    ///
    /// // 1.0 as bfloat16 is the top half of binary32 1.0 (0x3f80_0000).
    /// let coords = VectorCoords::from_bf16_bits(vec![0x3f80u16]);
    /// assert_eq!(coords.byte_len(), 2);
    /// assert_eq!(coords.to_f64_vec(), vec![1.0]);
    /// ```
    pub fn from_bf16_bits(bits: impl Into<Arc<[u16]>>) -> Self {
        VectorCoords::Bf16(bits.into())
    }

    /// Whether this buffer is a half-width (2-byte) family — the one
    /// predicate a consumer that would otherwise copy rows to four bytes
    /// asks before cancelling the saving.
    pub fn is_half_width(&self) -> bool {
        matches!(self, VectorCoords::F16(_) | VectorCoords::Bf16(_))
    }

    pub fn len(&self) -> usize {
        match self {
            VectorCoords::F32(xs) => xs.len(),
            VectorCoords::F64(xs) => xs.len(),
            VectorCoords::Int(xs) => xs.len(),
            VectorCoords::F16(xs) | VectorCoords::Bf16(xs) => xs.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The packed buffer when the family is `f32` (FLOAT32), else `None`.
    /// A consumer that must score every family widens the other families
    /// itself; the packed scan kernel's widening per family lives in
    /// `similarity_coords` in `relate-executor`.
    pub fn as_f32(&self) -> Option<&[f32]> {
        match self {
            VectorCoords::F32(xs) => Some(xs),
            VectorCoords::F64(_)
            | VectorCoords::Int(_)
            | VectorCoords::F16(_)
            | VectorCoords::Bf16(_) => None,
        }
    }

    /// The family of this buffer — the one mapping from the buffer's
    /// variant to the crate's family type.
    pub fn family(&self) -> VectorFamily {
        match self {
            VectorCoords::F32(_) => VectorFamily::F32,
            VectorCoords::F64(_) => VectorFamily::F64,
            VectorCoords::Int(_) => VectorFamily::I64,
            VectorCoords::F16(_) => VectorFamily::F16,
            VectorCoords::Bf16(_) => VectorFamily::Bf16,
        }
    }

    /// Whether this buffer's family may be held under `kind`: delegates to
    /// [`VectorFamily::pairs_with`].
    pub(crate) fn family_pairs_with(&self, kind: crate::value::VectorCoordKind) -> bool {
        self.family().pairs_with(kind)
    }

    /// The family's element width in bytes — read from the family's one
    /// width table, never re-spelled 4/8/8 at a use site.
    pub fn element_bytes(&self) -> u64 {
        self.family().width() as u64
    }

    /// The family's slice bytes — `len × element_bytes()`.
    pub fn byte_len(&self) -> u64 {
        (self.len() as u64) * self.element_bytes()
    }

    /// The family buffer's address — the dedup meters' identity key,
    /// family-agnostic so no meter enumerates the arms.
    pub fn arc_id(&self) -> *const u8 {
        match self {
            VectorCoords::F32(xs) => xs.as_ptr() as *const u8,
            VectorCoords::F64(xs) => xs.as_ptr() as *const u8,
            VectorCoords::Int(xs) => xs.as_ptr() as *const u8,
            VectorCoords::F16(xs) | VectorCoords::Bf16(xs) => xs.as_ptr() as *const u8,
        }
    }

    /// The family buffer's strong count — the ownership meters' holders
    /// figure, family-agnostic.
    pub fn arc_strong_count(&self) -> usize {
        match self {
            VectorCoords::F32(xs) => Arc::strong_count(xs),
            VectorCoords::F64(xs) => Arc::strong_count(xs),
            VectorCoords::Int(xs) => Arc::strong_count(xs),
            VectorCoords::F16(xs) | VectorCoords::Bf16(xs) => Arc::strong_count(xs),
        }
    }

    /// Whether this value is the family buffer's sole owner — the
    /// unique-heap meters' one test, over the one holders figure.
    pub fn is_unique(&self) -> bool {
        self.arc_strong_count() == 1
    }

    /// Every coordinate widened to `f64` — the query-side and conversion
    /// widenings' one loop.
    pub fn to_f64_vec(&self) -> Vec<f64> {
        match self {
            VectorCoords::F32(xs) => xs.iter().map(|&x| f64::from(x)).collect(),
            VectorCoords::F64(xs) => xs.to_vec(),
            VectorCoords::Int(xs) => xs.iter().map(|&x| x as f64).collect(),
            VectorCoords::F16(xs) => xs.iter().map(|&x| f16_to_f64(x)).collect(),
            VectorCoords::Bf16(xs) => xs.iter().map(|&x| bf16_to_f64(x)).collect(),
        }
    }

    /// The elementwise numeric equality — [`Coord::numeric_eq`] over the
    /// two buffers, gated on length. The one vector-equality policy,
    /// shared by `CypherValue::eq` and the core value's `eq_non_null`
    /// (and by `PartialEq`).
    pub fn numeric_eq(&self, other: &VectorCoords) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .zip(other.iter())
                .all(|(a, b)| Coord::numeric_eq(a, b))
    }

    /// The `i`th coordinate, for display and encoding. Panics only when
    /// out of bounds — callers bound by [`VectorCoords::len`].
    pub fn coord_at(&self, i: usize) -> Coord {
        match self {
            VectorCoords::F32(xs) => Coord::F(xs[i] as f64),
            VectorCoords::F64(xs) => Coord::F(xs[i]),
            VectorCoords::Int(xs) => Coord::I(xs[i]),
            VectorCoords::F16(xs) => Coord::F(f16_to_f64(xs[i])),
            VectorCoords::Bf16(xs) => Coord::F(bf16_to_f64(xs[i])),
        }
    }

    /// The `i`th coordinate widened to `f64` — the similarity kernels'
    /// one read. The per-`Value` walk this replaces could return `None`
    /// for a non-number coordinate; the packed form is homogeneous and
    /// numeric by construction, so the skip contract it fed cannot arise.
    /// Panics only when out of bounds.
    pub fn coord_f64(&self, i: usize) -> f64 {
        match self {
            VectorCoords::F32(xs) => xs[i] as f64,
            VectorCoords::F64(xs) => xs[i],
            VectorCoords::Int(xs) => xs[i] as f64,
            // The scan's converting read (ADR-0736): the 16-bit pattern
            // widens exactly to the `f32` the kind holds, then to `f64`.
            VectorCoords::F16(xs) => f16_to_f64(xs[i]),
            VectorCoords::Bf16(xs) => bf16_to_f64(xs[i]),
        }
    }

    /// Every coordinate in order, for encoding walks (serde, wire).
    pub fn iter(&self) -> impl Iterator<Item = Coord> + '_ {
        let len = self.len();
        (0..len).map(move |i| self.coord_at(i))
    }

    /// Map every coordinate in order to a `Vec<R>`, dispatching **once** on
    /// the family and then running a tight typed loop — the collecting form of
    /// the coordinate walk the open path's hot property-index key
    /// (`group_key::norm`) uses instead of [`VectorCoords::iter`], whose
    /// per-coordinate [`VectorCoords::coord_at`] dispatch stopped hoisting out
    /// of the loop once the half-width variants landed (ADR-0736), roughly
    /// doubling a 100k-vector open's coordinate-walk cost. One allocation,
    /// `O(len)`, exactly one [`Coord`] per coordinate.
    ///
    /// ```
    /// use relate_model::VectorCoords;
    ///
    /// let coords = VectorCoords::from_f32(vec![1.0, -2.0]);
    /// let texts: Vec<String> = coords.map_coords(|c| c.text());
    /// assert_eq!(texts, ["1.0", "-2.0"]);
    /// ```
    pub fn map_coords<R>(&self, mut f: impl FnMut(Coord) -> R) -> Vec<R> {
        let mut out = Vec::with_capacity(self.len());
        self.try_for_each_coord(|c| {
            out.push(f(c));
            Ok::<(), std::convert::Infallible>(())
        })
        .expect("the closure is infallible");
        out
    }

    /// Visit every coordinate in order with **early exit**, dispatching once on
    /// the family then running a tight typed loop (each arm is
    /// [`Iterator::try_for_each`] over the native slice). The one family
    /// dispatch is what [`VectorCoords::iter`] cannot express — its
    /// per-coordinate [`VectorCoords::coord_at`] visit stopped hoisting once the
    /// half-width variants (ADR-0736) landed. [`VectorCoords::map_coords`]
    /// delegates here; [`VectorCoords::invariant_violation`] stops at the first
    /// violated coordinate.
    pub(crate) fn try_for_each_coord<E>(
        &self,
        mut f: impl FnMut(Coord) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            VectorCoords::F32(xs) => xs.iter().try_for_each(|&x| f(Coord::F(f64::from(x)))),
            VectorCoords::F64(xs) => xs.iter().try_for_each(|&x| f(Coord::F(x))),
            VectorCoords::Int(xs) => xs.iter().try_for_each(|&x| f(Coord::I(x))),
            VectorCoords::F16(xs) => xs.iter().try_for_each(|&b| f(Coord::F(f16_to_f64(b)))),
            VectorCoords::Bf16(xs) => xs.iter().try_for_each(|&b| f(Coord::F(bf16_to_f64(b)))),
        }
    }

    /// Decoded or coerced coordinates packed per family — the ONE
    /// family-selection policy (ADR-0706): every bridge that holds
    /// already-converted coordinates (the serde decoder, the core JSON
    /// codecs, the FFI parameter bridge, `vector()`'s coercion) classifies
    /// its elements and lands here, so the family mapping, the empty
    /// vector, and the one-family-per-vector rule have one spelling.
    /// `None` when an element does not conform to the kind or the
    /// coordinates mix families (the caller maps that to its own typed
    /// error; [`VectorCoords::try_from_coords`] carries the reason instead);
    /// the canonical constructors re-assert the invariant regardless.
    ///
    /// The `Coord::I` token under a float kind packs as the `Int` family
    /// at full `i64` range (its equality with the float spelling is the
    /// exact numeric rule, which widening would round away past 2^53).
    pub fn from_coords(
        coord: crate::value::VectorCoordKind,
        coords: impl Iterator<Item = Coord>,
    ) -> Option<VectorCoords> {
        Self::try_from_coords(coord, coords).ok()
    }

    /// [`from_coords`](VectorCoords::from_coords) with the reason: the first
    /// violated per-coordinate rule (the one [`Coord::conforms_to`] rule) with
    /// its index, or the family-mix verdict, as a typed [`PackError`]. The one packing policy — a caller that
    /// reports why a buffer does not conform (the durable decoder, the Arrow
    /// reader) asks here instead of re-walking the coordinates.
    pub fn try_from_coords(
        coord: crate::value::VectorCoordKind,
        coords: impl Iterator<Item = Coord>,
    ) -> Result<VectorCoords, PackError> {
        let family = VectorFamily::of_kind(coord);
        let mut ints: Vec<i64> = Vec::new();
        let mut floats: Vec<f64> = Vec::new();
        // One pass, one verdict per coordinate — `coord_conforms` owns the
        // rule and runs before the coordinate is bucketed, so the first
        // violation wins and nothing is materialized twice; this policy
        // adds only the family selection on top.
        for (index, c) in coords.enumerate() {
            coord_conforms(coord, c).map_err(|reason| PackError::Coordinate { index, reason })?;
            match c {
                Coord::I(n) => ints.push(n),
                Coord::F(f) => floats.push(f),
            }
        }
        match (ints.is_empty(), floats.is_empty()) {
            // The empty vector takes its kind's own family.
            (true, true) => Ok(Self::empty_in(family)),
            (false, true) => Ok(VectorCoords::from_int(ints)),
            // `coord_conforms` rejected every float under an integer kind
            // above, so the family here is a float one.
            (true, false) => Ok(Self::from_floats(family, &floats)
                .expect("coord_conforms refuses float coordinates under an integer kind")),
            // The engine writes homogeneous coordinates — a family mix is
            // a crafted document.
            (false, false) => Err(PackError::MixedFamilies),
        }
    }

    /// A producer's `f64` coordinates coerced to `kind` and packed — the
    /// `Float`-only spelling of [`VectorCoords::coerce_coords`], the one loop
    /// (ADR-0706, ADR-0736). Each coordinate goes through
    /// [`VectorCoordKind::coerce`] (rounding a float kind, checking an
    /// integer kind's width) and the first failure carries its index and
    /// reason, so the calling boundary keeps only its own sentence.
    ///
    /// ```
    /// use relate_model::{VectorCoordKind, VectorCoords};
    ///
    /// let v = VectorCoords::coerce_f64s(VectorCoordKind::Float16, [0.5, 0.1]).unwrap();
    /// assert_eq!(v.to_f64_vec(), vec![0.5, 0.0999755859375]);
    /// assert!(VectorCoords::coerce_f64s(VectorCoordKind::Float16, [70_000.0]).is_err());
    /// ```
    pub fn coerce_f64s(
        kind: crate::value::VectorCoordKind,
        coords: impl IntoIterator<Item = f64>,
    ) -> Result<VectorCoords, (usize, crate::CoordError)> {
        Self::coerce_coords(kind, coords.into_iter().map(Coord::F))
    }

    /// [`VectorCoords::coerce_f64s`]'s sibling for a producer that parses
    /// both coordinate shapes (`Int` or `Float` tokens). An integer stays an
    /// `Int` coordinate under an integer kind (its width checked); under a
    /// float kind it widens only when the `f64` denotes it exactly
    /// ([`crate::canonical_key::eq_i64_f64`], the engine's canonical Int/Float
    /// rule), so an `i64` past 2^53 is the typed error instead of a silently
    /// shifted value. A float token runs [`VectorCoordKind::coerce`]. The
    /// first failure carries its index and reason, and the packing policy is
    /// the same one every bridge reads.
    ///
    /// ```
    /// use relate_model::{Coord, VectorCoordKind, VectorCoords};
    ///
    /// let v = VectorCoords::coerce_coords(
    ///     VectorCoordKind::Float64,
    ///     [Coord::I(9_007_199_254_740_992), Coord::F(0.5)].into_iter(),
    /// )
    /// .unwrap();
    /// assert_eq!(v.to_f64_vec(), vec![9_007_199_254_740_992.0, 0.5]);
    /// assert!(VectorCoords::coerce_coords(
    ///     VectorCoordKind::Float64,
    ///     [Coord::I(9_007_199_254_740_993)].into_iter(),
    /// )
    /// .is_err());
    /// ```
    pub fn coerce_coords(
        kind: crate::value::VectorCoordKind,
        coords: impl IntoIterator<Item = Coord>,
    ) -> Result<VectorCoords, (usize, crate::CoordError)> {
        let mut tokens = Vec::new();
        for (at, coord) in coords.into_iter().enumerate() {
            let token = match coord {
                Coord::I(n) if kind.is_integer() => {
                    if kind.holds_int(n) {
                        Coord::I(n)
                    } else {
                        return Err((at, crate::CoordError::Overflow));
                    }
                }
                Coord::I(n) => {
                    let wide = n as f64;
                    if !crate::canonical_key::eq_i64_f64(n, wide) {
                        return Err((at, crate::CoordError::Inexact));
                    }
                    kind.coerce(wide).map_err(|reason| (at, reason))?
                }
                Coord::F(f) => kind.coerce(f).map_err(|reason| (at, reason))?,
            };
            tokens.push(token);
        }
        Ok(Self::from_coords(kind, tokens.into_iter())
            .expect("VectorCoordKind::coerce yields coordinates the kind holds"))
    }

    /// The empty vector of `family` — the one empty-buffer table.
    fn empty_in(family: VectorFamily) -> VectorCoords {
        match family {
            VectorFamily::F32 => VectorCoords::from_f32(Vec::new()),
            VectorFamily::F64 => VectorCoords::from_f64(Vec::new()),
            VectorFamily::I64 => VectorCoords::from_int(Vec::new()),
            VectorFamily::F16 => VectorCoords::from_f16_bits(Vec::<u16>::new()),
            VectorFamily::Bf16 => VectorCoords::from_bf16_bits(Vec::<u16>::new()),
        }
    }

    /// Float coordinates packed into `family` — the one narrowing table. The
    /// caller proved every value exact in its kind (`coord_conforms`), so the
    /// casts and the 16-bit encodings lose nothing. `None` for the integer
    /// family, which holds no floats.
    fn from_floats(family: VectorFamily, xs: &[f64]) -> Option<VectorCoords> {
        Some(match family {
            VectorFamily::F64 => VectorCoords::from_f64(xs.to_vec()),
            VectorFamily::F32 => {
                VectorCoords::from_f32(xs.iter().map(|&f| f as f32).collect::<Vec<_>>())
            }
            VectorFamily::F16 => VectorCoords::from_f16_bits(
                xs.iter()
                    .map(|&f| f32_to_f16_bits(f as f32))
                    .collect::<Vec<_>>(),
            ),
            VectorFamily::Bf16 => VectorCoords::from_bf16_bits(
                xs.iter()
                    .map(|&f| f32_to_bf16_bits(f as f32))
                    .collect::<Vec<_>>(),
            ),
            VectorFamily::I64 => return None,
        })
    }

    /// [`from_coords`](VectorCoords::from_coords) over already-coerced
    /// `CypherValue`s — the FFI parameter bridge's thin adapter. A
    /// non-number element rejects directly (`None`), never through a
    /// sentinel the policy would have to reject incidentally.
    pub fn from_cypher_values(
        coord: crate::value::VectorCoordKind,
        values: &[CypherValue],
    ) -> Option<VectorCoords> {
        let tokens = values
            .iter()
            .map(|v| match v {
                CypherValue::Int(n) => Some(Coord::I(*n)),
                CypherValue::Float(f) => Some(Coord::F(*f)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Self::from_coords(coord, tokens.into_iter())
    }

    /// The family/kind pairing and per-coordinate exactness invariant the
    /// canonical constructors assert (ADR-0706) — one spelling shared by
    /// the model and core constructors. `Err` carries the invariant
    /// message; user-input rejection stays typed at the coercion
    /// boundaries, so this firing is an engine bug, not a data condition.
    ///
    /// The `Int` family is legal under *every* kind, not only the integer
    /// kinds: a float-kind vector may carry integer coordinates (the
    /// decoded form of integers a persisted store held), and its equality
    /// with the float-family vector of the same numbers is the exact
    /// numeric elementwise rule (`eq_i64_f64`), which widening a large
    /// `i64` to `f64` would round away. Range is still the kind's own
    /// (`holds_int`).
    /// Assert this buffer conforms to `coord` — the constructors' one
    /// panicking invariant check (the data-side rejection shape is
    /// [`VectorCoords::from_coords`]'s `Option`, the only fallible form).
    pub fn assert_conforms(&self, coord: crate::value::VectorCoordKind) {
        if let Err(message) = self.invariant_violation(coord) {
            panic!("{message}");
        }
    }

    pub fn invariant_violation(&self, coord: crate::value::VectorCoordKind) -> Result<(), String> {
        // The buffer/kind pairing first — a float family under the wrong
        // float kind (an `F32` buffer under FLOAT, `F64` under FLOAT32)
        // is a family mismatch even when every coordinate survives the
        // kind's precision check. The `Int` family is legal under every
        // kind (its equality with the float spelling is the exact
        // numeric rule), so only float buffers are gated.
        if !self.family_pairs_with(coord) {
            return Err(format!(
                "vector coordinate family does not match kind {}",
                coord.canonical_name()
            ));
        }
        // `coord_conforms` is the one per-coordinate rule; `try_for_each_coord`
        // gives the one-family-dispatch typed walk and stops at the first
        // violation (the error path is an engine bug, never a data condition).
        self.try_for_each_coord(|c| coord_conforms(coord, c))
    }
}

#[cfg(test)]
#[path = "coords_tests.rs"]
mod tests;
