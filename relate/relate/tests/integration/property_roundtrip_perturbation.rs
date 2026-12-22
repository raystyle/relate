//! Deterministic perturbation test covering node and relationship property
//! round-trips across `CompactProps` boundaries (0..=129 properties, fresh
//! uninterned keys, diverse value types, backtick-quoted names, Unicode
//! names, case collisions, polymorphic types, type overwriting, null removals,
//! SET mutations, REMOVE shrinking across boundaries 129 -> 64 -> 31 -> 3 -> 0,
//! relationship RANGE/TEXT indexes, UNIQUE/EXISTENCE constraints, aggregations,
//! second-connection reads, and read-only opens) through in-memory reads,
//! WAL-only reopen, and checkpoint reopen (ADR-0909, ADR-1007, REL8-4102).

use std::collections::BTreeMap;
use std::sync::Arc;

use relate::{Connection, Database, Value, ValueMap};
use relate_test_support::rng::Rng;

/// A name as a Cypher identifier: backticked, embedded backticks doubled.
pub(crate) fn quote(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

pub(crate) const PROP_COUNTS: [usize; 14] = [0, 1, 2, 3, 7, 15, 16, 31, 32, 63, 64, 127, 128, 129];

pub(crate) fn read_seed() -> u64 {
    match std::env::var("RELATE_PERTURB_SEED") {
        Ok(s) => {
            let trimmed = s.trim().replace('_', "");
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).expect("invalid hex in RELATE_PERTURB_SEED")
            } else {
                trimmed
                    .parse::<u64>()
                    .expect("invalid integer in RELATE_PERTURB_SEED")
            }
        }
        Err(_) => 0xD1CE_CAFE_2026_1007,
    }
}

pub(crate) struct SeedOnPanic(pub(crate) u64);

impl Drop for SeedOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("RELATE_PERTURB_SEED=0x{:016x}", self.0);
        }
    }
}

pub(crate) struct SampleValues {
    pub(crate) date: Value,
    pub(crate) datetime: Value,
    pub(crate) point: Value,
}

impl SampleValues {
    pub(crate) fn from_conn(conn: &mut Connection) -> Self {
        let res = conn
            .query("RETURN date('2025-03-14'), datetime('2025-03-14T12:30:45Z'), point({x: 1.5, y: 2.5})")
            .unwrap();
        let row = &res.rows[0];
        Self {
            date: row[0].clone(),
            datetime: row[1].clone(),
            point: row[2].clone(),
        }
    }

