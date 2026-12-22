//! Differential integration tests for the opt-in cached physical execution plan (ADR-0914).
//!
//! Tests verify that running with `PreviewFeature::PhysicalPlan` enabled produces
//! byte-for-byte, row-for-row, and error-for-error identical results to running
//! with preview off (`OpenOptions::default()`).

use std::collections::BTreeMap;

use relate::{PreviewFeature, Value};

use crate::common;
use common::fixtures::{connection, gated_connection};
use common::values::params;

struct DifferentialPair {
    off: relate::Connection,
    on: relate::Connection,
}

impl DifferentialPair {
    fn new() -> Self {
        Self {
            off: connection(),
            on: gated_connection(&[PreviewFeature::PhysicalPlan]),
        }
    }

    fn setup(&mut self, cypher: &str) {
        self.off.query(cypher).expect("setup on preview-off");
        self.on.query(cypher).expect("setup on preview-on");
    }

    fn interpreter_oracle(cypher: &str) -> String {
        let head = cypher.trim_start();
        if head.len() >= 7
            && (head[..7].eq_ignore_ascii_case("EXPLAIN")
                || head[..7].eq_ignore_ascii_case("PROFILE"))
        {
            cypher.to_string()
        } else {
            format!("PROFILE {cypher}")
        }
    }

    fn assert_query(&mut self, cypher: &str) {
        // `PROFILE` attaches a metrics sink and always runs through the
        // interpreter, giving a real differential oracle against the default
        // cached `PhysicalPlan` execution path.
        let res_off = self.off.query(&Self::interpreter_oracle(cypher));
        let res_on = self.on.query(cypher);
        match (res_off, res_on) {
            (Ok(off), Ok(on)) => {
                assert_eq!(
                    off.header.columns, on.header.columns,
                    "columns mismatch for: {cypher}"
                );
                assert_eq!(off.rows, on.rows, "rows mismatch for: {cypher}");
            }
            (Err(e_off), Err(e_on)) => {
                assert_eq!(
                    e_off.to_string(),
                    e_on.to_string(),
                    "error mismatch for: {cypher}"
                );
            }
            (Ok(_), Err(e)) => {
                panic!("preview-off succeeded but preview-on failed for '{cypher}': {e}")
            }
            (Err(e), Ok(_)) => {
                panic!("preview-off failed for '{cypher}' ({e}) but preview-on succeeded")
            }
        }
    }

    fn assert_query_params(&mut self, cypher: &str, params: BTreeMap<String, Value>) {
        let res_off = self
            .off
            .query_with_params(&Self::interpreter_oracle(cypher), params.clone());
        let res_on = self.on.query_with_params(cypher, params);
        match (res_off, res_on) {
            (Ok(off), Ok(on)) => {
                assert_eq!(
                    off.header.columns, on.header.columns,
                    "columns mismatch for: {cypher}"
                );
                assert_eq!(off.rows, on.rows, "rows mismatch for: {cypher}");
            }
            (Err(e_off), Err(e_on)) => {
                assert_eq!(
                    e_off.to_string(),
                    e_on.to_string(),
                    "error mismatch for: {cypher}"
                );
            }
            (Ok(_), Err(e)) => {
                panic!("preview-off succeeded but preview-on failed for '{cypher}': {e}")
            }
            (Err(e), Ok(_)) => {
                panic!("preview-off failed for '{cypher}' ({e}) but preview-on succeeded")
            }
        }
    }
}

#[test]
fn constant_project_expressions_differential() {
    let mut pair = DifferentialPair::new();

    pair.assert_query("RETURN 1");
    pair.assert_query("RETURN 1 AS a, 'hi' AS b");
    pair.assert_query("RETURN 10 * 2 + 5 AS calc, true AS flag, null AS empty");

    pair.assert_query_params("RETURN $x + 1 AS v", params(&[("x", Value::Int(41))]));
    pair.assert_query_params(
        "RETURN $a + $b AS sum, $greeting AS msg",
        params(&[
            ("a", Value::Int(10)),
            ("b", Value::Int(20)),
            ("greeting", Value::String("hello".into())),
        ]),
    );

    // Re-run with different parameters to exercise cache hit with parameter substitution
    pair.assert_query_params("RETURN $x + 1 AS v", params(&[("x", Value::Int(100))]));
}

#[test]
fn missing_parameter_error_parity() {
    let mut pair = DifferentialPair::new();

    pair.assert_query("RETURN $missing");
    pair.assert_query_params("RETURN $a + $b AS sum", params(&[("a", Value::Int(1))]));
}

#[test]
fn single_node_indexed_point_read_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");
    pair.setup("CREATE (u:User {id: 3, age: 40})"); // missing 'name'
    pair.setup("CREATE INDEX FOR (n:User) ON (n.id)");

    // Literal lookup
    pair.assert_query("MATCH (n:User {id: 1}) RETURN n.name");
    pair.assert_query("MATCH (n:User {id: 2}) RETURN n.name");

    // Parameterized lookup: existing id
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(1))]),
    );
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(2))]),
    );

    // Non-existent id returns zero rows
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(999))]),
    );

    // Null parameter returns zero rows
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Null)]),
    );

    // Missing property returns Value::Null
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(3))]),
    );
}

