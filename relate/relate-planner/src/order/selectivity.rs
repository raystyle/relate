//! Pricing of predicates no index serves.
//!
//! An endpoint whose predicates no index serves used to price at its
//! whole label count, as if the filter removed nothing. This module
//! prices those predicates: an equality of an unindexed key from the key's
//! statistics (the heavy-value count or rows over distinct values, with the
//! answer's provenance), a function-wrapped equality (`tolower(p.gender)`)
//! from the raw distinct count, a range with a literal bound from the
//! key's numeric extremes (values assumed uniform between them), and
//! everything else from one documented default table (an equality keeps a
//! tenth of the rows, a one-sided range a third). The result says which: [`crate::Estimate::Statistic`] when
//! every term came from statistics, [`crate::Estimate::Defaulted`] when any
//! term fell to the table — never a measurement.

use relate_ir::{orient, pattern_prop_key, BinaryOp, Expr, NodePattern};
use relate_names::{NamedToken, PropKeyId, SmallName, Token};

use super::estimate::{min_over_labels, var_key, Basis};
use crate::literal::is_statement_constant;
use crate::literal::static_arg_value;
use crate::stats::{PatternStats, Provenance};

/// Equality (`=`) or a function-wrapped equality of one property.
const EQUALITY: f64 = 0.1;
/// A one-sided range (`<`, `<=`, `>`, `>=`).
const RANGE_ONE_SIDED: f64 = 0.3;
/// Both bounds of one property, collapsed as a pair rather than
/// multiplied (two independent thirds would claim 0.09 for a window the
/// one property bounds at both ends).
const RANGE_PAIR: f64 = 0.1;
/// The expectation of a bound drawn uniformly from the key's extremes: half
/// the rows for one side, a third for a window of two such bounds. What an
/// unsupplied parameter prices at when the key has extremes.
const EXPECTED_RANGE_ONE_SIDED: f64 = 0.5;
const EXPECTED_RANGE_PAIR: f64 = 1.0 / 3.0;
/// `<>` keeps nearly everything.
const NOT_EQUAL: f64 = 0.9;
/// `STARTS WITH` / `ENDS WITH` over a literal of length `len` keeps
/// `STRING_AFFIX / max(len, 1)`; a parameter assumes [`STRING_LEN`].
const STRING_AFFIX: f64 = 0.3;
const STRING_LEN: f64 = 6.0;
/// An `IN` list of unknown length.
const LIST_LEN: f64 = 25.0;
/// The floor of every selectivity: an estimate never reaches zero rows.
const MIN_SELECTIVITY: f64 = 1e-9;
/// Conjuncts combined by exponential backoff: the most selective
/// `BACKOFF_TERMS` count, each weighted by half the previous exponent.
const BACKOFF_TERMS: usize = 4;
/// Terms priced per endpoint. The ladder runs once per (pattern, row) in
/// the executor's cheapest-start loop, which stays allocation-free, so
/// the terms live in a fixed stack buffer. The stated policy: the backoff
/// reads only the [`BACKOFF_TERMS`] most selective terms, and a node with
/// more than `MAX_TERMS` priceable predicates keeps the first `MAX_TERMS`
/// in written order — the remainder is ignored, which can only make the
/// estimate less selective (the safe direction).
pub(super) const MAX_TERMS: usize = 16;

/// Which end of the property's range a bound limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Lower,
    Upper,
}

impl Side {
    fn opposite(self) -> Side {
        match self {
            Side::Lower => Side::Upper,
            Side::Upper => Side::Lower,
        }
    }
}

/// What one conjunct says about the start node's property: a fixed
/// selectivity with its basis, or a one-sided range bound that may pair
/// with its opposite on the same property. A bound carries its literal
/// value when the plan can read one (a literal, or a parameter the
/// statement supplied).
#[derive(Clone, Copy, Debug)]
enum Term<'a> {
    Scalar(f64, Basis),
    Bound(Property<'a>, Side, BoundReading),
}

