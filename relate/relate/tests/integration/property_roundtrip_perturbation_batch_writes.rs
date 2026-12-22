//! Deterministic perturbation test covering batch write paths:
//! - `MERGE ... ON CREATE SET ... ON MATCH SET ...` (both nodes and relationships)
//! - `UNWIND $batch AS item CREATE ...` (both nodes and relationships)
//! - `LOAD CSV WITH HEADERS FROM 'file://...' AS row CREATE ...` (both nodes and relationships)
//! - `CALL { ... } IN TRANSACTIONS OF 5 ROWS` (both nodes and relationships)
//!
//! Verified across in-memory later-statement reads, WAL-only reopen,
//! checkpoint reopen, second connection reads, and read-only opens (REL8-4102).

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use relate::{Connection, Database, OpenOptions, Value, ValueMap};
use relate_test_support::rng::Rng;

use super::common::fixtures::local_file_url;
use super::property_roundtrip_perturbation::{read_seed, SeedOnPanic};

struct BatchEntities {
    merge_node_id: String,
    merge_rel_id: String,
    unwind_node_ids: Vec<String>,
    unwind_rel_ids: Vec<String>,
    csv_node_ids: Vec<String>,
    csv_rel_ids: Vec<String>,
    tx_node_ids: Vec<String>,
    tx_rel_ids: Vec<String>,
}

fn verify_batch_state(conn: &mut Connection, entities: &BatchEntities) {
    assert_eq!(entities.unwind_node_ids.len(), 10);
    assert_eq!(entities.unwind_rel_ids.len(), 10);
    assert_eq!(entities.csv_node_ids.len(), 3);
    assert_eq!(entities.csv_rel_ids.len(), 3);
    assert_eq!(entities.tx_node_ids.len(), 12);
    assert_eq!(entities.tx_rel_ids.len(), 12);

    // 1. Verify MERGE entities (ON MATCH SET was applied)
    let m_node = conn
        .query_with_params(
            "MATCH (n) WHERE elementId(n) = $id RETURN n.created, n.matched, n.val",
            BTreeMap::from([(
                "id".into(),
                Value::String(Arc::from(entities.merge_node_id.as_str())),
            )]),
        )
        .unwrap();
    assert_eq!(
        m_node.rows,
        vec![vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::String(Arc::from("node_v2_matched"))
        ]],
        "merge node state mismatch"
    );

    let m_rel = conn
        .query_with_params(
            "MATCH ()-[r]->() WHERE elementId(r) = $id RETURN r.created, r.matched, r.val",
            BTreeMap::from([(
                "id".into(),
                Value::String(Arc::from(entities.merge_rel_id.as_str())),
            )]),
        )
        .unwrap();
    assert_eq!(
        m_rel.rows,
        vec![vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::String(Arc::from("rel_v2_matched"))
        ]],
        "merge rel state mismatch"
    );

    // 2. Verify UNWIND batch entities
    let u_nodes = conn
        .query("MATCH (n:UnwindNode) RETURN count(n), sum(n.item_val)")
        .unwrap();
    // 0 + 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9 = 45
    assert_eq!(
        u_nodes.rows,
        vec![vec![Value::Int(10), Value::Int(45)]],
        "unwind nodes aggregation mismatch"
    );

    let u_rels = conn
        .query("MATCH ()-[r:UNWIND_REL]->() RETURN count(r), sum(r.r_val)")
        .unwrap();
    assert_eq!(
        u_rels.rows,
        vec![vec![Value::Int(10), Value::Int(45)]],
        "unwind rels aggregation mismatch"
    );

    // 3. Verify LOAD CSV entities
    let csv_nodes = conn
        .query("MATCH (n:CsvNode) RETURN count(n), sum(toInteger(n.val))")
        .unwrap();
    // 100 + 200 + 300 = 600
    assert_eq!(
        csv_nodes.rows,
        vec![vec![Value::Int(3), Value::Int(600)]],
        "csv nodes mismatch"
    );

    let csv_rels = conn
        .query("MATCH ()-[r:CSV_REL]->() RETURN count(r), sum(toInteger(r.r_val))")
        .unwrap();
    assert_eq!(
        csv_rels.rows,
        vec![vec![Value::Int(3), Value::Int(600)]],
        "csv rels mismatch"
    );

    // 4. Verify CALL { ... } IN TRANSACTIONS OF 5 ROWS entities
    let tx_nodes = conn
        .query("MATCH (n:TxBatchNode) RETURN count(n), sum(n.tx_num)")
        .unwrap();
    // 12 items: 0..12 sum = 66
    assert_eq!(
        tx_nodes.rows,
        vec![vec![Value::Int(12), Value::Int(66)]],
        "tx batch nodes mismatch"
    );

    let tx_rels = conn
        .query("MATCH ()-[r:TX_BATCH_REL]->() RETURN count(r), sum(r.tx_r_num)")
        .unwrap();
    assert_eq!(
        tx_rels.rows,
        vec![vec![Value::Int(12), Value::Int(66)]],
        "tx batch rels mismatch"
    );
}