#[test]
fn syntactic_perturbations_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");
    pair.setup("CREATE (u:User {id: 3, name: 'Charlie', age: 40})");
    pair.setup("CREATE INDEX FOR (n:User) ON (n.id)");

    // WHERE clause equality
    pair.assert_query_params(
        "MATCH (n:User) WHERE n.id = $id RETURN n.name",
        params(&[("id", Value::Int(1))]),
    );

    // Reversed comparison operand order
    pair.assert_query_params(
        "MATCH (n:User) WHERE $id = n.id RETURN n.name",
        params(&[("id", Value::Int(1))]),
    );

    // Index seek + residual WHERE filter
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) WHERE n.age > 20 RETURN n.name, n.age",
        params(&[("id", Value::Int(2))]),
    );
    pair.assert_query_params(
        "MATCH (n:User) WHERE n.id = $id AND n.age > 20 RETURN n.name, n.age",
        params(&[("id", Value::Int(2))]),
    );
    pair.assert_query_params(
        "MATCH (n:User) WHERE n.id = $id AND n.age > 35 RETURN n.name, n.age",
        params(&[("id", Value::Int(2))]),
    );
    pair.assert_query_params(
        "MATCH (n:User) WHERE n.id = $id AND n.age > 35 RETURN n.name, n.age",
        params(&[("id", Value::Int(3))]),
    );

    // Full node return
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n",
        params(&[("id", Value::Int(1))]),
    );
}

#[test]
fn unindexed_label_scan_with_where_filter_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");
    pair.setup("CREATE (u:User {id: 3, name: 'Charlie', age: 40})");

    pair.assert_query("MATCH (n:User) WHERE n.age >= 30 RETURN n.name");
    pair.assert_query("MATCH (n:User) WHERE n.age < 30 RETURN n.name");
    pair.assert_query("MATCH (n:User) WHERE n.name = 'Bob' RETURN n.age");
    pair.assert_query("MATCH (n:User) WHERE n.age = 999 RETURN n.name");
}

#[test]
fn skip_limit_bounds_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");
    pair.setup("CREATE (u:User {id: 3, name: 'Charlie', age: 40})");
    pair.setup("CREATE INDEX FOR (n:User) ON (n.id)");

    pair.assert_query("MATCH (n:User {id: 1}) RETURN n.name LIMIT 1");
    pair.assert_query("MATCH (n:User {id: 1}) RETURN n.name LIMIT 0");
    pair.assert_query("MATCH (n:User {id: 1}) RETURN n.name SKIP 1");
    pair.assert_query("MATCH (n:User) WHERE n.age >= 25 RETURN n.name LIMIT 2");
    pair.assert_query("MATCH (n:User) WHERE n.age >= 25 RETURN n.name SKIP 1 LIMIT 1");

    pair.assert_query_params(
        "MATCH (n:User) WHERE n.age >= 25 RETURN n.name LIMIT $lim",
        params(&[("lim", Value::Int(2))]),
    );
}

#[test]
fn index_invalidation_lifecycle_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");

    // 1. Unindexed scan: query runs against NodeScan
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(2))]),
    );

    // 2. CREATE INDEX advances schema epoch and invalidates cache entry
    pair.setup("CREATE INDEX user_id FOR (n:User) ON (n.id)");

    // Re-run must replan cleanly to NodeIndexSeek and return identical answer
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(2))]),
    );
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(1))]),
    );

    // 3. DROP INDEX advances schema epoch again
    pair.setup("DROP INDEX user_id");

    // Re-run must replan cleanly back to unindexed scan and return identical answer
    pair.assert_query_params(
        "MATCH (n:User {id: $id}) RETURN n.name",
        params(&[("id", Value::Int(2))]),
    );
}

#[test]
fn unsupported_shapes_clean_fallback_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");
    pair.setup("CREATE (u:User {id: 2, name: 'Bob', age: 25})");
    pair.setup("CREATE (u:User {id: 3, name: 'Charlie', age: 40})");

    // ORDER BY falls back cleanly
    pair.assert_query("MATCH (n:User) RETURN n.id ORDER BY n.id");

    // Aggregations fall back cleanly
    pair.assert_query("MATCH (n:User) RETURN count(*)");

    // OPTIONAL MATCH falls back cleanly
    pair.assert_query("OPTIONAL MATCH (n:Nonexistent) RETURN n");

    // Writes fall back cleanly
    pair.assert_query("CREATE (n:Item {name: 'pencil'}) RETURN n.name");

    // EXPLAIN succeeds identically
    pair.assert_query("EXPLAIN MATCH (n:User {id: 1}) RETURN n.name");

    // PROFILE succeeds identically
    pair.assert_query("PROFILE MATCH (n:User {id: 1}) RETURN n.name");
}

#[test]
fn explicit_transaction_with_uncommitted_writes_differential() {
    let mut pair = DifferentialPair::new();

    pair.setup("CREATE (u:User {id: 1, name: 'Alice', age: 30})");

    pair.off.begin().expect("off begin");
    pair.on.begin().expect("on begin");

    // Inside transaction, write uncommitted scratch
    pair.off
        .query("CREATE (u:User {id: 2, name: 'Bob', age: 25})")
        .expect("off write");
    pair.on
        .query("CREATE (u:User {id: 2, name: 'Bob', age: 25})")
        .expect("on write");

    // Query uncommitted write inside transaction: must return identical answers
    let res_off = pair
        .off
        .query("MATCH (n:User {id: 2}) RETURN n.name")
        .expect("off read");
    let res_on = pair
        .on
        .query("MATCH (n:User {id: 2}) RETURN n.name")
        .expect("on read");
    assert_eq!(res_off.rows, res_on.rows);

    // Rollback transaction
    pair.off.rollback().expect("off rollback");
    pair.on.rollback().expect("on rollback");

    // Verify after rollback that uncommitted data is gone on both
    pair.assert_query("MATCH (n:User {id: 2}) RETURN n.name");
}