    pub(crate) fn next_value(&self, rng: &mut Rng, seq: usize) -> Value {
        match seq % 11 {
            0 => Value::Int((rng.next_u64() as i64) % 100_000 - 50_000),
            1 => Value::Int(if rng.below(2) == 0 {
                0
            } else {
                (rng.next_u64() & 0x7FFF_FFFF_FFFF) as i64
            }),
            2 => Value::Float(((rng.below(2000) as f64) - 1000.0) * 0.25),
            3 => Value::String(Arc::from("")),
            4 => Value::String(Arc::from(format!("s{}", rng.below(999)))),
            5 => Value::String(Arc::from(format!(
                "2025-03-{:02}T12:30:{:02}Z",
                (seq % 28) + 1,
                seq % 60
            ))),
            6 => Value::String(Arc::from(format!("{}_{}", "long_payload_".repeat(8), seq))),
            7 => Value::Bool(rng.below(2) == 0),
            8 => Value::List(Arc::new(vec![
                Value::Int(seq as i64),
                Value::Int(-(seq as i64) - 1),
                Value::Int(rng.below(500) as i64),
            ])),
            9 => Value::List(Arc::new(vec![
                Value::String(Arc::from("a")),
                Value::String(Arc::from(format!("item_{seq}"))),
            ])),
            10 => match (seq / 11) % 3 {
                0 => self.date.clone(),
                1 => self.datetime.clone(),
                _ => self.point.clone(),
            },
            _ => unreachable!(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntityKind {
    Node,
    Rel,
}

impl EntityKind {
    pub(crate) fn pattern(self) -> &'static str {
        match self {
            Self::Node => "(e)",
            Self::Rel => "()-[e]->()",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Rel => "rel",
        }
    }
}

pub(crate) struct ExpectedEntity {
    pub(crate) eid: String,
    pub(crate) props: BTreeMap<String, Value>,
}

pub(crate) fn create_entity(
    conn: &mut Connection,
    query: &str,
    mut params: BTreeMap<String, Value>,
    props: BTreeMap<String, Value>,
) -> ExpectedEntity {
    params.insert(
        "props".into(),
        Value::Map(Arc::new(ValueMap::from(props.clone()))),
    );
    let res = conn.query_with_params(query, params).unwrap();
    let eid = res.rows[0][0].as_string().unwrap().to_string();
    ExpectedEntity { eid, props }
}

fn special_property_key(i: usize, prefix: &str) -> String {
    match i {
        0 => format!("prop with space_{prefix}"),
        1 => format!("a-b.c_{prefix}"),
        2 => format!("日本語_key_{prefix}"),
        3 => format!("café_µ_{prefix}"),
        4 => format!("Amount_{prefix}"),
        5 => format!("amount_{prefix}"),
        6 => format!("Id_{prefix}"),
        7 => format!("id_{prefix}"),
        other => format!("{prefix}_{other}"),
    }
}

fn build_unique_props(
    rng: &mut Rng,
    samples: &SampleValues,
    prefix: &str,
    count: usize,
) -> BTreeMap<String, Value> {
    let mut props = BTreeMap::new();
    for i in 0..count {
        let key = special_property_key(i, prefix);
        let val = match i {
            4 => Value::Int(100),
            5 => Value::Int(200),
            6 => Value::String(Arc::from("ID_UPPER")),
            7 => Value::String(Arc::from("id_lower")),
            _ => samples.next_value(rng, i),
        };
        props.insert(key, val);
    }
    props
}

pub(crate) fn verify_entity(conn: &mut Connection, kind: EntityKind, entity: &ExpectedEntity) {
    let pattern = kind.pattern();
    let kind_name = kind.name();

    // 1. Full properties(e) map check in a separate statement.
    let mut params = BTreeMap::new();
    params.insert("eid".into(), Value::String(Arc::from(entity.eid.as_str())));
    let map_res = conn
        .query_with_params(
            &format!("MATCH {pattern} WHERE elementId(e) = $eid RETURN properties(e)"),
            params.clone(),
        )
        .unwrap();
    let expected_map = Value::Map(Arc::new(ValueMap::from(entity.props.clone())));
    assert_eq!(
        map_res.rows,
        vec![vec![expected_map]],
        "{kind_name} {} properties(e) mismatch (count={})",
        entity.eid,
        entity.props.len()
    );

    if entity.props.is_empty() {
        return;
    }

    // 2. Individual property projections e.<k> for every single key (no silent nulls).
    let keys: Vec<&String> = entity.props.keys().collect();
    let return_items: String = keys
        .iter()
        .map(|k| format!("e.{}", quote(k)))
        .collect::<Vec<_>>()
        .join(", ");
    let proj_res = conn
        .query_with_params(
            &format!("MATCH {pattern} WHERE elementId(e) = $eid RETURN {return_items}"),
            params.clone(),
        )
        .unwrap();
    let expected_row: Vec<Value> = keys.iter().map(|k| entity.props[*k].clone()).collect();
    assert_eq!(
        proj_res.rows,
        vec![expected_row],
        "{kind_name} {} individual property read mismatch (count={})",
        entity.eid,
        entity.props.len()
    );

    // 3. WHERE equality filter on the first and last property keys.
    let filter_keys: Vec<&String> = if keys.len() == 1 {
        vec![keys[0]]
    } else {
        vec![keys[0], keys[keys.len() - 1]]
    };
    for fk in filter_keys {
        let mut fparams = params.clone();
        fparams.insert("v".into(), entity.props[fk].clone());
        let where_res = conn
            .query_with_params(
                &format!(
                    "MATCH {pattern} WHERE elementId(e) = $eid AND e.{} = $v RETURN count(e)",
                    quote(fk)
                ),
                fparams,
            )
            .unwrap();
        assert_eq!(
            where_res.rows,
            vec![vec![Value::Int(1)]],
            "{kind_name} {} WHERE filter failed on key `{fk}`",
            entity.eid
        );
    }
}

fn assert_paid_rel(conn: &mut Connection, id: &str, amount: Value, ts: i64) {
    let mut params = BTreeMap::new();
    params.insert("id".into(), Value::String(Arc::from(id)));
    params.insert("amount".into(), amount);
    params.insert("ts".into(), Value::Int(ts));
    let res = conn
        .query_with_params(
            "MATCH ()-[r:PAID]->() WHERE r.id = $id AND r.amount = $amount AND r.ts = $ts RETURN count(r)",
            params,
        )
        .unwrap();
    assert_eq!(
        res.rows,
        vec![vec![Value::Int(1)]],
        "global WHERE filter failed for PAID rel {id}"
    );
}

struct MutatedEntities<'a> {
    idx_rel_type: &'a str,
    mutated_node_id: &'a str,
    mutated_rel_id: &'a str,
    null_node_id: &'a str,
    null_rel_id: &'a str,
    shrink_node_id: &'a str,
    shrink_rel_id: &'a str,
}

fn verify_all(
    conn: &mut Connection,
    nodes: &[ExpectedEntity],
    rels: &[ExpectedEntity],
    targets: &MutatedEntities<'_>,
) {
    for n in nodes {
        verify_entity(conn, EntityKind::Node, n);
    }
    for r in rels {
        verify_entity(conn, EntityKind::Rel, r);
    }
    assert_paid_rel(conn, "tx-0", Value::Int(5), 1);
    assert_paid_rel(conn, "tx-1", Value::Float(12.5), 2);

    // Verify overwritten types: final type was List([10, 20, 30]) after `SET e = $m`
    for (kind, eid) in [
        (EntityKind::Node, targets.mutated_node_id),
        (EntityKind::Rel, targets.mutated_rel_id),
    ] {
        let pattern = kind.pattern();
        let res = conn
            .query_with_params(
                &format!(
                    "MATCH {pattern} WHERE elementId(e) = $id \
                     RETURN e.typed_key, e.fresh_uninterned_k IS NULL, size(keys(e))"
                ),
                BTreeMap::from([("id".into(), Value::String(Arc::from(eid)))]),
            )
            .unwrap();
        assert_eq!(
            res.rows[0][0],
            Value::List(Arc::new(vec![
                Value::Int(10),
                Value::Int(20),
                Value::Int(30)
            ])),
            "overwritten type check failed for {}",
            kind.name()
        );
        assert_eq!(res.rows[0][1], Value::Bool(true));
        assert_eq!(res.rows[0][2], Value::Int(1));
    }

    // Verify null removal: `null_target` is absent from properties(e) and is null
    for (kind, eid) in [
        (EntityKind::Node, targets.null_node_id),
        (EntityKind::Rel, targets.null_rel_id),
    ] {
        let pattern = kind.pattern();
        let res = conn
            .query_with_params(
                &format!(
                    "MATCH {pattern} WHERE elementId(e) = $id \
                     RETURN e.null_target IS NULL, e.kept_prop, properties(e)"
                ),
                BTreeMap::from([("id".into(), Value::String(Arc::from(eid)))]),
            )
            .unwrap();
        assert_eq!(res.rows[0][0], Value::Bool(true));
        assert_eq!(res.rows[0][1], Value::String(Arc::from("stay")));
        let Value::Map(map) = &res.rows[0][2] else {
            panic!("expected map");
        };
        assert!(!map.contains_key("null_target"), "key was not removed");
        assert_eq!(
            map.get("kept_prop"),
            Some(&Value::String(Arc::from("stay")))
        );
    }

    // Verify shrunken entities (129 -> 0): properties are completely empty
    for (kind, eid) in [
        (EntityKind::Node, targets.shrink_node_id),
        (EntityKind::Rel, targets.shrink_rel_id),
    ] {
        let pattern = kind.pattern();
        let res = conn
            .query_with_params(
                &format!("MATCH {pattern} WHERE elementId(e) = $id RETURN properties(e), e.sk_0"),
                BTreeMap::from([("id".into(), Value::String(Arc::from(eid)))]),
            )
            .unwrap();
        let Value::Map(map) = &res.rows[0][0] else {
            panic!("expected map");
        };
        assert!(
            map.is_empty(),
            "shrunken entity {} properties not empty: {map:?}",
            kind.name()
        );
        assert_eq!(res.rows[0][1], Value::Null);
    }

    // Verify relationship RANGE index, TEXT index, UNIQUE constraint, sum, order
    let idx_rel = targets.idx_rel_type;
    let range_eq = conn
        .query(&format!(
            "MATCH ()-[r:{idx_rel}]->() WHERE r.num_idx = 30 RETURN count(r)"
        ))
        .unwrap();
    assert_eq!(range_eq.rows, vec![vec![Value::Int(1)]]);

    let range_gte = conn
        .query(&format!(
            "MATCH ()-[r:{idx_rel}]->() WHERE r.num_idx >= 30 RETURN count(r)"
        ))
        .unwrap();
    assert_eq!(range_gte.rows, vec![vec![Value::Int(3)]]);

    let text_contains = conn
        .query(&format!(
            "MATCH ()-[r:{idx_rel}]->() WHERE r.text_idx CONTAINS 'query' RETURN count(r)"
        ))
        .unwrap();
    assert_eq!(text_contains.rows, vec![vec![Value::Int(3)]]);

    let agg_res = conn
        .query(&format!(
            "MATCH ()-[r:{idx_rel}]->() RETURN sum(r.num_idx), count(r)"
        ))
        .unwrap();
    // 10 + 20 + 30 + 40 + 50 = 150
    assert_eq!(agg_res.rows, vec![vec![Value::Int(150), Value::Int(5)]]);

    let order_res = conn
        .query(&format!(
            "MATCH ()-[r:{idx_rel}]->() RETURN r.num_idx ORDER BY r.num_idx DESC"
        ))
        .unwrap();
    assert_eq!(
        order_res.rows,
        vec![
            vec![Value::Int(50)],
            vec![Value::Int(40)],
            vec![Value::Int(30)],
            vec![Value::Int(20)],
            vec![Value::Int(10)]
        ]
    );
}

#[test]
fn property_roundtrip_perturbation_nodes_and_rels_across_wal_and_checkpoint() {
    let seed = read_seed();
    let _seed_guard = SeedOnPanic(seed);
    eprintln!("RELATE_PERTURB_SEED=0x{seed:016x}");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();

    let mut rng = Rng(seed);

    // Randomize node labels and relationship types per run from the seed
    let label_salt = rng.next_u64() & 0xFFFF;
    let rel_salt = rng.next_u64() & 0xFFFF;
    let label_sets: [String; 4] = [
        "".to_string(),
        format!(":L_{label_salt:04x}_0"),
        format!(":L_{label_salt:04x}_0:L_{label_salt:04x}_1"),
        format!(
            ":L_{label_salt:04x}_0:L_{label_salt:04x}_1:L_{label_salt:04x}_2:L_{label_salt:04x}_3"
        ),
    ];
    let idx_rel_type = format!("REL_IDX_{rel_salt:04x}");

    let mut nodes: Vec<ExpectedEntity> = Vec::new();
    let mut rels: Vec<ExpectedEntity> = Vec::new();

    let mutated_node_id: String;
    let mutated_rel_id: String;
    let null_node_id: String;
    let null_rel_id: String;
    let shrink_node_id: String;
    let shrink_rel_id: String;

    // Stage 1: Create all entities, apply all mutations, and verify in-memory reads.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        let samples = SampleValues::from_conn(&mut conn);

        // Anchor nodes for relationships.
        let anchor_res = conn
            .query("CREATE (a), (b) RETURN elementId(a), elementId(b)")
            .unwrap();
        let anchor_a = anchor_res.rows[0][0].as_string().unwrap().to_string();
        let anchor_b = anchor_res.rows[0][1].as_string().unwrap().to_string();

        // Create `{id, amount, ts}` relationships FIRST.
        for (idx, amount) in [Value::Int(5), Value::Float(12.5)].into_iter().enumerate() {
            let props = BTreeMap::from([
                (
                    "id".to_string(),
                    Value::String(Arc::from(format!("tx-{idx}"))),
                ),
                ("amount".to_string(), amount),
                ("ts".to_string(), Value::Int((idx as i64) + 1)),
            ]);
            let mut params = BTreeMap::new();
            params.insert("a".into(), Value::String(Arc::from(anchor_a.as_str())));
            params.insert("b".into(), Value::String(Arc::from(anchor_b.as_str())));
            rels.push(create_entity(
                &mut conn,
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 CREATE (a)-[r:PAID $props]->(b) RETURN elementId(r)",
                params,
                props,
            ));
        }

        // Create nodes spanning 0..=129 properties and randomized labels.
        for (idx, &count) in PROP_COUNTS.iter().enumerate() {
            let props = build_unique_props(&mut rng, &samples, &format!("nk{idx}"), count);
            let labels = &label_sets[idx % label_sets.len()];
            nodes.push(create_entity(
                &mut conn,
                &format!("CREATE (n{labels} $props) RETURN elementId(n)"),
                BTreeMap::new(),
                props,
            ));
        }

        // Create relationships spanning 0..=129 properties and randomized types.
        for (idx, &count) in PROP_COUNTS.iter().enumerate() {
            let props = build_unique_props(&mut rng, &samples, &format!("rk{idx}"), count);
            let rel_type = format!("REL_{rel_salt:04x}_{}", idx % 5);
            let mut params = BTreeMap::new();
            params.insert("a".into(), Value::String(Arc::from(anchor_a.as_str())));
            params.insert("b".into(), Value::String(Arc::from(anchor_b.as_str())));
            rels.push(create_entity(
                &mut conn,
                &format!(
                    "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                     CREATE (a)-[r:{rel_type} $props]->(b) RETURN elementId(r)"
                ),
                params,
                props,
            ));
        }

        // Dedicated polymorphic key entities (same property key carrying diverse value types):
        let poly_vals = [
            Value::Int(1001),
            Value::String(Arc::from("poly_string")),
            Value::Float(42.125),
            Value::List(Arc::new(vec![Value::Int(1), Value::Int(2), Value::Int(3)])),
        ];
        for (i, pv) in poly_vals.into_iter().enumerate() {
            let n_props = BTreeMap::from([
                ("poly_key".to_string(), pv.clone()),
                (format!("other_pk_{i}"), Value::Int(i as i64)),
            ]);
            nodes.push(create_entity(
                &mut conn,
                "CREATE (n:PolyNode $props) RETURN elementId(n)",
                BTreeMap::new(),
                n_props,
            ));

            let r_props = BTreeMap::from([
                ("poly_key".to_string(), pv),
                (format!("other_r_pk_{i}"), Value::Int(i as i64)),
            ]);
            let mut r_params = BTreeMap::new();
            r_params.insert("a".into(), Value::String(Arc::from(anchor_a.as_str())));
            r_params.insert("b".into(), Value::String(Arc::from(anchor_b.as_str())));
            rels.push(create_entity(
                &mut conn,
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 CREATE (a)-[r:POLY_REL $props]->(b) RETURN elementId(r)",
                r_params,
                r_props,
            ));
        }

        fn set_typed_sequence(conn: &mut Connection, eid: &str, kind: EntityKind) {
            let pattern = kind.pattern();
            for v in [
                Value::String(Arc::from("converted string")),
                Value::Float(99.5),
                Value::Bool(true),
                Value::List(Arc::new(vec![
                    Value::Int(10),
                    Value::Int(20),
                    Value::Int(30),
                ])),
            ] {
                let mut params = BTreeMap::new();
                params.insert("id".into(), Value::String(Arc::from(eid)));
                params.insert("v".into(), v);
                conn.query_with_params(
                    &format!("MATCH {pattern} WHERE elementId(e) = $id SET e.typed_key = $v"),
                    params,
                )
                .unwrap();
            }
        }

        // 1. Overwrite an existing key with different types:
        // Int -> String -> Float -> Bool -> List
        let n_mut = conn
            .query("CREATE (n {typed_key: 10}) RETURN elementId(n)")
            .unwrap();
        mutated_node_id = n_mut.rows[0][0].as_string().unwrap().to_string();
        set_typed_sequence(&mut conn, &mutated_node_id, EntityKind::Node);

        let r_mut = conn
            .query("CREATE ()-[r:MUT_REL {typed_key: 10}]->() RETURN elementId(r)")
            .unwrap();
        mutated_rel_id = r_mut.rows[0][0].as_string().unwrap().to_string();
        set_typed_sequence(&mut conn, &mutated_rel_id, EntityKind::Rel);

        // 2. Setting a key to null (SET e.k = null):
        let n_null = conn
            .query(
                "CREATE (n {null_target: 'to be removed', kept_prop: 'stay'}) RETURN elementId(n)",
            )
            .unwrap();
        null_node_id = n_null.rows[0][0].as_string().unwrap().to_string();
        conn.query_with_params(
            "MATCH (n) WHERE elementId(n) = $id SET n.null_target = null",
            BTreeMap::from([("id".into(), Value::String(Arc::from(null_node_id.as_str())))]),
        )
        .unwrap();

        let r_null = conn
            .query(
                "CREATE ()-[r:NULL_REL {null_target: 'to be removed', kept_prop: 'stay'}]->() \
                 RETURN elementId(r)",
            )
            .unwrap();
        null_rel_id = r_null.rows[0][0].as_string().unwrap().to_string();
        conn.query_with_params(
            "MATCH ()-[r]->() WHERE elementId(r) = $id SET r.null_target = null",
            BTreeMap::from([("id".into(), Value::String(Arc::from(null_rel_id.as_str())))]),
        )
        .unwrap();

        // 3. SET e.k = $v, SET e += $map, SET e = $map with fresh uninterned property names:
        for (kind, target_id) in [
            (EntityKind::Node, &mutated_node_id),
            (EntityKind::Rel, &mutated_rel_id),
        ] {
            let pattern = kind.pattern();
            let eid_param =
                BTreeMap::from([("id".into(), Value::String(Arc::from(target_id.as_str())))]);
            let mut params = eid_param.clone();
            params.insert("val".into(), Value::String(Arc::from("fresh_single")));
            conn.query_with_params(
                &format!(
                    "MATCH {pattern} WHERE elementId(e) = $id SET e.fresh_uninterned_k = $val"
                ),
                params,
            )
            .unwrap();

            // Verify SET e.k = $v immediately:
            let chk_set_k = conn
                .query_with_params(
                    &format!(
                        "MATCH {pattern} WHERE elementId(e) = $id RETURN e.fresh_uninterned_k"
                    ),
                    eid_param.clone(),
                )
                .unwrap();
            assert_eq!(
                chk_set_k.rows[0][0],
                Value::String(Arc::from("fresh_single"))
            );

            let add_map = BTreeMap::from([
                ("fresh_add_1".into(), Value::Int(777)),
                ("fresh_add_2".into(), Value::Float(888.5)),
            ]);
            let mut add_params = eid_param.clone();
            add_params.insert("m".into(), Value::Map(Arc::new(ValueMap::from(add_map))));
            conn.query_with_params(
                &format!("MATCH {pattern} WHERE elementId(e) = $id SET e += $m"),
                add_params,
            )
            .unwrap();

            // Verify SET e += $map immediately (retains previous property + adds map):
            let chk_add_map = conn
                .query_with_params(
                    &format!("MATCH {pattern} WHERE elementId(e) = $id RETURN e.fresh_uninterned_k, e.fresh_add_1, e.fresh_add_2"),
                    eid_param.clone(),
                )
                .unwrap();
            assert_eq!(
                chk_add_map.rows[0],
                vec![
                    Value::String(Arc::from("fresh_single")),
                    Value::Int(777),
                    Value::Float(888.5)
                ]
            );

            // Re-set with SET e = $map (replaces all properties with map)
            let rep_map = BTreeMap::from([(
                "typed_key".into(),
                Value::List(Arc::new(vec![
                    Value::Int(10),
                    Value::Int(20),
                    Value::Int(30),
                ])),
            )]);
            let mut rep_params = eid_param.clone();
            rep_params.insert("m".into(), Value::Map(Arc::new(ValueMap::from(rep_map))));
            conn.query_with_params(
                &format!("MATCH {pattern} WHERE elementId(e) = $id SET e = $m"),
                rep_params,
            )
            .unwrap();

            // Verify SET e = $map immediately (previous properties replaced, only typed_key remains):
            let chk_rep = conn
                .query_with_params(
                    &format!("MATCH {pattern} WHERE elementId(e) = $id RETURN e.fresh_uninterned_k IS NULL, e.typed_key, size(keys(e))"),
                    eid_param,
                )
                .unwrap();
            assert_eq!(chk_rep.rows[0][0], Value::Bool(true));
            assert_eq!(
                chk_rep.rows[0][1],
                Value::List(Arc::new(vec![
                    Value::Int(10),
                    Value::Int(20),
                    Value::Int(30)
                ]))
            );
            assert_eq!(chk_rep.rows[0][2], Value::Int(1));
        }

        struct ShrinkStep<'a> {
            remove_clause: &'a str,
            removed_sample_key: &'a str,
            remaining_key: Option<&'a str>,
            remaining_val: Option<Value>,
            expected_len: i64,
        }

        fn shrink_boundary(
            conn: &mut Connection,
            eid: &str,
            kind: EntityKind,
            step: &ShrinkStep<'_>,
        ) {
            let pattern = kind.pattern();
            conn.query_with_params(
                &format!(
                    "MATCH {pattern} WHERE elementId(e) = $id REMOVE {}",
                    step.remove_clause
                ),
                BTreeMap::from([("id".into(), Value::String(Arc::from(eid)))]),
            )
            .unwrap();
            let query_str = if let Some(rk) = step.remaining_key {
                format!(
                    "MATCH {pattern} WHERE elementId(e) = $id \
                     RETURN e.`{}` IS NULL, e.`{rk}`, size(keys(e))",
                    step.removed_sample_key
                )
            } else {
                format!(
                    "MATCH {pattern} WHERE elementId(e) = $id \
                     RETURN e.`{}` IS NULL, properties(e), size(keys(e))",
                    step.removed_sample_key
                )
            };
            let check = conn
                .query_with_params(
                    &query_str,
                    BTreeMap::from([("id".into(), Value::String(Arc::from(eid)))]),
                )
                .unwrap();
            assert_eq!(check.rows[0][0], Value::Bool(true));
            if let Some(ref rv) = step.remaining_val {
                assert_eq!(&check.rows[0][1], rv);
            }
            assert_eq!(check.rows[0][2], Value::Int(step.expected_len));
        }

        let mut shrink_props = BTreeMap::new();
        for i in 0..129 {
            shrink_props.insert(format!("sk_{i}"), Value::Int(i as i64));
        }
        let s_n = create_entity(
            &mut conn,
            "CREATE (n $props) RETURN elementId(n)",
            BTreeMap::new(),
            shrink_props.clone(),
        );
        shrink_node_id = s_n.eid;

        let mut s_rel_params = BTreeMap::new();
        s_rel_params.insert("a".into(), Value::String(Arc::from(anchor_a.as_str())));
        s_rel_params.insert("b".into(), Value::String(Arc::from(anchor_b.as_str())));
        let s_r = create_entity(
            &mut conn,
            "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
             CREATE (a)-[r:SHRINK_REL $props]->(b) RETURN elementId(r)",
            s_rel_params,
            shrink_props,
        );
        shrink_rel_id = s_r.eid;

        // Shrink boundaries 129 -> 64 -> 31 -> 3 -> 0:
        let rem_64_128 = (64..129)
            .map(|i| format!("e.sk_{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let rem_31_63 = (31..64)
            .map(|i| format!("e.sk_{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let rem_3_30 = (3..31)
            .map(|i| format!("e.sk_{i}"))
            .collect::<Vec<_>>()
            .join(", ");

        let steps = [
            ShrinkStep {
                remove_clause: &rem_64_128,
                removed_sample_key: "sk_64",
                remaining_key: Some("sk_63"),
                remaining_val: Some(Value::Int(63)),
                expected_len: 64,
            },
            ShrinkStep {
                remove_clause: &rem_31_63,
                removed_sample_key: "sk_31",
                remaining_key: Some("sk_30"),
                remaining_val: Some(Value::Int(30)),
                expected_len: 31,
            },
            ShrinkStep {
                remove_clause: &rem_3_30,
                removed_sample_key: "sk_3",
                remaining_key: Some("sk_2"),
                remaining_val: Some(Value::Int(2)),
                expected_len: 3,
            },
            ShrinkStep {
                remove_clause: "e.sk_0, e.sk_1, e.sk_2",
                removed_sample_key: "sk_0",
                remaining_key: None,
                remaining_val: None,
                expected_len: 0,
            },
        ];

        for (kind, eid) in [
            (EntityKind::Node, &shrink_node_id),
            (EntityKind::Rel, &shrink_rel_id),
        ] {
            for step in &steps {
                shrink_boundary(&mut conn, eid, kind, step);
            }
        }

        // 5. Relationship RANGE index, TEXT index, UNIQUE constraint, EXISTENCE constraint:
        conn.query(&format!(
            "CREATE RANGE INDEX r_range_idx IF NOT EXISTS FOR ()-[r:{idx_rel_type}]-() ON (r.num_idx)"
        ))
        .unwrap();
        conn.query(&format!(
            "CREATE TEXT INDEX r_text_idx IF NOT EXISTS FOR ()-[r:{idx_rel_type}]-() ON (r.text_idx)"
        ))
        .unwrap();
        conn.query(&format!(
            "CREATE CONSTRAINT r_uniq_c IF NOT EXISTS FOR ()-[r:{idx_rel_type}]-() REQUIRE r.uniq_idx IS UNIQUE"
        ))
        .unwrap();
        conn.query(&format!(
            "CREATE CONSTRAINT r_exist_c IF NOT EXISTS FOR ()-[r:{idx_rel_type}]-() REQUIRE r.exist_idx IS NOT NULL"
        ))
        .unwrap();

        for i in 1..=5 {
            let text_val = if i % 2 == 1 {
                format!("query sample text {i}")
            } else {
                format!("other content {i}")
            };
            let mut params = BTreeMap::new();
            params.insert("a".into(), Value::String(Arc::from(anchor_a.as_str())));
            params.insert("b".into(), Value::String(Arc::from(anchor_b.as_str())));
            params.insert("num".into(), Value::Int((i * 10) as i64));
            params.insert("text".into(), Value::String(Arc::from(text_val)));
            params.insert("uniq".into(), Value::String(Arc::from(format!("u_{i}"))));
            params.insert("exist".into(), Value::Int(i as i64));
            conn.query_with_params(
                &format!(
                    "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                     CREATE (a)-[r:{idx_rel_type} {{num_idx: $num, text_idx: $text, uniq_idx: $uniq, exist_idx: $exist}}]->(b)"
                ),
                params,
            )
            .unwrap();
        }

        // Verify duplicate constraint rejection:
        let dup_attempt = conn.query_with_params(
            &format!(
                "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b \
                 CREATE (a)-[r:{idx_rel_type} {{num_idx: 999, text_idx: 'dup', uniq_idx: 'u_1', exist_idx: 1}}]->(b)"
            ),
            BTreeMap::from([
                ("a".into(), Value::String(Arc::from(anchor_a.as_str()))),
                ("b".into(), Value::String(Arc::from(anchor_b.as_str()))),
            ]),
        );
        assert!(
            dup_attempt.is_err(),
            "duplicate unique constraint must be rejected"
        );

        let targets = MutatedEntities {
            idx_rel_type: &idx_rel_type,
            mutated_node_id: &mutated_node_id,
            mutated_rel_id: &mutated_rel_id,
            null_node_id: &null_node_id,
            null_rel_id: &null_rel_id,
            shrink_node_id: &shrink_node_id,
            shrink_rel_id: &shrink_rel_id,
        };

        // Verify in-memory reads across all entities
        verify_all(&mut conn, &nodes, &rels, &targets);

        // Second connection check on the open database
        let mut conn2 = db.connect().unwrap();
        verify_all(&mut conn2, &nodes, &rels, &targets);
    }

    let targets = MutatedEntities {
        idx_rel_type: &idx_rel_type,
        mutated_node_id: &mutated_node_id,
        mutated_rel_id: &mutated_rel_id,
        null_node_id: &null_node_id,
        null_rel_id: &null_rel_id,
        shrink_node_id: &shrink_node_id,
        shrink_rel_id: &shrink_rel_id,
    };

    // Stage 2: Reopen from WAL only, verify every entity, then checkpoint.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        verify_all(&mut conn, &nodes, &rels, &targets);

        // Second connection on WAL reopen
        let mut conn2 = db.connect().unwrap();
        verify_all(&mut conn2, &nodes, &rels, &targets);

        let cp = conn.query("CALL db.checkpoint()").unwrap();
        assert_eq!(cp.rows[0][0], Value::Bool(true));
    }

    // Stage 3: Reopen from checkpoint on disk and verify every entity again.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        verify_all(&mut conn, &nodes, &rels, &targets);
    }

    // Stage 4: Read-only open (Database::open_read_only(&path)) and verify all entities.
    {
        let ro_db = Database::open_read_only(&path).unwrap();
        let mut ro_conn = ro_db.connect().unwrap();
        verify_all(&mut ro_conn, &nodes, &rels, &targets);
    }
}
