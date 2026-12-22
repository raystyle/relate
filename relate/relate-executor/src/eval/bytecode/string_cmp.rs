//! The string column fast path of the bytecode's `property op literal`
//! gate: `=`, `<>`, `STARTS WITH` and `CONTAINS` against a string literal,
//! answered over the borrowed bytes of the records (REL8-3706).

use relate_core::NodeId;
use relate_ir::BinaryOp;
use relate_names::{NamedToken, PropKeyId};

use super::SelectionMask;
use crate::ctx::ExecCtx;
use crate::store::{StrConst, ValueRef};

/// The string tests [`string_compare`] serves: one model of the operator,
/// so the byte pass over plain strings and the per-slot answer for the
/// rest cannot disagree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StringCmp {
    Eq,
    Neq,
    StartsWith,
    Contains,
}

impl StringCmp {
    fn of(op: BinaryOp) -> Option<Self> {
        match op {
            BinaryOp::Eq => Some(Self::Eq),
            BinaryOp::Neq => Some(Self::Neq),
            BinaryOp::StartsWith => Some(Self::StartsWith),
            BinaryOp::Contains => Some(Self::Contains),
            _ => None,
        }
    }

    fn is_equality(self) -> bool {
        matches!(self, Self::Eq | Self::Neq)
    }

    /// The test over a plain string's bytes against the literal; `needle`
    /// is the literal's plain-string body (`None` when it encodes packed,
    /// which no plain string equals).
    fn holds_bytes(self, value: &[u8], lit: &str, needle: Option<&[u8]>) -> bool {
        match self {
            Self::Eq => needle == Some(value),
            Self::Neq => needle != Some(value),
            Self::StartsWith => value.starts_with(lit.as_bytes()),
            Self::Contains => {
                let lit = lit.as_bytes();
                lit.is_empty() || value.windows(lit.len()).any(|w| w == lit)
            }
        }
    }

    /// The test over a decoded string.
    fn holds_str(self, value: &str, lit: &str) -> bool {
        match self {
            Self::Eq => value == lit,
            Self::Neq => value != lit,
            Self::StartsWith => value.starts_with(lit),
            Self::Contains => value.contains(lit),
        }
    }
}

/// `property op lit` for a string literal and `=`, `<>`, `STARTS WITH` or
/// `CONTAINS`, read in place from the records: a string value decides, a
/// missing one is null (the row fails), any other type is left to the
/// evaluator. Returns those undecided active rows, or `None` when the
/// shape is not served.
pub(super) fn string_compare(
    ctx: ExecCtx<'_>,
    ids: &[NodeId],
    key: &NamedToken<PropKeyId>,
    op: BinaryOp,
    lit: &str,
    encoded: &StrConst,
    mask: &mut SelectionMask,
) -> Option<Vec<usize>> {
    let cmp = StringCmp::of(op)?;
    let mut misses = Vec::new();
    // The column holds borrowed slices of the plain strings, so nothing is
    // decoded or copied. A row of any other form is answered from its slot:
    // a packed timestamp compares encoded (`=`, `<>`) or decodes inline,
    // a missing key fails, another type is the evaluator's.
    let needle = encoded.plain_body();
    ctx.graph.node_prop_str_blocks(ids, key, |base, block| {
        for i in 0..block.len() {
            let idx = base + i;
            if mask.is_set(idx)
                && block.is_valid(i)
                && !cmp.holds_bytes(block.value(i), lit, needle)
            {
                mask.clear(idx);
            }
        }
        for &(row, slot) in block.misses() {
            let idx = base + usize::from(row);
            if !mask.is_set(idx) {
                continue;
            }
            if cmp.is_equality() && slot.is_string() {
                if slot.eq_str_const(encoded) != (cmp == StringCmp::Eq) {
                    mask.clear(idx);
                }
                continue;
            }
            match slot.value() {
                ValueRef::Str(s) => {
                    if !cmp.holds_str(&s, lit) {
                        mask.clear(idx);
                    }
                }
                ValueRef::Null => mask.clear(idx),
                _ => misses.push(idx),
            }
        }
    })?;
    Some(misses)
}
