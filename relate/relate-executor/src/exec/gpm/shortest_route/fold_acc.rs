//! The accumulators of the shortest-path aggregate fold: one [`ShortAcc`] per
//! aggregate item, fed a shortest path's row and multiplicity by
//! [`offer_accs`] (split from `fold.rs`, which owns the plan and the state).

use relate_core::{Result, Value};

use crate::ctx::ExecCtx;
use crate::distinct_set::DistinctSet;
use crate::eval::{eval, extreme_offer, Extreme};
use crate::row::Row;

use super::fold::ShortAggSpec;

pub(super) fn offer_accs(
    ctx: ExecCtx<'_>,
    eval_row: &Row,
    specs: &[ShortAggSpec],
    accs: &mut [ShortAcc],
    count: u128,
) -> Result<bool> {
    for (spec, acc) in specs.iter().zip(accs.iter_mut()) {
        let ok = match (spec, acc) {
            (ShortAggSpec::CountAlways, ShortAcc::Count(total)) => checked_add_u128(total, count),
            (ShortAggSpec::CountNonNull(expr), ShortAcc::Count(total)) => {
                let val = eval(ctx.graph, eval_row, expr, ctx.params)?;
                val.is_null() || checked_add_u128(total, count)
            }
            (ShortAggSpec::CountDistinct(expr), ShortAcc::CountDistinct(set)) => {
                let val = eval(ctx.graph, eval_row, expr, ctx.params)?;
                if !val.is_null() {
                    set.insert_value(&val)?;
                }
                true
            }
            (ShortAggSpec::Extreme(_, expr), ShortAcc::Extreme(kind, best)) => {
                let val = eval(ctx.graph, eval_row, expr, ctx.params)?;
                extreme_offer(best, *kind, val, Value::order_by_cmp);
                true
            }
            (ShortAggSpec::Sum(expr), ShortAcc::Sum(sum)) => {
                let val = eval(ctx.graph, eval_row, expr, ctx.params)?;
                sum.offer(&val, count)
            }
            (ShortAggSpec::Avg(expr), ShortAcc::Avg { sum, count: n }) => {
                let val = eval(ctx.graph, eval_row, expr, ctx.params)?;
                offer_avg(sum, n, &val, count)
            }
            _ => unreachable!("ShortAcc variant created by ShortAcc::new matches ShortAggSpec"),
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn checked_add_u128(total: &mut u128, count: u128) -> bool {
    match total.checked_add(count) {
        Some(next) => {
            *total = next;
            true
        }
        None => false,
    }
}

fn offer_avg(sum: &mut f64, n: &mut u128, val: &Value, count: u128) -> bool {
    match val {
        Value::Null => true,
        Value::Int(v) => {
            *sum += (*v as f64) * (count as f64);
            checked_add_u128(n, count)
        }
        Value::Float(f) => {
            *sum += f * (count as f64);
            checked_add_u128(n, count)
        }
        _ => false,
    }
}

pub(super) enum SumAcc {
    Int(i128),
    Float(f64),
}

impl SumAcc {
    fn offer(&mut self, val: &Value, count: u128) -> bool {
        match val {
            Value::Null => true,
            Value::Int(n) => match self {
                Self::Float(float_sum) => {
                    *float_sum += (*n as f64) * (count as f64);
                    true
                }
                Self::Int(int_sum) => {
                    let Ok(c) = i128::try_from(count) else {
                        return false;
                    };
                    let Some(prod) = i128::from(*n).checked_mul(c) else {
                        return false;
                    };
                    let Some(next) = int_sum.checked_add(prod) else {
                        return false;
                    };
                    *int_sum = next;
                    true
                }
            },
            Value::Float(f) => {
                let added = f * (count as f64);
                match self {
                    Self::Int(int_sum) => {
                        *self = Self::Float((*int_sum as f64) + added);
                    }
                    Self::Float(float_sum) => {
                        *float_sum += added;
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn finish(self) -> Option<Value> {
        match self {
            Self::Float(float_sum) => Some(Value::Float(float_sum)),
            Self::Int(int_sum) => i64::try_from(int_sum).ok().map(Value::Int),
        }
    }
}

pub(super) enum ShortAcc {
    Count(u128),
    CountDistinct(DistinctSet),
    Extreme(Extreme, Option<Value>),
    Sum(SumAcc),
    Avg { sum: f64, count: u128 },
}

impl ShortAcc {
    pub(super) fn new(spec: &ShortAggSpec) -> Self {
        match spec {
            ShortAggSpec::CountAlways | ShortAggSpec::CountNonNull(_) => Self::Count(0),
            ShortAggSpec::CountDistinct(_) => Self::CountDistinct(DistinctSet::default()),
            ShortAggSpec::Extreme(kind, _) => Self::Extreme(*kind, None),
            ShortAggSpec::Sum(_) => Self::Sum(SumAcc::Int(0)),
            ShortAggSpec::Avg(_) => Self::Avg { sum: 0.0, count: 0 },
        }
    }

    pub(super) fn finish(self) -> Option<Value> {
        match self {
            Self::Count(total) => i64::try_from(total).ok().map(Value::Int),
            Self::CountDistinct(set) => i64::try_from(set.len()).ok().map(Value::Int),
            Self::Extreme(_, best) => Some(best.unwrap_or(Value::Null)),
            Self::Sum(sum) => sum.finish(),
            Self::Avg { sum, count } => {
                if count == 0 {
                    Some(Value::Null)
                } else {
                    Some(Value::Float(sum / (count as f64)))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sum_acc_promotes_int_to_float_and_refuses_overflow() {
        let mut acc = SumAcc::Int(0);
        assert!(acc.offer(&Value::Null, 5));
        assert!(acc.offer(&Value::Int(3), 2));
        assert!(acc.offer(&Value::Float(0.5), 4));
        assert!(acc.offer(&Value::Int(2), 1));
        assert_eq!(acc.finish(), Some(Value::Float(10.0)));

        let mut int_only = SumAcc::Int(0);
        assert!(int_only.offer(&Value::Int(4), 3));
        assert!(!int_only.offer(&Value::String("x".into()), 1));
        assert_eq!(int_only.finish(), Some(Value::Int(12)));

        let mut overflow = SumAcc::Int(i128::MAX);
        assert!(!overflow.offer(&Value::Int(1), 1));
    }
}
