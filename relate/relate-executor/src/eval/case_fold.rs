//! Zero-allocation ASCII case-folding (`toLower`/`toUpper`) and case-folded
//! string comparisons (`=`, `<>`, `CONTAINS`, `STARTS WITH`, `ENDS WITH`),
//! with exact fallback to materialized Unicode case mapping and 3VL semantics.

use std::sync::Arc;

use relate_core::{Error, Result, Value};
use relate_ir::BinaryOp;

use crate::overlay::ExecGraph;

use super::charge_unicode_expansion;

/// Case-folding transform (`toLower`/`lower` vs `toUpper`/`upper`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseFold {
    Lower,
    Upper,
}

impl CaseFold {
    #[inline]
    fn fold_ascii_byte(self, b: u8) -> u8 {
        match self {
            Self::Lower => b.to_ascii_lowercase(),
            Self::Upper => b.to_ascii_uppercase(),
        }
    }

    /// Narrow `v` to the admitted input domain of `toLower`/`toUpper`
    /// (`Some(&Arc<str>)` for strings or `None` for `Null`), returning
    /// `TypeError` for any other value kind.
    #[inline]
    pub(crate) fn admit_arg(v: &Value) -> Result<Option<&Arc<str>>> {
        match v {
            Value::String(s) => Ok(Some(s)),
            Value::Null => Ok(None),
            _ => Err(Error::ty("expected string")),
        }
    }

    /// Apply this case fold to `v`, reusing the `Arc<str>` without
    /// allocation when `v` is already ASCII in the target case.
    pub(crate) fn eval_value(self, graph: &ExecGraph<'_>, v: Value) -> Result<Value> {
        let Some(s) = Self::admit_arg(&v)? else {
            return Ok(Value::Null);
        };
        charge_unicode_expansion(graph, s)?;
        if s.is_ascii() && !s.bytes().any(|b| self.fold_ascii_byte(b) != b) {
            return Ok(Value::String(Arc::clone(s)));
        }
        let out = match self {
            Self::Lower => s.to_lowercase(),
            Self::Upper => s.to_uppercase(),
        };
        Ok(Value::String(out.into()))
    }
}

/// Binary operators that can evaluate ASCII case-folded string comparisons
/// without allocating a folded copy of either operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaseFoldCmpOp {
    Eq,
    Neq,
    Contains,
    StartsWith,
    EndsWith,
}

/// Single bijective table pairing [`BinaryOp`] and [`CaseFoldCmpOp`] so
/// conversion in both directions cannot drift.
const FOLDED_CMP_OPS: [(BinaryOp, CaseFoldCmpOp); 5] = [
    (BinaryOp::Eq, CaseFoldCmpOp::Eq),
    (BinaryOp::Neq, CaseFoldCmpOp::Neq),
    (BinaryOp::Contains, CaseFoldCmpOp::Contains),
    (BinaryOp::StartsWith, CaseFoldCmpOp::StartsWith),
    (BinaryOp::EndsWith, CaseFoldCmpOp::EndsWith),
];

impl CaseFoldCmpOp {
    /// Every [`CaseFoldCmpOp`] variant — the single test-vocabulary list
    /// shared by the differential parity matrix and the table-bijection check.
    #[cfg(test)]
    const ALL: [Self; 5] = [
        Self::Eq,
        Self::Neq,
        Self::Contains,
        Self::StartsWith,
        Self::EndsWith,
    ];

    #[inline]
    pub(crate) fn from_binary(op: BinaryOp) -> Option<Self> {
        FOLDED_CMP_OPS
            .iter()
            .find_map(|&(bin, folded)| (bin == op).then_some(folded))
    }

    #[inline]
    fn into_binary(self) -> BinaryOp {
        FOLDED_CMP_OPS
            .iter()
            .find_map(|&(bin, folded)| (folded == self).then_some(bin))
            .expect("every CaseFoldCmpOp variant is present in FOLDED_CMP_OPS")
    }
}

