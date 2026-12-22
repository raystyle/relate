//! The one sum()/avg() accumulator (ADR-0205) — the numeric and
//! duration state behind both aggregates, the reference engine's
//! incremental average that answers avg(), and the pairwise combine the
//! morsel merge reduces it with. Nulls are skipped, numbers accumulate
//! through the one [`NumSum`] encoding (both aggregates read the
//! numeric payload — sum() and avg()'s exact integer arm read the sum,
//! avg() of floats the running mean), and a duration sample carries only the payload its
//! aggregate reads: the component-wise sum for `sum()`, the four
//! component running averages ([`DurationAverages`]) for `avg()`,
//! selected at construction where the aggregate kind is already known.
//! Mixing numbers with durations is a type error; the strict
//! `offer`/`mix` contract is the one thing every caller (the grouped
//! path, the horizontal rewrite, the one-hop fold, the morsel sink)
//! shares, so their behaviors cannot drift.

use std::num::NonZeroUsize;

use super::needs_numbers;
use relate_core::temporal::{self, DurationAverages, Temporal};
use relate_core::{Error, Result, Value};

/// Which of the two aggregates an accumulator serves — carried once, in
/// the empty state, where it seeds the duration payload that aggregate
/// reads.
#[derive(Clone, Copy)]
pub(crate) enum Aggregate {
    Sum,
    Avg,
}

#[derive(Clone)]
enum SumState {
    /// No payload yet — the only place the served aggregate is named,
    /// so the first duration offer seeds the payload that aggregate
    /// reads and nothing else ever restates the fact.
    Empty(Aggregate),
    Num {
        /// The numeric sum's one encoding ([`NumSum`]): `Exact` while
        /// only integers have been offered and their sum fits `i64`,
        /// `Folded` once a float has entered or the integer sum has
        /// left the `i64` range.
        sum: NumSum,
        /// The reference engine's incremental average
        /// ([`incremental_average`]), maintained on every offer so avg()
        /// can answer it directly: ordinary float lists then match the
        /// reference engine bit for bit, where a divided sum differs by
        /// an ulp (`[0.1, 0.2, 0.3]` is 0.2 against the sum's
        /// 0.20000000000000004). [`combine_means`] owns the merged
        /// form.
        mean: f64,
        /// Non-null numeric values seen (avg needs the divisor);
        /// non-zero by construction — `Num` seeds at one and only
        /// counts up.
        n: NonZeroUsize,
    },
    /// sum()'s duration payload: the component-wise accumulated
    /// duration.
    DurSum { acc: Temporal },
    /// avg()'s duration payload: the four component running averages —
    /// the months, days, seconds and sub-second nanosecond means the
    /// reference engine's own `AvgFunction` keeps — advanced per offer
    /// through [`incremental_average`] and merged through
    /// [`combine_means`], so ordinary duration lists match it exactly;
    /// answered through [`temporal::average_duration`], whose
    /// whole-days normalize keeps the days/seconds split a scaled sum
    /// would lose.
    DurAvg {
        avg: DurationAverages,
        /// Non-null duration values seen (the divisor);
        /// non-zero by construction, like the numeric arm's.
        n: NonZeroUsize,
    },
}

/// The one numeric sum behind `sum()` and `avg()`: the exact integer
/// track while only integers were offered and their sum fits `i64`
/// (integer averages then divide the exact sum), and once a float has
/// entered — or the integer sum has left the `i64` range — the float
/// track beside a still-exact integer tail, which converts only when
/// the whole sum is read. The variant is the flag the flattened
/// `int`/`float`/`used_float` triple used to carry.
#[derive(Clone)]
enum NumSum {
    Exact(i64),
    Folded { int: i64, float: f64 },
}

impl NumSum {
    /// The one integer-overflow ladder, shared by the offer and the
    /// merge: the exact integer track takes the value while it fits,
    /// and on overflow both sides fold into the float track at once —
    /// sum() then answers a float, never a wrapped negative (Neo4j's
    /// `SumAggregator`: `sum([max, 1])` is 9.223372036854776E18).
    fn add_int(&mut self, i: i64) {
        let (exact, int, float) = match self {
            Self::Exact(int) => (true, *int, 0.0),
            Self::Folded { int, float } => (false, *int, *float),
        };
        match int.checked_add(i) {
            Some(sum) if exact => *self = Self::Exact(sum),
            Some(sum) => *self = Self::Folded { int: sum, float },
            // The overflow folds both sides at once (the `Exact` side's
            // zero float track makes this its first sum).
            None => {
                *self = Self::Folded {
                    int: 0,
                    float: float + (int as f64 + i as f64),
                }
            }
        }
    }