/// What the plan reads of a range bound's value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BoundReading {
    /// A number: a literal, or a parameter the statement supplied.
    Known(f64),
    /// A parameter with no numeric value at plan time (an `EXPLAIN` run
    /// without parameters): priced at its expectation over uniform bounds.
    Unsupplied,
    /// Any other constant (a string, a temporal, a function): no numeric
    /// reading, so the default table prices it.
    Opaque,
}

impl BoundReading {
    fn value(self) -> Option<f64> {
        match self {
            BoundReading::Known(value) => Some(value),
            BoundReading::Unsupplied | BoundReading::Opaque => None,
        }
    }
}

/// A selectivity and the least trustworthy basis of its terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Priced {
    pub selectivity: f64,
    pub basis: Basis,
}

/// A comparison of the node's own property (or a function of it) with a
/// constant, oriented so the property is the left operand — the one
/// two-sided policy (`relate_ir::orient`) every recognizer in this crate
/// shares. A join predicate between two properties never matches. The key
/// comes with `wrapped`: whether a function sits between the comparison and
/// the property.
fn comparison<'a>(expr: &'a Expr, var: &SmallName) -> Option<(Property<'a>, BinaryOp, &'a Expr)> {
    let Expr::Binary { op, left, right } = expr else {
        return None;
    };
    let (property, constant, op) = orient(|e| targeted_property(e, var), left, right, *op)?;
    is_statement_constant(constant).then_some((property, op, constant))
}

/// The property a comparison targets: its key beside the plan-resolved
/// token, and whether a function sits between the comparison and the
/// property.
#[derive(Clone, Copy, Debug)]
struct Property<'a> {
    key: &'a SmallName,
    token: Token<PropKeyId>,
    wrapped: bool,
}

impl<'a> Property<'a> {
    /// The unwrapped property `key`: the one constructor of the plain form
    /// (a recognized bare `var.key` and a folded property-map pair share it).
    fn plain(key: &'a SmallName, token: Token<PropKeyId>) -> Self {
        Property {
            key,
            token,
            wrapped: false,
        }
    }
}

impl Property<'_> {
    fn named(&self) -> NamedToken<PropKeyId> {
        (self.key.clone(), self.token)
    }
}

/// Everything the pricing reads about the start node: its labels, the
/// label's row count (the population a selectivity scales) and the stats.
pub(crate) struct Context<'s> {
    pub node: &'s NodePattern,
    pub label_rows: u64,
    pub stats: &'s dyn PatternStats,
}

