//! Range predicates priced from the key's numeric extremes: a window with
//! a literal end spans a fraction of `min..max` (values assumed uniform), a
//! parameter or a key with no numeric extremes falls to the default table.

use relate_names::RelTypeId;
use std::sync::Arc;

use relate_core::Value;
use relate_names::{NamedToken, PropKeyId};

use super::*;
use crate::stats::{ContainsCount, KeyStats, PatternStats, Provenance};
use crate::SelectivityBucket;

/// A 10 000-row `Person` and a 6 000-row `Company` joined by 60 000 `R`
/// edges; `Person.age` holds `extremes` when set, and no key statistics
/// otherwise.
struct AgeStub {
    extremes: Option<(Value, Value)>,
    /// What every parameter reads as: the supplied number, or unsupplied.
    param: Option<f64>,
}

impl PatternStats for AgeStub {
    fn label_rows(&self, (label, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        label.with_str(|text| rows_of(&[("Person", 10_000), ("Company", 6_000)], text))
    }
    fn equality_rows(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        _: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<u64> {
        None
    }
    fn contains_rows(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        _: &NamedToken<PropKeyId>,
        _: &Expr,
    ) -> Option<ContainsCount> {
        None
    }
    fn rel_type_rows(&self, (rel_type, _): &NamedToken<RelTypeId>) -> Option<u64> {
        rel_type.with_str(|text| rows_of(&[("R", 60_000)], text))
    }
    fn bound_value(&self, bound: &Expr) -> Option<Value> {
        matches!(bound, Expr::Parameter(_))
            .then_some(self.param)
            .flatten()
            .map(Value::Float)
    }
    fn key_stats(
        &self,
        _: &NamedToken<relate_names::LabelId>,
        property: &NamedToken<PropKeyId>,
    ) -> Option<Arc<KeyStats>> {
        let (min, max) = self.extremes.clone().filter(|_| property.0 == "age")?;
        Some(Arc::new(KeyStats {
            provenance: Provenance::Sketched,
            count: 10_000,
            declined: 0,
            distinct: 101,
            min: Some(min),
            max: Some(max),
            numeric_count: 10_000,
            int_sum: 0,
            float_sum: 0.0,
            heavy: Vec::new(),
        }))
    }
}

const AGES: AgeStub = AgeStub {
    extremes: Some((Value::Int(0), Value::Int(100))),
    param: None,
};

/// The estimate's rows and whether it came from the key statistics.
fn priced(cypher: &str, stats: &dyn PatternStats) -> (u128, Basis) {
    match estimate_of(cypher, stats) {
        Estimate::Scanned { rows, basis, .. } => (rows, basis),
        other => panic!("expected a scanned estimate, got {other:?}"),
    }
}

const SKETCHED: Basis = Basis::Statistic(Provenance::Sketched);

#[test]
fn a_one_sided_literal_range_spans_its_share_of_min_to_max() {
    // 0..=100: `age > 90` keeps the top tenth, `age < 25` the bottom quarter
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > 90 RETURN p", &AGES),
        (1_000, SKETCHED)
    );
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age < 25 RETURN p", &AGES),
        (2_500, SKETCHED)
    );
    // a constant written first is the same bound
    assert_eq!(
        priced("MATCH (p:Person) WHERE 90 < p.age RETURN p", &AGES),
        (1_000, SKETCHED)
    );
}

#[test]
fn a_literal_window_spans_the_gap_between_its_bounds() {
    assert_eq!(
        priced(
            "MATCH (p:Person) WHERE p.age >= 30 AND p.age <= 40 RETURN p",
            &AGES
        ),
        (1_000, SKETCHED)
    );
}

#[test]
fn a_bound_outside_the_extremes_clamps() {
    // everything is above -5, and nothing is above 500 (one row at least)
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > -5 RETURN p", &AGES),
        (10_000, SKETCHED)
    );
    let (rows, basis) = priced("MATCH (p:Person) WHERE p.age > 500 RETURN p", &AGES);
    assert_eq!((rows, basis), (1, SKETCHED));
}

#[test]
fn missing_extremes_fall_to_the_default_table() {
    let no_stats = AgeStub {
        extremes: None,
        param: None,
    };
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > 90 RETURN p", &no_stats),
        (3_000, Basis::Default)
    );
    // a key holding strings has no numeric extremes either
    let strings = AgeStub {
        extremes: Some((Value::String("a".into()), Value::String("z".into()))),
        param: None,
    };
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > 90 RETURN p", &strings),
        (3_000, Basis::Default)
    );
}

#[test]
fn a_literal_range_flips_the_plan_the_default_table_would_pick() {
    // `age >= 0` removes nothing from a key whose minimum is 0. The default
    // third makes the Person end cheaper than the whole Company label, but
    // the statistic prices it at every Person: both ends walk all the
    // edges, and the smaller Company seed scan wins the tie.
    const Q: &str = "MATCH (p:Person)-[:R]->(c:Company) WHERE p.age >= 0 RETURN p";
    let seed = |stats: &dyn PatternStats| first_label(&patterns_of(Q, stats)[0]);
    assert_eq!(
        seed(&AgeStub {
            extremes: None,
            param: None
        }),
        "Person"
    );
    assert_eq!(seed(&AGES), "Company");
}

#[test]
fn a_key_holding_an_infinity_has_no_range_to_price_over() {
    // an infinite extreme makes the spread meaningless: the default table
    // answers rather than a NaN fraction
    let infinite = AgeStub {
        extremes: Some((Value::Float(0.0), Value::Float(f64::INFINITY))),
        param: None,
    };
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > 90 RETURN p", &infinite),
        (3_000, Basis::Default)
    );
}