    /// A float enters: the float track starts here — `Folded`, from
    /// this offer on.
    fn add_float(&mut self, f: f64) {
        match self {
            Self::Exact(int) => {
                let int = *int;
                *self = Self::Folded { int, float: f };
            }
            Self::Folded { float, .. } => *float += f,
        }
    }

    /// Merge another numeric sum in — the same two ladders, one pass:
    /// the other's integer tail first, then its float track.
    fn merge(&mut self, other: Self) {
        match other {
            Self::Exact(int) => self.add_int(int),
            Self::Folded { int, float } => {
                self.add_int(int);
                self.add_float(float);
            }
        }
    }

    /// The whole sum as one float: the float track plus the exact
    /// integer tail, the tail converting once, here.
    fn as_float(&self) -> f64 {
        match self {
            Self::Exact(int) => *int as f64,
            Self::Folded { int, float } => *float + *int as f64,
        }
    }
}

#[derive(Clone)]
pub(crate) struct SumAcc {
    state: SumState,
}

impl SumAcc {
    pub(crate) fn new(aggregate: Aggregate) -> Self {
        Self {
            state: SumState::Empty(aggregate),
        }
    }

    /// Offer one value with the strict sum()/avg() contract: nulls skipped,
    /// anything that is neither number nor duration is a type error.
    /// `name` ("sum"/"avg") labels the error. One offer for both aggregates,
    /// so the grouped, horizontal and fold paths cannot drift apart.
    pub(crate) fn offer(&mut self, v: &Value, name: &str) -> Result<()> {
        match v {
            Value::Int(i) => self.offer_int(*i, name),
            Value::Float(f) => self.offer_float(*f, name),
            Value::Temporal(t) if t.is_duration() => self.offer_duration(t, name),
            Value::Null => Ok(()),
            _ => Err(needs_numbers(name)),
        }
    }

    fn offer_int(&mut self, i: i64, name: &str) -> Result<()> {
        self.offer_number(NumSum::Exact(i), name)
    }

    fn offer_float(&mut self, f: f64, name: &str) -> Result<()> {
        self.offer_number(NumSum::Folded { int: 0, float: f }, name)
    }

    /// offer()'s numeric arm: the shared `Num` payload — both aggregates
    /// read it (sum() answers the sum, avg() the mean).
    fn offer_number(&mut self, seed: NumSum, name: &str) -> Result<()> {
        let value = seed.as_float();
        match &mut self.state {
            state @ SumState::Empty(_) => {
                *state = SumState::Num {
                    sum: seed,
                    mean: incremental_average(0.0, value, NonZeroUsize::MIN),
                    n: NonZeroUsize::MIN,
                };
            }
            SumState::Num { sum, mean, n } => {
                sum.merge(seed);
                *n = n.saturating_add(1);
                *mean = incremental_average(*mean, value, *n);
            }
            SumState::DurSum { .. } | SumState::DurAvg { .. } => return Err(Self::mix(name)),
        }
        Ok(())
    }

    /// A duration value: the payload arms are shaped by the state alone —
    /// the sum accumulates component-wise, the average advances its four
    /// running lanes through the one lane-wise seam
    /// ([`DurationAverages::zip`]) with the reference `AvgFunction`'s
    /// own per-component recurrence (`avg += (value - avg) / count`).
    fn offer_duration(&mut self, t: &Temporal, name: &str) -> Result<()> {
        // `offer` matched the Duration variant before forwarding here;
        // the one destructure this arm family needs, so the lane reads
        // below are total on the fields — no variant re-check between
        // the mutations.
        let Temporal::Duration {
            months,
            days,
            nanos,
        } = t
        else {
            return Err(Error::internal("offer forwards only duration values"));
        };
        let (months, days, nanos) = (*months, *days, *nanos);
        match &mut self.state {
            SumState::Empty(aggregate) => {
                // The n=1 running average is the offered value's own
                // component images.
                let seeded = match *aggregate {
                    Aggregate::Sum => SumState::DurSum { acc: t.clone() },
                    Aggregate::Avg => SumState::DurAvg {
                        avg: DurationAverages::from_fields(months, days, nanos),
                        n: NonZeroUsize::MIN,
                    },
                };
                self.state = seeded;
            }
            SumState::DurSum { acc } => {
                *acc = temporal::add_duration(acc, t)?;
            }
            SumState::DurAvg { avg, n } => {
                let offered = DurationAverages::from_fields(months, days, nanos);
                *n = n.saturating_add(1);
                *avg = avg.zip(offered, |mean, value| incremental_average(mean, value, *n));
            }
            // A number payload is the user's mix — numbers and durations
            // do not aggregate together, whichever aggregate runs.
            SumState::Num { .. } => return Err(Self::mix(name)),
        }
        Ok(())
    }