impl Context<'_> {
    /// Selectivity of `property = value` from the key's statistics: the
    /// smallest per-label estimate (a multi-label node is the conjunction),
    /// as a fraction of the label's rows. `None` when no label's
    /// statistics are built.
    fn equality(&self, property: &NamedToken<PropKeyId>, value: &Expr) -> Option<(f64, Basis)> {
        let best = min_over_labels(
            self.node,
            |label| self.stats.equality_estimate(label, property, value),
            |estimate| estimate.rows,
        )?;
        Some((self.fraction(best.rows), Basis::Statistic(best.provenance)))
    }

    /// Selectivity of a function-wrapped equality of `property`: one over
    /// the key's raw distinct count (folding can only merge values, so the
    /// raw count under-estimates the selected rows — the answer is a
    /// sketch, not a bound).
    fn wrapped_equality(&self, property: &NamedToken<PropKeyId>) -> Option<(f64, Basis)> {
        let distinct = min_over_labels(
            self.node,
            |label| {
                self.stats
                    .key_stats(label, property)
                    .map(|key| key.distinct)
                    .filter(|distinct| *distinct > 0)
            },
            |distinct| *distinct,
        )?;
        Some((
            1.0 / distinct as f64,
            Basis::Statistic(Provenance::Sketched),
        ))
    }

    /// Selectivity of the window `lo..=hi` (either end open) over the
    /// key's numeric `min..max`, assuming values spread uniformly between
    /// them — the assumption that makes the answer a sketch whatever the
    /// provenance of the extremes. The smallest per-label answer (a
    /// multi-label node is the conjunction); `None` when no label's
    /// statistics hold a non-degenerate numeric range.
    fn range(
        &self,
        property: &NamedToken<PropKeyId>,
        lo: Option<f64>,
        hi: Option<f64>,
    ) -> Option<(f64, Basis)> {
        let fraction = self
            .numeric_extremes(property)
            .map(|(min, max)| {
                let lo = lo.unwrap_or(min).max(min);
                let hi = hi.unwrap_or(max).min(max);
                ((hi - lo) / (max - min)).clamp(MIN_SELECTIVITY, 1.0)
            })
            .min_by(f64::total_cmp)?;
        Some((fraction, Basis::Statistic(Provenance::Sketched)))
    }

    /// Selectivity of a range whose bounds are unknown, at its expectation
    /// over bounds drawn uniformly from the key's extremes: one half for a
    /// one-sided range, one third for a window. The same usable-extremes
    /// gate and sketch basis as [`Context::range`]; `None` when no label
    /// has them, so the default table prices it.
    fn expected_range(
        &self,
        property: &NamedToken<PropKeyId>,
        fraction: f64,
    ) -> Option<(f64, Basis)> {
        self.numeric_extremes(property)
            .next()
            .is_some()
            .then_some((fraction, Basis::Statistic(Provenance::Sketched)))
    }

    /// The numeric `(min, max)` of the key under each label whose
    /// statistics hold a usable spread: finite and non-degenerate (a key
    /// holding an infinity has no meaningful spread to price over). The one
    /// reading [`Context::range`] and the expectation share.
    fn numeric_extremes(
        &self,
        property: &NamedToken<PropKeyId>,
    ) -> impl Iterator<Item = (f64, f64)> + '_ {
        let property = property.clone();
        self.node
            .labels
            .iter()
            .filter_map(move |label| self.stats.key_stats(label, &property))
            .filter_map(|key| {
                Some((
                    key.min.as_ref()?.as_number()?,
                    key.max.as_ref()?.as_number()?,
                ))
            })
            .filter(|(min, max)| min.is_finite() && max.is_finite() && max > min)
    }

    fn fraction(&self, rows: u64) -> f64 {
        fraction(rows, self.label_rows)
    }
}

/// `rows` as a selectivity of a label of `label_rows`, in
/// `[MIN_SELECTIVITY, 1]`: the one rows-to-selectivity conversion.
pub(super) fn fraction(rows: u64, label_rows: u64) -> f64 {
    (rows as f64 / (label_rows.max(1) as f64)).clamp(MIN_SELECTIVITY, 1.0)
}

/// The selectivity of every predicate on the node the ladder's measured
/// levels did not price: the folded property map's pairs and the
/// where-clause conjuncts that compare one of the node's properties (or a
/// function of it) with a constant. `None` when no such predicate exists,
/// so the caller keeps the plain label count.
pub(crate) fn price<'a>(
    ctx: &Context<'_>,
    where_conjuncts: impl Iterator<Item = &'a Expr>,
) -> Option<Priced> {
    let mut terms = [Term::Scalar(1.0, Basis::Default); MAX_TERMS];
    let len = collect_capped(ctx, where_conjuncts, &mut terms);
    (len > 0).then(|| combine(ctx, &terms[..len]))
}

/// Every predicate term the pricing reads, in written order: the one
/// derivation [`price`] and [`value_buckets`] share, so a bucket recorded
/// at plan time and re-derived on a cache hit read the same terms.
fn collect_terms<'a>(
    ctx: &Context<'_>,
    where_conjuncts: impl Iterator<Item = &'a Expr>,
    push: &mut impl FnMut(Term<'a>),
) {
    let node = ctx.node;
    if let Some(Expr::Map(pairs)) = node.properties.as_ref() {
        // like the where path, only a constant value is a filter: a map
        // value that reads another variable is a join key, not a narrowing
        for (key, value) in pairs
            .iter()
            .filter(|(_, value)| is_statement_constant(value))
        {
            let (key, token) = pattern_prop_key(&node.prop_keys, key);
            let property = Property::plain(&key, token);
            push(equality_term(ctx, &property, value));
        }
    }
    if let Some(var) = node.variable.as_ref() {
        for expr in where_conjuncts {
            if let Some(term) = conjunct_term(ctx, expr, var) {
                push(term);
            }
        }
    }
}