/// Which side(s) of a binary string comparison carry a [`CaseFold`] wrapper.
/// Always constructed through [`Self::from_folds`], which guarantees at least
/// one side is folded and that when both sides are folded their directions match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FoldedSides {
    pub(crate) left: Option<CaseFold>,
    pub(crate) right: Option<CaseFold>,
}

impl FoldedSides {
    /// Construct from optional left/right case-fold wrappers; returns `None`
    /// when neither side is folded or when the folds disagree (`toLower` vs `toUpper`).
    #[inline]
    pub(crate) fn from_folds(left: Option<CaseFold>, right: Option<CaseFold>) -> Option<Self> {
        match (left, right) {
            (Some(lf), Some(rf)) if lf == rf => Some(Self { left, right }),
            (Some(_), None) | (None, Some(_)) => Some(Self { left, right }),
            _ => None,
        }
    }
}

/// Upper bound on `haystack.len() * needle.len()` for the zero-alloc naive
/// `windows()` substring scan in `CaseFoldCmpOp::Contains`. Larger pairs fall
/// back to the materialized path, which charges `charge_unicode_expansion` and
/// runs stdlib's linear-time Two-Way `str::contains` (preventing quadratic DoS).
const CONTAINS_ZERO_ALLOC_WORK_LIMIT: usize = 4096;

/// Compare two ASCII byte slices under `op` using the caller-provided byte
/// equality predicate (`same`). Returns `None` when `op` is `Contains` and
/// `a.len() * b.len()` exceeds [`CONTAINS_ZERO_ALLOC_WORK_LIMIT`], forcing the
/// caller onto the materialized linear-time `str::contains` path.
#[inline]
fn cmp_bytes_with(
    op: CaseFoldCmpOp,
    a: &[u8],
    b: &[u8],
    same: impl Fn(&u8, &u8) -> bool,
) -> Option<bool> {
    let slice_eq =
        |x: &[u8], y: &[u8]| x.len() == y.len() && x.iter().zip(y).all(|(l, r)| same(l, r));
    Some(match op {
        CaseFoldCmpOp::Eq => slice_eq(a, b),
        CaseFoldCmpOp::Neq => !slice_eq(a, b),
        CaseFoldCmpOp::StartsWith => a.len() >= b.len() && slice_eq(&a[..b.len()], b),
        CaseFoldCmpOp::EndsWith => a.len() >= b.len() && slice_eq(&a[a.len() - b.len()..], b),
        CaseFoldCmpOp::Contains => {
            if a.len().saturating_mul(b.len()) > CONTAINS_ZERO_ALLOC_WORK_LIMIT {
                return None;
            }
            b.is_empty() || a.windows(b.len()).any(|w| slice_eq(w, b))
        }
    })
}