    fn mix(name: &str) -> Error {
        Error::invalid_argument_type(format!("{name}() cannot mix numbers and durations"))
    }

    /// sum(): durations answer the component-wise accumulated duration;
    /// over zero non-null values the result is 0, matching the reference
    /// engine. An avg() accumulator's state carries no sum payload —
    /// reaching this finish with one is the caller's contract
    /// violation, reported typed like every sibling guard.
    pub(crate) fn finish_sum(self) -> Result<Value> {
        match self.state {
            SumState::DurSum { acc } => Ok(Value::temporal(acc)),
            SumState::Empty(_) => Ok(Value::Int(0)),
            SumState::Num {
                sum: NumSum::Exact(int),
                ..
            } => Ok(Value::Int(int)),
            SumState::Num {
                sum: folded @ NumSum::Folded { .. },
                ..
            } => Ok(Value::Float(folded.as_float())),
            SumState::DurAvg { .. } => Err(Error::internal(
                "an avg() accumulator carries no sum payload",
            )),
        }
    }

    /// avg(): durations answer through the four component running
    /// averages, folded by [`temporal::average_duration`] — the reference
    /// engine's approximate chain plus its avg-only whole-days normalize,
    /// which keeps the days/seconds split (the same total a scaled sum
    /// reaches, split the way the reference engine does); numbers average
    /// as a float; over zero non-null values the result is null. An
    /// all-`INTEGER` sample keeps the exact divided integer sum — integer
    /// averages stay exact-when-exact. Once a float has entered the
    /// sample (or the integer sum has left the `i64` range) the running
    /// [`SumState::Num`]'s mean is the answer — the reference engine's
    /// own incremental average, ±Infinity and NaN included when the
    /// inputs carry them.
    pub(crate) fn finish_avg(self) -> Result<Value> {
        match self.state {
            SumState::DurAvg { avg, .. } => Ok(Value::temporal(temporal::average_duration(avg)?)),
            SumState::Empty(_) => Ok(Value::Null),
            // The exact integer arm: no float ever entered and the
            // integer sum never left the i64 range, so the division is
            // the exact average.
            SumState::Num {
                sum: sum @ NumSum::Exact(_),
                n,
                ..
            } => Ok(Value::Float(sum.as_float() / n.get() as f64)),
            SumState::Num {
                sum: NumSum::Folded { .. },
                mean,
                ..
            } => Ok(Value::Float(mean)),
            // A sum() accumulator never reaches here, for the symmetric
            // reason of finish_sum's guard: its state carries no running
            // averages.
            SumState::DurSum { .. } => Err(Error::internal(
                "a sum() accumulator carries no avg payload",
            )),
        }
    }

    /// Merge another `SumAcc` accumulator into `self` — both partials of
    /// one aggregate: an empty state adopts the other's payload when its
    /// own aggregate serves it, and the payload arms merge by shape.
    pub(crate) fn merge(&mut self, other: Self, name: &str) -> Result<()> {
        match (&mut self.state, other.state) {
            (_, SumState::Empty(_)) => Ok(()),
            (
                state @ SumState::Empty(Aggregate::Sum),
                other_state @ (SumState::Num { .. } | SumState::DurSum { .. }),
            )
            | (
                state @ SumState::Empty(Aggregate::Avg),
                other_state @ (SumState::Num { .. } | SumState::DurAvg { .. }),
            ) => {
                *state = other_state;
                Ok(())
            }
            // A duration payload this aggregate does not serve — merging
            // two different aggregates — is the merge caller's contract
            // violation, reported typed.
            (SumState::Empty(_), SumState::DurSum { .. } | SumState::DurAvg { .. }) => Err(
                Error::internal("sum()/avg() partials disagree on their aggregate"),
            ),
            (
                SumState::Num {
                    sum: self_sum,
                    mean: self_mean,
                    n: self_n,
                },
                SumState::Num {
                    sum: other_sum,
                    mean: other_mean,
                    n: other_n,
                },
            ) => {
                self_sum.merge(other_sum);
                let total = self_n.saturating_add(other_n.get());
                *self_mean = combine_means(*self_mean, other_mean, other_n, total);
                *self_n = total;
                Ok(())
            }
            (SumState::DurSum { acc: self_acc }, SumState::DurSum { acc: other_acc }) => {
                *self_acc = temporal::add_duration(self_acc, &other_acc)?;
                Ok(())
            }
            (
                SumState::DurAvg {
                    avg: self_avg,
                    n: self_n,
                },
                SumState::DurAvg {
                    avg: other_avg,
                    n: other_n,
                },
            ) => {
                let total = self_n.saturating_add(other_n.get());
                // Every lane merges as the numeric arm's mean does — one
                // shift of the whole difference ([`combine_means`]) —
                // through the one lane-wise seam ([`DurationAverages::zip`]).
                *self_avg = self_avg.zip(other_avg, |mean, other_mean| {
                    combine_means(mean, other_mean, other_n, total)
                });
                *self_n = total;
                Ok(())
            }
            (SumState::Num { .. }, SumState::DurSum { .. } | SumState::DurAvg { .. })
            | (SumState::DurSum { .. } | SumState::DurAvg { .. }, SumState::Num { .. }) => {
                Err(Self::mix(name))
            }
            // A sum partial merging into an average accumulator, or the
            // reverse — the payload shapes disagree, which only merging
            // two different aggregates produces: the caller's contract
            // violation, reported typed.
            (SumState::DurSum { .. }, SumState::DurAvg { .. })
            | (SumState::DurAvg { .. }, SumState::DurSum { .. }) => Err(Error::internal(
                "sum()/avg() duration partials disagree on their aggregate",
            )),
        }
    }
}

