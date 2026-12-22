//! `sum()` over arithmetic that reads more than one property of the same
//! relationship or node (`sum(l.unitPrice * l.quantity)`,
//! `sum(1 - l.discount)`) aggregates the expression per row, exactly as
//! the single-property forms and the `WITH`-aliased workaround do
//! (REL8-1197: the multi-property forms once answered 0). The values are
//! binary-exact so the sums compare with `==`.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{row, run};

const SEED: &str = "CREATE \
    (:Order {id: 1})-[:CONTAINS {unitPrice: 10.5, quantity: 3, discount: 0.25}]->(:Product {id: 1}), \
    (:Order {id: 2})-[:CONTAINS {unitPrice: 4.0, quantity: 2, discount: 0.5}]->(:Product {id: 2})";

#[test]
fn sum_over_a_multi_property_expression_matches_the_row_by_row_total() {
    let mut c = connection();
    run(&mut c, SEED);
    // 10.5 * 3 + 4.0 * 2
    let cases: [(&str, Value); 6] = [
        (
            "MATCH ()-[l:CONTAINS]->() RETURN sum(l.unitPrice * l.quantity)",
            Value::Float(39.5),
        ),
        (
            "MATCH ()-[l:CONTAINS]->() RETURN sum(1 - l.discount)",
            Value::Float(1.25),
        ),
        (
            "MATCH ()-[l:CONTAINS]->() RETURN sum(l.unitPrice * l.quantity * (1 - l.discount))",
            Value::Float(10.5 * 3.0 * 0.75 + 4.0 * 2.0 * 0.5),
        ),
        (
            "MATCH (o:Order)-[l:CONTAINS]->(p:Product) RETURN sum(l.unitPrice * l.quantity)",
            Value::Float(39.5),
        ),
        (
            "MATCH ()-[l:CONTAINS]->() WITH l.unitPrice * l.quantity AS x RETURN sum(x)",
            Value::Float(39.5),
        ),
        (
            "MATCH (o:Order) RETURN sum(o.id * o.id + o.id)",
            Value::Int(1 + 1 + 4 + 2),
        ),
    ];
    for (query, expected) in cases {
        assert_eq!(row(&mut c, query), vec![expected], "{query}");
    }
}
