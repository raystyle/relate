//! REL8-1419: fold SetNodeProp into same-statement CreateNode in RedoLog.
//!
//! Differential & WAL replay equivalence integration test:
//! - CREATE (n:K) SET n = $m
//! - SET n += $m
//! - SET n.a = 1 SET n.a = 2 SET n.b = null
//! - CREATE (n:A) SET n:B SET n = $m (label-then-SET with uniqueness & existence constraints on :B!)
//! - CREATE (n:K) SET n = $m followed by REMOVE n.a
//! - multi-node CREATE (a:K), (b:K) SET a = $m1, b = $m2
//! - explicit transaction CREATE (n:K) in stmt 1 + SET n = $m in stmt 2 (with constraint violation in stmt 2!)
//! - CALL { ... } IN TRANSACTIONS with ON ERROR CONTINUE rollback
//!
//! Persist to a temp WAL store, reopen from WAL, verify exact node labels, properties, and
//! index lookup results survive WAL replay identically!

use crate::common;

use common::{
    rows::rows,
    values::{int, map, params, string},
};
use relate::{Connection, Database, Value};

fn setup_schema(conn: &mut Connection) {
    conn.query("CREATE CONSTRAINT unique_b_key FOR (n:B) REQUIRE n.key IS UNIQUE")
        .unwrap();
    conn.query("CREATE CONSTRAINT exist_b_val FOR (n:B) REQUIRE n.val IS NOT NULL")
        .unwrap();
    conn.query("CREATE CONSTRAINT unique_k7_code FOR (n:K7) REQUIRE n.code IS UNIQUE")
        .unwrap();
    conn.query("CREATE CONSTRAINT unique_k8_key FOR (n:K8) REQUIRE n.key IS UNIQUE")
        .unwrap();
}

// Case 1: CREATE (n:K1) SET n = $m
fn seed_case_1(conn: &mut Connection) {
    conn.query_with_params(
        "CREATE (n:K1) SET n = $m",
        params(&[("m", map(&[("x", int(10)), ("y", string("foo"))]))]),
    )
    .unwrap();
}

fn assert_case_1(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K1) RETURN n.x, n.y"),
        vec![vec![int(10), string("foo")]],
    );
}

// Case 2: SET n += $m
fn seed_case_2(conn: &mut Connection) {
    conn.query_with_params(
        "CREATE (n:K2 {p: 1, q: 2}) SET n += $m",
        params(&[("m", map(&[("q", int(99)), ("r", int(100))]))]),
    )
    .unwrap();
}

fn assert_case_2(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K2) RETURN n.p, n.q, n.r"),
        vec![vec![int(1), int(99), int(100)]],
    );
}

// Case 3: SET n.a = 1 SET n.a = 2 SET n.b = null
fn seed_case_3(conn: &mut Connection) {
    conn.query("CREATE (n:K3 {a: 0, b: 'temp'}) SET n.a = 1 SET n.a = 2 SET n.b = null")
        .unwrap();
}

fn assert_case_3(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K3) RETURN n.a, n.b"),
        vec![vec![int(2), Value::Null]],
    );
}

// Case 4: CREATE (n:A) SET n:B SET n = $m
// (label-then-SET with uniqueness & existence constraints on :B!)
fn seed_case_4(conn: &mut Connection) {
    conn.query_with_params(
        "CREATE (n:A) SET n:B SET n = $m",
        params(&[("m", map(&[("key", string("b1")), ("val", int(42))]))]),
    )
    .unwrap();

    // Verify constraint violations fail correctly:
    let dup_err = conn.query_with_params(
        "CREATE (n:A) SET n:B SET n = $m",
        params(&[("m", map(&[("key", string("b1")), ("val", int(43))]))]),
    );
    assert!(dup_err.is_err(), "duplicate key on :B must fail constraint");

    let exist_err = conn.query_with_params(
        "CREATE (n:A) SET n:B SET n = $m",
        params(&[("m", map(&[("key", string("b2"))]))]),
    );
    assert!(
        exist_err.is_err(),
        "missing val on :B must fail existence constraint"
    );
}

fn assert_case_4(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:B) RETURN n:A, n:B, n.key, n.val"),
        vec![vec![
            Value::Bool(true),
            Value::Bool(true),
            string("b1"),
            int(42),
        ]],
    );
    assert_eq!(
        rows(conn, "MATCH (n:B {key: 'b1'}) RETURN n.val"),
        vec![vec![int(42)]],
    );
}

// Case 5: CREATE (n:K) SET n = $m followed by REMOVE n.a
fn seed_case_5(conn: &mut Connection) {
    conn.query_with_params(
        "CREATE (n:K5) SET n = $m WITH n REMOVE n.a",
        params(&[("m", map(&[("a", int(1)), ("b", int(2))]))]),
    )
    .unwrap();
}