/// The one keep-or-slow rule the fold and the merge share: the eagerly
/// computed candidate stands when it is finite; a finite pair whose
/// difference overflowed answers the `rescaled` form, which scales the
/// operands before they meet so the mean the pair implies survives
/// (`[1e308, 1e308, -1e308]` is 3.3333333333333337E307, the reference
/// engine's answer); anything else answers through
/// [`incremental_average_slow_route`].
fn keep_or_slow(computed: f64, lhs: f64, rhs: f64, rescaled: impl FnOnce() -> f64) -> f64 {
    if computed.is_finite() {
        computed
    } else if lhs.is_finite() && rhs.is_finite() {
        rescaled()
    } else {
        incremental_average_slow_route(lhs, rhs)
    }
}

/// The reference engine's incremental average
/// (`org.neo4j.values.utils.ValueMath.incrementalAverage`) — the
/// cumulative moving average `mean + (value - mean) / count` behind its
/// `avg()`, with the reference engine's own slow route for a NaN or
/// ±Infinity result. A finite result returns as computed. When a finite
/// pair's difference overflows (`mean` and `value` huge and opposite),
/// the shift is formed from the pre-divided operands instead,
/// `mean + (value / count - mean / count)`, which cannot overflow for
/// a count of two or more: `[1e308, 1e308, -1e308]` averages to
/// 3.3333333333333337E307, and `[±max, ∓max]` to 0.0.
fn incremental_average(mean: f64, value: f64, count: NonZeroUsize) -> f64 {
    let count = count.get() as f64;
    keep_or_slow(mean + (value - mean) / count, mean, value, || {
        mean + (value / count - mean / count)
    })
}

/// The NaN/±Infinity arm of [`incremental_average`], reached only when
/// an operand is NaN or ±Infinity (a finite pair answered above).
/// Spelled as the reference engine spells its slow route
/// (`ValueMath.incrementalAverageSlowRoute`): a NaN operand makes NaN;
/// an infinite value entering a finite mean becomes the mean; a finite
/// value joining an infinite mean leaves it; opposite infinities make
/// NaN and same-sign ones stay.
fn incremental_average_slow_route(mean: f64, value: f64) -> f64 {
    if mean.is_nan() || value.is_nan() {
        return f64::NAN;
    }
    if (value == f64::INFINITY && mean == f64::NEG_INFINITY)
        || (value == f64::NEG_INFINITY && mean == f64::INFINITY)
    {
        return f64::NAN;
    }
    if value.is_infinite() && !mean.is_infinite() {
        return value;
    }
    mean
}

/// The pairwise combine of two partial running means — the morsel
/// merge's one mean policy, the merged form of [`incremental_average`]:
/// one shift of the whole difference (a pre-rounded `other_n / total`
/// weight would put a common merge one ulp off the sequential
/// recurrence — `[2.5, 2.5] + [7.5]` merging to 4.166666666666666
/// against its 4.166666666666667), the shared [`keep_or_slow`] rule
/// for an overflowed difference — there the count-weighted mean of the
/// pre-divided partials, which cannot overflow — and
/// [`incremental_average_slow_route`] for a non-finite partial mean
/// (see [`incremental_average`] for the policy those share). The merged
/// mean can still differ from the sequential recurrence in the last
/// ulp, the same order sensitivity a merged float sum already carries.
fn combine_means(mean: f64, other_mean: f64, other_n: NonZeroUsize, total: NonZeroUsize) -> f64 {
    let (other_n, total) = (other_n.get() as f64, total.get() as f64);
    let diff = other_mean - mean;
    keep_or_slow(mean + diff / total * other_n, mean, other_mean, || {
        mean / total * (total - other_n) + other_mean / total * other_n
    })
}