fn ages_with(param: Option<f64>) -> AgeStub {
    AgeStub {
        extremes: Some((Value::Int(0), Value::Int(100))),
        param,
    }
}

#[test]
fn a_supplied_parameter_prices_like_the_literal_of_its_value() {
    let stats = ages_with(Some(90.0));
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > $min RETURN p", &stats),
        priced("MATCH (p:Person) WHERE p.age > 90 RETURN p", &AGES)
    );
    assert_eq!(
        priced("MATCH (p:Person) WHERE $min < p.age RETURN p", &stats),
        (1_000, SKETCHED)
    );
    // a window of a parameter and a literal
    assert_eq!(
        priced(
            "MATCH (p:Person) WHERE p.age >= $min AND p.age < 95 RETURN p",
            &stats
        ),
        (500, SKETCHED)
    );
}

#[test]
fn an_unsupplied_parameter_prices_at_its_expectation() {
    let stats = ages_with(None);
    // one half of a one-sided range, one third of a window
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > $min RETURN p", &stats),
        (5_000, SKETCHED)
    );
    assert_eq!(
        priced(
            "MATCH (p:Person) WHERE p.age > $lo AND p.age < $hi RETURN p",
            &stats
        ),
        (3_334, SKETCHED)
    );
    // no usable extremes keeps the default table
    let no_stats = AgeStub {
        extremes: None,
        param: None,
    };
    assert_eq!(
        priced("MATCH (p:Person) WHERE p.age > $min RETURN p", &no_stats),
        (3_000, Basis::Default)
    );
}

/// The recorded bucket vector of the whole plan for `cypher`.
fn buckets(cypher: &str, stats: &dyn PatternStats) -> Vec<Option<SelectivityBucket>> {
    let query = relate_front::parse_and_lower(cypher).expect("valid cypher");
    let plan = crate::plan_with_stats(query, &mut |_| false, stats).expect("valid plan");
    crate::plan_value_buckets(&plan, stats)
}

const AGE_ABOVE: &str = "MATCH (p:Person) WHERE p.age > $min RETURN p";

#[test]
fn a_bucket_spans_a_factor_of_two_and_the_clamp_ends_stand_alone() {
    use SelectivityBucket::{Empty, Full, Log2};
    let at = |min: f64| buckets(AGE_ABOVE, &ages_with(Some(min)));
    assert_eq!(at(90.0), vec![Some(Log2(-3))]);
    assert_eq!(at(99.0), vec![Some(Log2(-7))]);
    // 0.99 of the rows is a factor-of-two away from neither 1.0 nor 0.5
    assert_eq!(at(1.0), vec![Some(Log2(0))]);
    // nothing selected and everything selected are their own buckets
    assert_eq!(at(100.0), vec![Some(Empty)]);
    assert_eq!(at(-5.0), vec![Some(Full)]);
    assert_eq!(at(0.0), vec![Some(Full)]);
}

#[test]
fn a_window_records_one_bucket_and_an_inverted_one_is_empty() {
    use SelectivityBucket::{Empty, Log2};
    let window = "MATCH (p:Person) WHERE p.age > $lo AND p.age < $hi RETURN p";
    // one collapsed term, however the written order
    let stats = ages_with(Some(25.0));
    assert_eq!(buckets(window, &stats), vec![Some(Empty)]);
    let literal = "MATCH (p:Person) WHERE p.age > 10 AND p.age < 60 RETURN p";
    assert_eq!(buckets(literal, &AGES), vec![Some(Log2(-1))]);
    let inverted = "MATCH (p:Person) WHERE p.age > 60 AND p.age < 10 RETURN p";
    assert_eq!(buckets(inverted, &AGES), vec![Some(Empty)]);
}

#[test]
fn a_term_priced_from_no_value_records_no_bucket() {
    // unsupplied parameter, a default-table key and a non-numeric constant:
    // one slot, empty
    let none = |cypher: &str, stats: &dyn PatternStats| buckets(cypher, stats) == vec![None];
    assert!(none(AGE_ABOVE, &ages_with(None)));
    let no_stats = AgeStub {
        extremes: None,
        param: Some(90.0),
    };
    assert!(none(AGE_ABOVE, &no_stats));
    assert!(none("MATCH (p:Person) WHERE p.age > 'x' RETURN p", &AGES));
}

#[test]
fn an_unpriceable_value_has_no_bucket_where_a_priced_one_had() {
    let priced = buckets(AGE_ABOVE, &ages_with(Some(90.0)));
    let nan = buckets(AGE_ABOVE, &ages_with(Some(f64::NAN)));
    assert_ne!(priced, nan);
    assert_eq!(nan, vec![None], "NaN is read as no value, never a window");
}

#[test]
fn a_supplied_parameter_flips_the_plan_the_default_table_would_pick() {
    // the same plan flip as the literal `age >= 0`, driven by the value of
    // `$min`: with the value the statistic prices the Person end at every
    // Person, without it the distribution's half keeps Person the seed
    const Q: &str = "MATCH (p:Person)-[:R]->(c:Company) WHERE p.age >= $min RETURN p";
    let seed = |stats: &dyn PatternStats| first_label(&patterns_of(Q, stats)[0]);
    assert_eq!(seed(&ages_with(Some(0.0))), "Company");
    assert_eq!(seed(&ages_with(None)), "Person");
}