/// Evaluate a binary comparison where one or both operands are logically
/// wrapped in [`CaseFold`], avoiding per-row string allocation when both
/// operands are ASCII strings (and within [`CONTAINS_ZERO_ALLOC_WORK_LIMIT`]
/// for `CONTAINS`). Callers validate `lhs` via [`CaseFold::admit_arg`] before
/// evaluating `rhs` to preserve left-to-right error precedence.
pub(crate) fn cmp_case_folded(
    graph: &ExecGraph<'_>,
    op: CaseFoldCmpOp,
    sides: FoldedSides,
    lhs: Value,
    rhs: Value,
) -> Result<Value> {
    let FoldedSides {
        left: l_fold,
        right: r_fold,
    } = sides;
    if r_fold.is_some() {
        CaseFold::admit_arg(&rhs)?;
    }

    let ascii_cmp = match (&lhs, &rhs) {
        (Value::String(a), Value::String(b)) if a.is_ascii() && b.is_ascii() => {
            cmp_bytes_with(op, a.as_bytes(), b.as_bytes(), |&x, &y| {
                l_fold.map_or(x, |f| f.fold_ascii_byte(x))
                    == r_fold.map_or(y, |f| f.fold_ascii_byte(y))
            })
        }
        _ => None,
    };
    if let Some(matched) = ascii_cmp {
        return Ok(Value::Bool(matched));
    }

    let l = match l_fold {
        Some(fold) => fold.eval_value(graph, lhs)?,
        None => lhs,
    };
    let r = match r_fold {
        Some(fold) => fold.eval_value(graph, rhs)?,
        None => rhs,
    };
    super::binary_pure(graph.cancel_token(), op.into_binary(), l, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_fold_eval_reuses_arc_when_already_ascii_in_target_case() {
        let g = crate::graph::Graph::default();
        let eg = ExecGraph::read(&g);

        let lower_arc: Arc<str> = Arc::from("berlin-123");
        let out = CaseFold::Lower
            .eval_value(&eg, Value::String(Arc::clone(&lower_arc)))
            .unwrap();
        let Value::String(out_arc) = out else {
            panic!("expected string");
        };
        assert!(
            Arc::ptr_eq(&lower_arc, &out_arc),
            "already-lowercase ASCII must reuse Arc without allocating"
        );

        let upper_arc: Arc<str> = Arc::from("BERLIN-123");
        let out = CaseFold::Upper
            .eval_value(&eg, Value::String(Arc::clone(&upper_arc)))
            .unwrap();
        let Value::String(out_arc) = out else {
            panic!("expected string");
        };
        assert!(
            Arc::ptr_eq(&upper_arc, &out_arc),
            "already-uppercase ASCII must reuse Arc without allocating"
        );
    }

    #[test]
    fn cmp_case_folded_matches_materialized_binary_pure_across_ascii_unicode_and_errors() {
        let g = crate::graph::Graph::default();
        let eg = ExecGraph::read(&g);
        let samples: Vec<Value> = vec![
            Value::Null,
            Value::Int(42),
            Value::String("".into()),
            Value::String("berlin".into()),
            Value::String("Berlin".into()),
            Value::String("BERLIN".into()),
            Value::String("ber".into()),
            Value::String("BER".into()),
            Value::String("lin".into()),
            Value::String("LIN".into()),
            Value::String("erL".into()),
            Value::String("straße".into()),
            Value::String("STRASSE".into()),
            Value::String("München".into()),
            Value::String("münchen".into()),
            Value::String("İstanbul".into()),
        ];

        for fold in [CaseFold::Lower, CaseFold::Upper] {
            for sides in [
                FoldedSides::from_folds(Some(fold), None).unwrap(),
                FoldedSides::from_folds(None, Some(fold)).unwrap(),
                FoldedSides::from_folds(Some(fold), Some(fold)).unwrap(),
            ] {
                for op in CaseFoldCmpOp::ALL {
                    for lhs in &samples {
                        for rhs in &samples {
                            let expected = (|| -> Result<Value> {
                                let l = match sides.left {
                                    Some(f) => f.eval_value(&eg, lhs.clone())?,
                                    None => lhs.clone(),
                                };
                                let r = match sides.right {
                                    Some(f) => f.eval_value(&eg, rhs.clone())?,
                                    None => rhs.clone(),
                                };
                                super::super::binary_pure(None, op.into_binary(), l, r)
                            })();
                            let actual = cmp_case_folded(&eg, op, sides, lhs.clone(), rhs.clone());
                            assert_eq!(
                                actual.is_ok(),
                                expected.is_ok(),
                                "ok/err mismatch for {op:?} {sides:?} ({lhs:?}, {rhs:?}): actual={actual:?} expected={expected:?}"
                            );
                            if let (Ok(a), Ok(e)) = (actual, expected) {
                                assert_eq!(
                                    a, e,
                                    "value mismatch for {op:?} {sides:?} ({lhs:?}, {rhs:?})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn folded_cmp_ops_table_is_bijective_and_covers_all_variants() {
        for op in CaseFoldCmpOp::ALL {
            let bin = op.into_binary();
            assert_eq!(CaseFoldCmpOp::from_binary(bin), Some(op));
        }
        for &(bin, op) in &FOLDED_CMP_OPS {
            assert_eq!(CaseFoldCmpOp::from_binary(bin), Some(op));
            assert_eq!(op.into_binary(), bin);
        }
    }
}