/// [`collect_terms`] into a fixed buffer, keeping the first `MAX_TERMS` in
/// written order (the policy [`MAX_TERMS`] states): the one bounded
/// collector [`price`] and [`value_buckets`] share. Returns how many
/// terms the buffer holds.
fn collect_capped<'a>(
    ctx: &Context<'_>,
    where_conjuncts: impl Iterator<Item = &'a Expr>,
    terms: &mut [Term<'a>; MAX_TERMS],
) -> usize {
    let mut len = 0;
    collect_terms(ctx, where_conjuncts, &mut |term| {
        if len < MAX_TERMS {
            terms[len] = term;
            len += 1;
        }
    });
    len
}

/// Price every term of `terms` (at most `MAX_TERMS`), a window's two
/// bounds as one: the one walk [`combine`] folds and [`value_buckets`]
/// maps, so the pairing and the order cannot drift between them.
fn for_each_priced(ctx: &Context<'_>, terms: &[Term<'_>], visit: &mut impl FnMut(TermPrice)) {
    let mut consumed = [false; MAX_TERMS];
    for (i, term) in terms.iter().enumerate() {
        if consumed[i] {
            continue;
        }
        visit(match *term {
            // an equality's fraction moves with the label's row count, which
            // ADR-0687's drift check already watches; only a range bound
            // prices from the key's extremes alone
            Term::Scalar(selectivity, basis) => TermPrice {
                selectivity,
                basis,
                from_value: false,
            },
            Term::Bound(property, side, bound) => {
                price_window(ctx, terms, &mut consumed, i, (property, side, bound))
            }
        });
    }
}

/// How a priced term's selectivity is remembered by a cached plan: the
/// base-2 logarithm of the fraction, rounded, so one bucket spans a factor
/// of two — a change the cost model could act on, never noise. The two
/// ends the clamp produces are their own buckets, so an empty answer is
/// never filed beside a small non-empty one, nor a full scan beside a half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectivityBucket {
    /// Nothing selected (the clamp's floor).
    Empty,
    /// Everything selected.
    Full,
    /// `round(log2(fraction))`, between the two.
    Log2(i8),
}

impl SelectivityBucket {
    fn of(fraction: f64) -> Self {
        if fraction <= MIN_SELECTIVITY {
            SelectivityBucket::Empty
        } else if fraction >= 1.0 {
            SelectivityBucket::Full
        } else {
            SelectivityBucket::Log2(fraction.log2().round() as i8)
        }
    }
}

/// The bucket of every priced term of the node, in the order [`price`]
/// folds them (the collapsed window is one term): `Some` for a term priced
/// from a value — a range bound the plan read as a number — and `None` for
/// one the default table or the distribution priced (or an equality, whose
/// fraction follows the label's row count, which the footprint's drift
/// check owns), which no value change can move. Allocates; the plan
/// cache calls it once per plan and once per hit, never the executor's
/// per-row loop.
pub(crate) fn value_buckets<'a>(
    ctx: &Context<'_>,
    where_conjuncts: impl Iterator<Item = &'a Expr>,
) -> Vec<Option<SelectivityBucket>> {
    let mut terms = [Term::Scalar(1.0, Basis::Default); MAX_TERMS];
    let len = collect_capped(ctx, where_conjuncts, &mut terms);
    let mut buckets = Vec::new();
    for_each_priced(ctx, &terms[..len], &mut |priced| {
        buckets.push(
            priced
                .from_value
                .then(|| SelectivityBucket::of(priced.selectivity)),
        );
    });
    buckets
}

/// A range bound as the plan can read it. A parameter — a plan-cache
/// placeholder included — is read through the statistics' view of the
/// statement's parameter map, the one gate that also decides when the
/// source prices from the distribution instead; every other constant
/// through the crate's one literal walk. No value is [`Unsupplied`]
/// (a parameter) or [`Opaque`] (anything else); a value no number prices
/// is `Opaque`, and a NaN, which orders against nothing, is `Unsupplied`
/// rather than a window the arithmetic would read as the whole range.
///
/// [`Unsupplied`]: BoundReading::Unsupplied
/// [`Opaque`]: BoundReading::Opaque
fn bound_of(ctx: &Context<'_>, expr: &Expr) -> BoundReading {
    let is_parameter = matches!(expr, Expr::Parameter(_));
    let value = if is_parameter {
        ctx.stats.bound_value(expr)
    } else {
        static_arg_value(expr)
    };
    match value {
        None if is_parameter => BoundReading::Unsupplied,
        None => BoundReading::Opaque,
        Some(value) => match value.as_number() {
            Some(number) if number.is_nan() => BoundReading::Unsupplied,
            Some(number) => BoundReading::Known(number),
            None => BoundReading::Opaque,
        },
    }
}