fn assert_case_5(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K5) RETURN n.a, n.b"),
        vec![vec![Value::Null, int(2)]],
    );
}

// Case 6: multi-node CREATE (a:K), (b:K) SET a = $m1, b = $m2
fn seed_case_6(conn: &mut Connection) {
    conn.query_with_params(
        "CREATE (a:K6), (b:K6) SET a = $m1, b = $m2",
        params(&[
            ("m1", map(&[("id", int(1)), ("name", string("alpha"))])),
            ("m2", map(&[("id", int(2)), ("name", string("beta"))])),
        ]),
    )
    .unwrap();
}

fn assert_case_6(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K6) RETURN n.id, n.name ORDER BY n.id"),
        vec![vec![int(1), string("alpha")], vec![int(2), string("beta")]],
    );
}

// Case 7: explicit transaction CREATE (n:K7) in stmt 1 + SET n = $m in stmt 2
// (with constraint violation in stmt 2!)
fn seed_case_7(conn: &mut Connection) {
    conn.query("CREATE (:K7 {code: 'dup'})").unwrap();

    conn.begin().unwrap();
    conn.query("CREATE (n:K7 {id: 100}) RETURN n").unwrap();
    let stmt2_err = conn.query_with_params(
        "MATCH (n:K7 {id: 100}) SET n = $m",
        params(&[("m", map(&[("id", int(100)), ("code", string("dup"))]))]),
    );
    assert!(
        stmt2_err.is_err(),
        "stmt 2 constraint violation should fail"
    );
    conn.rollback().unwrap();

    let r_k7 = rows(conn, "MATCH (n:K7 {id: 100}) RETURN count(n)");
    assert_eq!(r_k7, vec![vec![int(0)]]);
}

fn assert_case_7(conn: &mut Connection) {
    assert_eq!(
        rows(conn, "MATCH (n:K7) RETURN n.code"),
        vec![vec![string("dup")]],
    );
}

fn assert_k8_rows(conn: &mut Connection) {
    let r_k8 = rows(conn, "MATCH (n:K8) RETURN n.key ORDER BY n.key");
    assert_eq!(
        r_k8,
        vec![
            vec![string("batch1")],
            vec![string("batch2")],
            vec![string("existing")],
        ],
    );
}

// Case 8: CALL { ... } IN TRANSACTIONS with ON ERROR CONTINUE rollback
fn seed_case_8(conn: &mut Connection) {
    conn.query("CREATE (:K8 {key: 'existing'})").unwrap();
    conn.query(
        "UNWIND [{key: 'batch1'}, {key: 'existing'}, {key: 'batch2'}] AS r \
         CALL { WITH r CREATE (n:K8) SET n = r } IN TRANSACTIONS OF 1 ROWS ON ERROR CONTINUE",
    )
    .unwrap();

    assert_k8_rows(conn);
}

fn assert_case_8(conn: &mut Connection) {
    assert_k8_rows(conn);
    assert_eq!(
        rows(conn, "MATCH (n:K8 {key: 'batch1'}) RETURN n.key"),
        vec![vec![string("batch1")]],
    );
}

type CaseFn = fn(&mut Connection);

struct Case {
    seed: CaseFn,
    check: CaseFn,
}

const CASES: &[Case] = &[
    Case {
        seed: seed_case_1,
        check: assert_case_1,
    },
    Case {
        seed: seed_case_2,
        check: assert_case_2,
    },
    Case {
        seed: seed_case_3,
        check: assert_case_3,
    },
    Case {
        seed: seed_case_4,
        check: assert_case_4,
    },
    Case {
        seed: seed_case_5,
        check: assert_case_5,
    },
    Case {
        seed: seed_case_6,
        check: assert_case_6,
    },
    Case {
        seed: seed_case_7,
        check: assert_case_7,
    },
    Case {
        seed: seed_case_8,
        check: assert_case_8,
    },
];

fn seed_all_cases(conn: &mut Connection) {
    setup_schema(conn);
    for case in CASES {
        (case.seed)(conn);
    }
}

fn assert_all_cases(conn: &mut Connection) {
    for case in CASES {
        (case.check)(conn);
    }
}

#[test]
fn fold_set_into_create_node_wal_replay_equivalence() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().to_str().unwrap();

    // 1. Initial run on fresh DB; drop without checkpointing so reopen replays the WAL.
    {
        let db = Database::open(uri).unwrap();
        let mut conn = db.connect().unwrap();
        seed_all_cases(&mut conn);
        drop(conn);
        db.leak_without_checkpoint();
    }

    // 2. Reopen from WAL without checkpointing!
    // Verify exact node labels, properties, and index lookup results survive WAL replay identically!
    {
        let db = Database::open(uri).unwrap();
        let mut conn = db.connect().unwrap();
        assert_all_cases(&mut conn);
    }
}