#[test]
fn property_roundtrip_perturbation_batch_write_paths() {
    let seed = read_seed();
    let _seed_guard = SeedOnPanic(seed);
    eprintln!("RELATE_PERTURB_SEED=0x{seed:016x} (batch write paths)");

    let mut rng = Rng(seed ^ 0xA5A5_5A5A_BEEF_CAFE);

    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("db").to_str().unwrap().to_string();

    let csv_dir = tempfile::tempdir().unwrap();
    let csv_nodes_file = csv_dir.path().join("nodes.csv");
    let csv_rels_file = csv_dir.path().join("rels.csv");

    let col_node_val = format!("val_{:04x}", rng.next_u64() & 0xFFFF);
    let col_rel_val = format!("rval_{:04x}", rng.next_u64() & 0xFFFF);

    fs::write(
        &csv_nodes_file,
        format!("node_id,{col_node_val},label\ncn_1,100,Alpha\ncn_2,200,Beta\ncn_3,300,Gamma\n"),
    )
    .unwrap();

    fs::write(
        &csv_rels_file,
        format!("rel_id,{col_rel_val},name\ncr_1,100,RAlpha\ncr_2,200,RBeta\ncr_3,300,RGamma\n"),
    )
    .unwrap();

    let csv_nodes_url = local_file_url(&csv_nodes_file);
    let csv_rels_url = local_file_url(&csv_rels_file);

    let open_opts = OpenOptions {
        load_csv_dir: Some(csv_dir.path().to_path_buf()),
        ..OpenOptions::default()
    };

    let entities: BatchEntities;

    // Stage 1: Execute all batch writes and verify in-memory reads.
    {
        let db = Database::open_with(&db_path, open_opts).unwrap();
        let mut conn = db.connect().unwrap();

        // Anchors for relationship creation
        let anchor_res = conn
            .query("CREATE (a:Anchor {name: 'A'}), (b:Anchor {name: 'B'}) RETURN elementId(a), elementId(b)")
            .unwrap();
        let anchor_a = anchor_res.rows[0][0].as_string().unwrap().to_string();
        let anchor_b = anchor_res.rows[0][1].as_string().unwrap().to_string();

        // 1. MERGE ... ON CREATE SET ... ON MATCH SET ...
        // First execution -> triggers ON CREATE SET
        let m_node_1 = conn
            .query(
                "MERGE (n:MergeNode {key: 'target_key'}) \
                 ON CREATE SET n.created = true, n.val = 'node_v1_created' \
                 ON MATCH SET n.matched = true, n.val = 'node_v1_matched' \
                 RETURN elementId(n), n.created, n.matched, n.val",
            )
            .unwrap();
        let merge_node_id = m_node_1.rows[0][0].as_string().unwrap().to_string();
        assert_eq!(m_node_1.rows[0][1], Value::Bool(true));
        assert_eq!(m_node_1.rows[0][2], Value::Null);
        assert_eq!(
            m_node_1.rows[0][3],
            Value::String(Arc::from("node_v1_created"))
        );

        // Second execution -> triggers ON MATCH SET
        let m_node_2 = conn
            .query(
                "MERGE (n:MergeNode {key: 'target_key'}) \
                 ON CREATE SET n.created = true, n.val = 'node_v2_created' \
                 ON MATCH SET n.matched = true, n.val = 'node_v2_matched' \
                 RETURN elementId(n), n.created, n.matched, n.val",
            )
            .unwrap();
        assert_eq!(m_node_2.rows[0][0].as_string().unwrap(), merge_node_id);
        assert_eq!(m_node_2.rows[0][1], Value::Bool(true));
        assert_eq!(m_node_2.rows[0][2], Value::Bool(true));
        assert_eq!(
            m_node_2.rows[0][3],
            Value::String(Arc::from("node_v2_matched"))
        );

        // Relationship MERGE ON CREATE / ON MATCH
        let m_rel_1 = conn
            .query_with_params(
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 MERGE (a)-[r:MERGE_REL {rkey: 'target_rkey'}]->(b) \
                 ON CREATE SET r.created = true, r.val = 'rel_v1_created' \
                 ON MATCH SET r.matched = true, r.val = 'rel_v1_matched' \
                 RETURN elementId(r), r.created, r.matched, r.val",
                BTreeMap::from([
                    ("a".into(), Value::String(Arc::from(anchor_a.as_str()))),
                    ("b".into(), Value::String(Arc::from(anchor_b.as_str()))),
                ]),
            )
            .unwrap();
        let merge_rel_id = m_rel_1.rows[0][0].as_string().unwrap().to_string();
        assert_eq!(m_rel_1.rows[0][1], Value::Bool(true));
        assert_eq!(m_rel_1.rows[0][2], Value::Null);

        let m_rel_2 = conn
            .query_with_params(
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 MERGE (a)-[r:MERGE_REL {rkey: 'target_rkey'}]->(b) \
                 ON CREATE SET r.created = true, r.val = 'rel_v2_created' \
                 ON MATCH SET r.matched = true, r.val = 'rel_v2_matched' \
                 RETURN elementId(r), r.created, r.matched, r.val",
                BTreeMap::from([
                    ("a".into(), Value::String(Arc::from(anchor_a.as_str()))),
                    ("b".into(), Value::String(Arc::from(anchor_b.as_str()))),
                ]),
            )
            .unwrap();
        assert_eq!(m_rel_2.rows[0][0].as_string().unwrap(), merge_rel_id);
        assert_eq!(m_rel_2.rows[0][1], Value::Bool(true));
        assert_eq!(m_rel_2.rows[0][2], Value::Bool(true));
        assert_eq!(
            m_rel_2.rows[0][3],
            Value::String(Arc::from("rel_v2_matched"))
        );

        // 2. UNWIND $batch AS item CREATE ...
        let mut unwind_batch = Vec::new();
        for i in 0..10 {
            let mut map = BTreeMap::new();
            map.insert(
                "uid".to_string(),
                Value::String(Arc::from(format!("u_{i}"))),
            );
            map.insert("uval".to_string(), Value::Int(i));
            unwind_batch.push(Value::Map(Arc::new(ValueMap::from(map))));
        }
        let u_n_res = conn
            .query_with_params(
                "UNWIND $batch AS item \
                 CREATE (n:UnwindNode {uid: item.uid, item_val: item.uval}) \
                 RETURN elementId(n)",
                BTreeMap::from([("batch".into(), Value::List(Arc::new(unwind_batch.clone())))]),
            )
            .unwrap();
        let unwind_node_ids: Vec<String> = u_n_res
            .rows
            .iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        let u_r_res = conn
            .query_with_params(
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 UNWIND $batch AS item \
                 CREATE (a)-[r:UNWIND_REL {uid: item.uid, r_val: item.uval}]->(b) \
                 RETURN elementId(r)",
                BTreeMap::from([
                    ("a".into(), Value::String(Arc::from(anchor_a.as_str()))),
                    ("b".into(), Value::String(Arc::from(anchor_b.as_str()))),
                    ("batch".into(), Value::List(Arc::new(unwind_batch))),
                ]),
            )
            .unwrap();
        let unwind_rel_ids: Vec<String> = u_r_res
            .rows
            .iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        // 3. LOAD CSV WITH HEADERS FROM 'file://...' AS row CREATE ...
        let csv_n_res = conn
            .query_with_params(
                &format!(
                    "LOAD CSV WITH HEADERS FROM $url AS row \
                     CREATE (n:CsvNode {{node_id: row.node_id, val: row.{col_node_val}, label: row.label}}) \
                     RETURN elementId(n)"
                ),
                BTreeMap::from([("url".into(), Value::String(Arc::from(csv_nodes_url.as_str())))]),
            )
            .unwrap();
        let csv_node_ids: Vec<String> = csv_n_res
            .rows
            .iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        let csv_r_res = conn
            .query_with_params(
                &format!(
                    "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                     LOAD CSV WITH HEADERS FROM $url AS row \
                     CREATE (a)-[r:CSV_REL {{rel_id: row.rel_id, r_val: row.{col_rel_val}, name: row.name}}]->(b) \
                     RETURN elementId(r)"
                ),
                BTreeMap::from([
                    ("a".into(), Value::String(Arc::from(anchor_a.as_str()))),
                    ("b".into(), Value::String(Arc::from(anchor_b.as_str()))),
                    ("url".into(), Value::String(Arc::from(csv_rels_url.as_str()))),
                ]),
            )
            .unwrap();
        let csv_rel_ids: Vec<String> = csv_r_res
            .rows
            .iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        // 4. CALL { ... } IN TRANSACTIONS OF 5 ROWS
        let mut tx_items = Vec::new();
        for i in 0..12 {
            let mut map = BTreeMap::new();
            map.insert(
                "tx_id".to_string(),
                Value::String(Arc::from(format!("tx_{i}"))),
            );
            map.insert("num".to_string(), Value::Int(i));
            tx_items.push(Value::Map(Arc::new(ValueMap::from(map))));
        }

        conn.query_with_params(
            "UNWIND $batch AS item \
             CALL (item) { CREATE (:TxBatchNode {tx_id: item.tx_id, tx_num: item.num}) } \
             IN TRANSACTIONS OF 5 ROWS",
            BTreeMap::from([("batch".into(), Value::List(Arc::new(tx_items.clone())))]),
        )
        .unwrap();

        conn.query_with_params(
            "UNWIND $batch AS item \
             CALL (item) { \
                 MATCH (a:Anchor {name: 'A'}), (b:Anchor {name: 'B'}) \
                 CREATE (a)-[r:TX_BATCH_REL {tx_id: item.tx_id, tx_r_num: item.num}]->(b) \
             } IN TRANSACTIONS OF 5 ROWS",
            BTreeMap::from([("batch".into(), Value::List(Arc::new(tx_items)))]),
        )
        .unwrap();

        let tx_n_ids: Vec<String> = conn
            .query("MATCH (n:TxBatchNode) RETURN elementId(n)")
            .unwrap()
            .rows
            .into_iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        let tx_r_ids: Vec<String> = conn
            .query("MATCH ()-[r:TX_BATCH_REL]->() RETURN elementId(r)")
            .unwrap()
            .rows
            .into_iter()
            .map(|r| r[0].as_string().unwrap().to_string())
            .collect();

        entities = BatchEntities {
            merge_node_id,
            merge_rel_id,
            unwind_node_ids,
            unwind_rel_ids,
            csv_node_ids,
            csv_rel_ids,
            tx_node_ids: tx_n_ids,
            tx_rel_ids: tx_r_ids,
        };

        // In-memory verification
        verify_batch_state(&mut conn, &entities);

        // Second connection verification
        let mut conn2 = db.connect().unwrap();
        verify_batch_state(&mut conn2, &entities);
    }

    // Stage 2: Reopen from WAL only, verify every entity, then checkpoint.
    {
        let db = Database::open(&db_path).unwrap();
        let mut conn = db.connect().unwrap();
        verify_batch_state(&mut conn, &entities);

        let mut conn2 = db.connect().unwrap();
        verify_batch_state(&mut conn2, &entities);

        let cp = conn.query("CALL db.checkpoint()").unwrap();
        assert_eq!(cp.rows[0][0], Value::Bool(true));
    }

    // Stage 3: Reopen from checkpoint on disk and verify again.
    {
        let db = Database::open(&db_path).unwrap();
        let mut conn = db.connect().unwrap();
        verify_batch_state(&mut conn, &entities);
    }

    // Stage 4: Read-only open (Database::open_read_only(&path)).
    {
        let ro_db = Database::open_read_only(&db_path).unwrap();
        let mut ro_conn = ro_db.connect().unwrap();
        verify_batch_state(&mut ro_conn, &entities);
    }
}
