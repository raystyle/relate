//! The family of a packed vector buffer (ADR-0706, ADR-0735): the crate's
//! one family type. The value representation pairs a buffer's family with
//! its kind's through it, and the durable codec ([`super::durable`]) writes
//! its tag and width.

/// The family of a vector buffer. `F16` and `Bf16` are the half-width
/// stored families of a declared FLOAT16 / BFLOAT16 vector (ADR-0736): two
/// bytes per coordinate in memory and in the durable form. One-byte FP8 tags
/// are reserved in the codec and refused by its decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorFamily {
    /// IEEE binary32, little-endian.
    F32,
    /// IEEE binary64, little-endian.
    F64,
    /// Two's-complement `i64`, little-endian.
    I64,
    /// IEEE binary16 bit pattern, little-endian.
    F16,
    /// bfloat16 bit pattern, little-endian.
    Bf16,
}

impl VectorFamily {
    /// Every family — the vocabulary the codec's tag parser searches, so the
    /// five wire spellings live only in [`Self::tag`].
    pub const ALL: [VectorFamily; 5] = [
        VectorFamily::F32,
        VectorFamily::F64,
        VectorFamily::I64,
        VectorFamily::F16,
        VectorFamily::Bf16,
    ];

    /// The default family a kind's coordinates are packed into (ADR-0706, ADR-0736):
    /// the half-width kinds each hold their own 16-bit family, FLOAT32 `F32`,
    /// FLOAT `F64`, the integer kinds `I64`.
    pub const fn of_kind(kind: crate::value::VectorCoordKind) -> Self {
        use crate::value::VectorCoordKind;
        match kind {
            VectorCoordKind::Float16 => VectorFamily::F16,
            VectorCoordKind::BFloat16 => VectorFamily::Bf16,
            VectorCoordKind::Float32 => VectorFamily::F32,
            VectorCoordKind::Float64 => VectorFamily::F64,
            VectorCoordKind::Int8
            | VectorCoordKind::Int16
            | VectorCoordKind::Int32
            | VectorCoordKind::Int64 => VectorFamily::I64,
        }
    }

    /// Whether this buffer's family may be held under `kind`: the kind's own
    /// family, or the `I64` family, which is legal under every kind (its
    /// equality with the float spelling is the exact numeric rule). The one
    /// pairing predicate, read by the invariant check, durable decoder,
    /// and Parquet promoted vector codec alike.
    pub const fn pairs_with(self, kind: crate::value::VectorCoordKind) -> bool {
        matches!(self, VectorFamily::I64)
            || matches!(
                (self, kind),
                (VectorFamily::F16, crate::value::VectorCoordKind::Float16)
                    | (VectorFamily::Bf16, crate::value::VectorCoordKind::BFloat16)
                    | (VectorFamily::F32, crate::value::VectorCoordKind::Float32)
                    | (VectorFamily::F64, crate::value::VectorCoordKind::Float64)
            )
    }

    /// The wire tag — the one spelling, read by encoder and decoder alike.
    pub const fn tag(self) -> &'static str {
        match self {
            VectorFamily::F32 => "f32",
            VectorFamily::F64 => "f64",
            VectorFamily::I64 => "i64",
            VectorFamily::F16 => "f16",
            VectorFamily::Bf16 => "bf16",
        }
    }

    /// Bytes per coordinate, from the element types themselves — the one
    /// width table the codec and the memory charges both read.
    pub const fn width(self) -> usize {
        match self {
            VectorFamily::F16 | VectorFamily::Bf16 => std::mem::size_of::<u16>(),
            VectorFamily::F32 => std::mem::size_of::<f32>(),
            VectorFamily::F64 => std::mem::size_of::<f64>(),
            VectorFamily::I64 => std::mem::size_of::<i64>(),
        }
    }
}