/// An equality of the property: from statistics when they speak (the
/// wrapped form from the raw distinct count), else the table.
fn equality_term<'a>(ctx: &Context<'_>, property: &Property<'_>, value: &Expr) -> Term<'a> {
    let key = property.named();
    let priced = if property.wrapped {
        ctx.wrapped_equality(&key)
    } else {
        ctx.equality(&key, value)
    };
    match priced {
        Some((selectivity, basis)) => Term::Scalar(selectivity, basis),
        None => Term::Scalar(EQUALITY, Basis::Default),
    }
}

/// `rows` scaled by `selectivity`, rounded up: a non-empty population
/// keeps at least one row and an empty one stays empty. The one place the
/// integer/float conversion lives; the selectivity is finite and in
/// `[MIN_SELECTIVITY, 1]` by construction ([`price`]).
pub(crate) fn scale_rows(rows: u128, selectivity: f64) -> u128 {
    debug_assert!(
        selectivity.is_finite() && (MIN_SELECTIVITY..=1.0).contains(&selectivity),
        "selectivity {selectivity} outside [MIN_SELECTIVITY, 1]"
    );
    ((rows as f64) * selectivity).ceil() as u128
}

/// Collapse opposite bounds of one property into one [`RANGE_PAIR`]
/// selectivity (each bound looks for an unconsumed opposite-side bound of
/// the same property later in the list), then back off over the most
/// selective terms: sorted ascending, `s0 * s1^(1/2) * s2^(1/4) *
/// s3^(1/8)`. That sits between full independence (a product, which
/// collapses a multi-property filter to near zero) and full correlation
/// (the minimum).
fn combine(ctx: &Context<'_>, terms: &[Term<'_>]) -> Priced {
    let mut selectivities = [1.0_f64; MAX_TERMS];
    let mut n = 0;
    let mut basis = Basis::Statistic(Provenance::Exact);
    for_each_priced(ctx, terms, &mut |priced| {
        selectivities[n] = priced.selectivity;
        basis = basis.min(priced.basis);
        n += 1;
    });
    let selectivity = backoff(&mut selectivities[..n]);
    Priced { selectivity, basis }
}

/// The exponential backoff over the most selective of `selectivities`
/// (sorted in place): `s0 * s1^(1/2) * s2^(1/4) * s3^(1/8)`, clamped to
/// `[MIN_SELECTIVITY, 1]`. The one spelling of the conjunct-combination
/// policy: the label level's priced terms and a complete key's
/// equality terms both read it.
pub(super) fn backoff(selectivities: &mut [f64]) -> f64 {
    selectivities.sort_by(f64::total_cmp);
    selectivities
        .iter()
        .take(BACKOFF_TERMS)
        .enumerate()
        // each term is weighted by half the previous exponent: 1, 1/2, 1/4, ..
        .map(|(k, s)| s.powf(0.5_f64.powi(k as i32)))
        .product::<f64>()
        .clamp(MIN_SELECTIVITY, 1.0)
}

/// The selectivity of the window one bound opens: its opposite-side bound
/// on the same property later in `terms`, when unconsumed, closes it (and
/// is marked consumed). A window with a literal end prices from the key's
/// extremes; anything else falls to the default table.
fn price_window(
    ctx: &Context<'_>,
    terms: &[Term<'_>],
    consumed: &mut [bool],
    at: usize,
    (property, side, bound): (Property<'_>, Side, BoundReading),
) -> TermPrice {
    let partner = (at + 1..terms.len()).find_map(|j| match terms[j] {
        Term::Bound(other, other_side, other_bound)
            if !consumed[j] && other.key == property.key && other_side == side.opposite() =>
        {
            Some((j, other_bound))
        }
        _ => None,
    });
    if let Some((j, _)) = partner {
        consumed[j] = true;
    }
    let paired = partner.map(|(_, other_bound)| other_bound);
    let (lo, hi) = match (side, paired) {
        (Side::Lower, Some(other)) => (bound, other),
        (Side::Upper, Some(other)) => (other, bound),
        (Side::Lower, None) => (bound, BoundReading::Opaque),
        (Side::Upper, None) => (BoundReading::Opaque, bound),
    };
    let key = property.named();
    let has_value = lo.value().is_some() || hi.value().is_some();
    let from_stats = if has_value {
        ctx.range(&key, lo.value(), hi.value())
    } else if lo == BoundReading::Unsupplied || hi == BoundReading::Unsupplied {
        // no value to price from: the expectation over uniform bounds
        ctx.expected_range(
            &key,
            if paired.is_some() {
                EXPECTED_RANGE_PAIR
            } else {
                EXPECTED_RANGE_ONE_SIDED
            },
        )
    } else {
        None
    };
    let from_value = from_stats.is_some() && has_value;
    let (selectivity, basis) = from_stats.unwrap_or(match paired {
        Some(_) => (RANGE_PAIR, Basis::Default),
        None => (RANGE_ONE_SIDED, Basis::Default),
    });
    TermPrice {
        selectivity,
        basis,
        from_value,
    }
}

/// One term's price (a window counts as one): its selectivity and basis, and whether a bound's
/// value (not the distribution or the table) produced it.
struct TermPrice {
    selectivity: f64,
    basis: Basis,
    from_value: bool,
}

/// One conjunct as a term on `var`'s property, or `None` when it is not a
/// comparison of that property with a constant.
fn conjunct_term<'a>(ctx: &Context<'_>, expr: &'a Expr, var: &SmallName) -> Option<Term<'a>> {
    let (property, op, constant) = comparison(expr, var)?;
    let scalar = |s| Term::Scalar(s, Basis::Default);
    Some(match op {
        BinaryOp::Eq => equality_term(ctx, &property, constant),
        BinaryOp::Neq => scalar(NOT_EQUAL),
        // a function of the property bounds a different value than the
        // property, so it never pairs: one one-sided term
        BinaryOp::Lt | BinaryOp::Lte | BinaryOp::Gt | BinaryOp::Gte if property.wrapped => {
            scalar(RANGE_ONE_SIDED)
        }
        BinaryOp::Lt | BinaryOp::Lte => Term::Bound(property, Side::Upper, bound_of(ctx, constant)),
        BinaryOp::Gt | BinaryOp::Gte => Term::Bound(property, Side::Lower, bound_of(ctx, constant)),
        BinaryOp::In => {
            let k = match constant {
                Expr::List(items) => items.len() as f64,
                _ => LIST_LEN,
            };
            scalar(1.0 - (1.0 - EQUALITY).powf(k))
        }
        BinaryOp::StartsWith | BinaryOp::EndsWith => {
            let len = match constant {
                Expr::String(text) => text.chars().count() as f64,
                _ => STRING_LEN,
            };
            scalar(STRING_AFFIX / len.max(1.0))
        }
        _ => return None,
    })
}

/// The property when `expr` is `var.key` or a function of it with
/// constant remaining arguments (`tolower(var.key)`).
fn targeted_property<'a>(expr: &'a Expr, var: &SmallName) -> Option<Property<'a>> {
    if let Some((key, token)) = var_key(expr, var) {
        return Some(Property::plain(key, token));
    }
    let Expr::Function { args, .. } = expr else {
        return None;
    };
    let (first, rest) = args.split_first()?;
    rest.iter().all(is_statement_constant).then(|| {
        targeted_property(first, var).map(|property| Property {
            wrapped: true,
            ..property
        })
    })?
}

// The fixed-value notion lives in the crate's constants home
// (`literal::is_statement_constant`, excluding core's one
// statement-volatile set): this module consumes it for its filters — a
// comparison against a volatile call is not a fixed-value filter — and
// spells no constant vocabulary of its own (the import above).
