//! Schema perturbation gate: a seeded generator of data schemas, written
//! through every write path and read back through every read path, with
//! the generator's own expected map as the oracle.
//!
//! One seed makes one schema. It places entities on nodes only,
//! relationships only, or both; names labels and relationship types from a
//! pool that includes backticked, unicode, keyword-like and case-colliding
//! spellings; gives each entity property names unique to it (so the key
//! interner meets every key fresh) across the compact-record boundaries
//! (0..=129 properties), plus a few keys shared by entities with different
//! value types; and writes each entity by one of CREATE with a map
//! parameter, `SET e.k = v`, `UNWIND` batches, `CALL { } IN TRANSACTIONS`,
//! `MERGE`, or `LOAD CSV`, then edits it by `SET e.k`, `SET e += map`,
//! `SET e = map`, `REMOVE` (shrinking back across the boundaries),
//! set-to-null and `MERGE ... ON MATCH`. Reads: by name, `properties()`,
//! `WHERE`, a range and a text index on a relationship property, `sum` and
//! `ORDER BY`, a second connection, after WAL-only reopen, after checkpoint
//! reopen, and through a read-only open.
//!
//! The seed comes from `RELATE_PERTURB_SEED` (decimal or `0x` hex)
//! and is printed on failure. Unset, the run is three small fixed seeds
//! (`PER_PR_SEEDS`, a few seconds) plus every seed in
//! `schema_perturbation_seeds.txt`. The nightly lane sets a rotating seed
//! (`proptest-nightly.yml`). Seeded-defect proof: with `Payload::Triple`
//! restored from before ADR-1007 the fixed seed must fail
//! (`docs/testing/verification-gates.md`).

use std::collections::BTreeMap;
use std::sync::Arc;

use relate::{Connection, Database, OpenMode, OpenOptions, Value, ValueMap};
use relate_test_support::rng::Rng;

use super::property_roundtrip_perturbation::{
    quote, read_seed, verify_entity, EntityKind, ExpectedEntity, SampleValues, PROP_COUNTS,
};

/// The seed variable of the property round-trip gate, shared with it.
const SEED_ENV: &str = "RELATE_PERTURB_SEED";
/// The fixed per-PR seeds: one per placement (both, nodes only, relationships
/// only), a few seconds in all.
const PER_PR_SEEDS: [u64; 3] = [0x9, 0x4, 0x1];
const CORPUS: &str = include_str!("schema_perturbation_seeds.txt");
/// Label, relationship-type and key-prefix spellings: plain, case-colliding,
/// keyword-like, backticked, spaced, unicode.
const NAMES: [&str; 14] = [
    "Person",
    "PERSON",
    "person",
    "MATCH",
    "return",
    "null",
    "a`b",
    "with space",
    "Ünï_ℓ",
    "名前",
    "x-y",
    "_1",
    "A.B",
    "ǅ",
];
const IX_TYPE: &str = "IXREL";

type Props = BTreeMap<String, Value>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Placement {
    NodesOnly,
    RelsOnly,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Create {
    Map,
    SetEach,
    Unwind,
    CallInTx,
    Merge,
    LoadCsv,
}

#[derive(Clone, Debug)]
enum Edit {
    SetOne(String, Value),
    SetPlus(Props),
    SetReplace(Props),
    Remove(Vec<String>),
    SetNull(String),
    MergeMatch(String, Value),
}

/// One entity to write: its creation props, then its edits.
struct Row {
    props: Props,
    edits: Vec<Edit>,
}

/// One creation statement: one or two entities of one kind and name.
struct Plan {
    kind: EntityKind,
    labels: Vec<String>,
    rel_type: String,
    create: Create,
    rows: Vec<Row>,
}

fn quoted(name: &str) -> String {
    quote(name)
}

fn map_value(props: &Props) -> Value {
    Value::Map(Arc::new(ValueMap::from(props.clone())))
}

fn fresh_props(rng: &mut Rng, samples: &SampleValues, tag: &str, count: usize) -> Props {
    (0..count)
        .map(|j| {
            let prefix = rng.pick(&NAMES);
            let key = format!("{prefix}{tag}_{j}_{:04x}", rng.next_u64() & 0xFFFF);
            let seq = rng.below(11) as usize + j;
            (key, samples.next_value(rng, seq))
        })
        .collect()
}

/// The shapes a relationship fast path once special-cased: the keys `id`,
/// `amount` and `ts` with the types it accepted, then perturbations of it
/// (a wrong type, a missing key, an extra key).
fn hot_props(rng: &mut Rng, which: usize) -> Props {
    let id = |rng: &mut Rng| -> Value {
        if which == 2 {
            Value::Int(rng.below(100) as i64)
        } else {
            Value::String(Arc::from(format!("tx-{}", rng.below(1000))))
        }
    };
    let amount = |rng: &mut Rng| -> Value {
        if which == 1 {
            Value::Float(rng.below(4000) as f64 * 0.25)
        } else {
            Value::Int(rng.below(1000) as i64)
        }
    };
    let mut props = Props::new();
    props.insert("id".into(), id(rng));
    props.insert("amount".into(), amount(rng));
    if which != 3 {
        props.insert("ts".into(), Value::Int(rng.below(1_000_000) as i64));
    }
    if which == 4 {
        props.insert("extra".into(), Value::Bool(true));
    }
    props
}

fn generate_edits(
    rng: &mut Rng,
    samples: &SampleValues,
    tag: &str,
    props: &Props,
    mergeable: bool,
) -> Vec<Edit> {
    let mut current = props.clone();
    let mut edits = Vec::new();
    for step in 0..rng.below(3) {
        let edit = match rng.below(6) {
            0 => {
                let key = match rng.below(3) {
                    0 => ["id", "amount", "ts"][rng.below(3) as usize].to_string(),
                    _ => format!("one{tag}_{step}"),
                };
                let seq = rng.below(11) as usize;
                Edit::SetOne(key, samples.next_value(rng, seq))
            }
            1 => {
                let n = *rng.pick(&PROP_COUNTS);
                Edit::SetPlus(fresh_props(rng, samples, &format!("{tag}p{step}"), n))
            }
            2 => {
                let n = *rng.pick(&PROP_COUNTS);
                let mut m = fresh_props(rng, samples, &format!("{tag}r{step}"), n);
                // Replace keeps one old key sometimes, drops the rest.
                if let Some((k, v)) = current.iter().next().filter(|_| rng.below(2) == 0) {
                    m.insert(k.clone(), v.clone());
                }
                Edit::SetReplace(m)
            }
            3 => {
                let keep = *rng.pick(&PROP_COUNTS);
                let drop: Vec<String> = current.keys().skip(keep).cloned().collect();
                if drop.is_empty() {
                    continue;
                }
                Edit::Remove(drop)
            }
            4 => match current.keys().next() {
                Some(k) => Edit::SetNull(k.clone()),
                None => continue,
            },
            _ => {
                if !mergeable || !current.contains_key("mk") {
                    continue;
                }
                Edit::MergeMatch(
                    format!("om{tag}_{step}"),
                    samples.next_value(rng, step as usize),
                )
            }
        };
        apply_edit(&mut current, &edit);
        edits.push(edit);
    }
    edits
}

/// The oracle: the edit applied to the expected map.
fn apply_edit(props: &mut Props, edit: &Edit) {
    let put = |props: &mut Props, k: &String, v: &Value| {
        if matches!(v, Value::Null) {
            props.remove(k);
        } else {
            props.insert(k.clone(), v.clone());
        }
    };
    match edit {
        Edit::SetOne(k, v) | Edit::MergeMatch(k, v) => put(props, k, v),
        Edit::SetPlus(m) => m.iter().for_each(|(k, v)| put(props, k, v)),
        Edit::SetReplace(m) => {
            props.clear();
            m.iter().for_each(|(k, v)| put(props, k, v));
        }
        Edit::Remove(keys) => keys.iter().for_each(|k| {
            props.remove(k);
        }),
        Edit::SetNull(k) => {
            props.remove(k);
        }
    }
}

fn strings_only(props: &Props) -> Props {
    props
        .keys()
        .enumerate()
        .map(|(i, k)| (k.clone(), Value::String(Arc::from(format!("v{i}")))))
        .collect()
}

/// Spreads neighbouring seeds (a run id and its offsets) over the stream.
fn splitmix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn generate(seed: u64, samples: &SampleValues) -> (Placement, Vec<Plan>) {
    let mut rng = Rng(splitmix(seed).max(1));
    let placement = match rng.below(3) {
        0 => Placement::NodesOnly,
        1 => Placement::RelsOnly,
        _ => Placement::Both,
    };
    // Relationships first: the hot names stay uninterned until they write.
    let kinds: &[EntityKind] = match placement {
        Placement::NodesOnly => &[EntityKind::Node],
        Placement::RelsOnly => &[EntityKind::Rel],
        Placement::Both => &[EntityKind::Rel, EntityKind::Node],
    };
    let mut plans = Vec::new();
    for (ki, &kind) in kinds.iter().enumerate() {
        // The first fourteen of each kind walk PROP_COUNTS in order, so every
        // seed crosses every boundary; the rest are random.
        let hot = if kind == EntityKind::Rel { 5 } else { 0 };
        for i in 0..(hot + PROP_COUNTS.len() + 6) {
            let count = if i < hot {
                0
            } else if i - hot < PROP_COUNTS.len() {
                PROP_COUNTS[i - hot]
            } else {
                *rng.pick(&PROP_COUNTS)
            };
            let create = *rng.pick(&[
                Create::Map,
                Create::SetEach,
                Create::Unwind,
                Create::CallInTx,
                Create::Merge,
                Create::LoadCsv,
            ]);
            // LOAD CSV writes strings and only nodes; MERGE carries a `mk`.
            // A hot shape is written by CREATE with a map (the only path that
            // stored the fast shape) and the first two keep it unedited.
            let create = if i < hot || (kind == EntityKind::Rel && create == Create::LoadCsv) {
                Create::Map
            } else {
                create
            };
            let labels: Vec<String> = if kind == EntityKind::Node {
                (0..rng.below(4))
                    .map(|_| rng.pick(&NAMES).to_string())
                    .collect()
            } else {
                Vec::new()
            };
            let rel_type = rng.pick(&NAMES).to_string();
            let batch = if matches!(create, Create::Unwind | Create::CallInTx) {
                2
            } else {
                1
            };
            let mut rows = Vec::new();
            for b in 0..batch {
                let tag = format!("{ki}x{i}x{b}");
                let mut props = if i < hot {
                    hot_props(&mut rng, i)
                } else {
                    fresh_props(&mut rng, samples, &tag, count)
                };
                if rng.below(3) == 0 {
                    // Shared keys: the same key, a different type per entity.
                    let seq = rng.below(11) as usize;
                    props.insert("shared_a".into(), samples.next_value(&mut rng, seq));
                }
                if create == Create::LoadCsv {
                    props = strings_only(&props);
                }
                if create == Create::Merge && kind == EntityKind::Node {
                    props.insert(
                        "mk".into(),
                        Value::Int((i * 10 + b) as i64 + (ki as i64) * 1000),
                    );
                }
                let mergeable = create == Create::Merge && kind == EntityKind::Node;
                let edits = if i < hot.min(2) {
                    Vec::new()
                } else {
                    generate_edits(&mut rng, samples, &tag, &props, mergeable)
                };
                rows.push(Row { props, edits });
            }
            plans.push(Plan {
                kind,
                labels,
                rel_type,
                create,
                rows,
            });
        }
    }
    (placement, plans)
}

fn labels_clause(labels: &[String]) -> String {
    labels.iter().map(|l| format!(":{}", quoted(l))).collect()
}

fn param(props: &Props) -> BTreeMap<String, Value> {
    BTreeMap::from([("props".to_string(), map_value(props))])
}

fn set_each(var: &str, props: &Props) -> (String, BTreeMap<String, Value>) {
    let mut params = BTreeMap::new();
    let mut parts = Vec::new();
    for (j, (k, v)) in props.iter().enumerate() {
        parts.push(format!("{var}.{} = $p{j}", quoted(k)));
        params.insert(format!("p{j}"), v.clone());
    }
    (parts.join(", "), params)
}

fn id_of(res: &relate::QueryResult, row: usize, col: usize) -> String {
    res.rows[row][col]
        .as_string()
        .expect("an element id")
        .to_string()
}

/// Write one plan's entities; returns their element ids in row order.
fn write_plan(
    conn: &mut Connection,
    plan: &Plan,
    anchors: &(String, String),
    csv: &std::path::Path,
    n: usize,
) -> Vec<String> {
    let anchor = |extra: &str| {
        let mut p = BTreeMap::new();
        p.insert(
            "a".to_string(),
            Value::String(Arc::from(anchors.0.as_str())),
        );
        p.insert(
            "b".to_string(),
            Value::String(Arc::from(anchors.1.as_str())),
        );
        p.extend(param_extra(extra));
        p
    };
    fn param_extra(_: &str) -> BTreeMap<String, Value> {
        BTreeMap::new()
    }
    let m = "MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b";
    let ty = quoted(&plan.rel_type);
    let lab = labels_clause(&plan.labels);
    let mut ids = Vec::new();
    match (plan.create, plan.kind) {
        (Create::Map, EntityKind::Node) => {
            for r in &plan.rows {
                let q = format!("CREATE (e{lab} $props) RETURN elementId(e)");
                ids.push(id_of(
                    &conn.query_with_params(&q, param(&r.props)).unwrap(),
                    0,
                    0,
                ));
            }
        }
        (Create::Map, EntityKind::Rel) => {
            for r in &plan.rows {
                let mut p = anchor("");
                p.extend(param(&r.props));
                let q = format!("{m} CREATE (a)-[e:{ty} $props]->(b) RETURN elementId(e)");
                ids.push(id_of(&conn.query_with_params(&q, p).unwrap(), 0, 0));
            }
        }
        (Create::SetEach, kind) => {
            for r in &plan.rows {
                let (sets, mut p) = set_each("e", &r.props);
                let create = if kind == EntityKind::Node {
                    format!("CREATE (e{lab})")
                } else {
                    p.extend(anchor(""));
                    format!("{m} CREATE (a)-[e:{ty}]->(b)")
                };
                let set = if sets.is_empty() {
                    String::new()
                } else {
                    format!(" SET {sets}")
                };
                let q = format!("{create}{set} RETURN elementId(e)");
                ids.push(id_of(&conn.query_with_params(&q, p).unwrap(), 0, 0));
            }
        }
        (Create::Unwind | Create::CallInTx, kind) => {
            let rows: Vec<Value> = plan
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    map_value(&BTreeMap::from([
                        ("i".to_string(), Value::Int(i as i64)),
                        ("p".to_string(), map_value(&r.props)),
                    ]))
                })
                .collect();
            let mut p = BTreeMap::from([("rows".to_string(), Value::List(Arc::new(rows)))]);
            let (head, create) = if kind == EntityKind::Node {
                (String::new(), format!("CREATE (e{lab}) SET e = row.p"))
            } else {
                p.extend(anchor(""));
                (
                    format!("{m} "),
                    format!("CREATE (a)-[e:{ty}]->(b) SET e = row.p"),
                )
            };
            let q = if plan.create == Create::Unwind {
                format!("{head}UNWIND $rows AS row {create} RETURN row.i AS i, elementId(e) AS id ORDER BY i")
            } else {
                format!(
                    "{head}UNWIND $rows AS row CALL {{ WITH row, a, b {create} RETURN elementId(e) AS id }} \
                     IN TRANSACTIONS OF 1 ROWS RETURN row.i AS i, id ORDER BY i"
                )
            };
            let q = if kind == EntityKind::Node {
                q.replace("WITH row, a, b", "WITH row")
            } else {
                q
            };
            let res = conn.query_with_params(&q, p).unwrap();
            for i in 0..plan.rows.len() {
                ids.push(id_of(&res, i, 1));
            }
        }
        (Create::Merge, EntityKind::Node) => {
            for r in &plan.rows {
                let mk = r.props["mk"].clone();
                let mut rest = r.props.clone();
                rest.remove("mk");
                let mut p = param(&rest);
                p.insert("mk".into(), mk);
                let q = format!(
                    "MERGE (e{lab} {{mk: $mk}}) ON CREATE SET e += $props RETURN elementId(e)"
                );
                ids.push(id_of(&conn.query_with_params(&q, p).unwrap(), 0, 0));
            }
        }
        (Create::Merge, EntityKind::Rel) => {
            for r in &plan.rows {
                // A fresh anchor pair, so the MERGE creates exactly this one.
                let a = conn
                    .query("CREATE (a), (b) RETURN elementId(a), elementId(b)")
                    .unwrap();
                let mut p = BTreeMap::from([
                    ("a".to_string(), Value::String(Arc::from(id_of(&a, 0, 0)))),
                    ("b".to_string(), Value::String(Arc::from(id_of(&a, 0, 1)))),
                ]);
                p.extend(param(&r.props));
                let q = format!(
                    "{m} MERGE (a)-[e:{ty}]->(b) ON CREATE SET e += $props RETURN elementId(e)"
                );
                ids.push(id_of(&conn.query_with_params(&q, p).unwrap(), 0, 0));
            }
        }
        (Create::LoadCsv, _) => {
            for (ri, r) in plan.rows.iter().enumerate() {
                let file = format!("row{n}_{ri}.csv");
                // An empty line is no row: a property-less entity gets a dummy column.
                let mut line: Vec<String> = r
                    .props
                    .values()
                    .map(|v| format!("\"{}\"", v.as_string().expect("csv rows hold strings")))
                    .collect();
                if line.is_empty() {
                    line.push("\"-\"".to_string());
                }
                std::fs::write(csv.join(&file), format!("{}\n", line.join(","))).unwrap();
                let sets: Vec<String> = r
                    .props
                    .keys()
                    .enumerate()
                    .map(|(j, k)| format!("e.{} = row[{j}]", quoted(k)))
                    .collect();
                let set = if sets.is_empty() {
                    String::new()
                } else {
                    format!(" SET {}", sets.join(", "))
                };
                let q = format!(
                    "LOAD CSV FROM '{file}' AS row CREATE (e{lab}){set} RETURN elementId(e)"
                );
                ids.push(id_of(&conn.query(&q).unwrap(), 0, 0));
            }
        }
    }
    ids
}

fn apply_to_store(conn: &mut Connection, plan: &Plan, eid: &str, edit: &Edit, mk: Option<&Value>) {
    let pat = plan.kind.pattern();
    let at = format!("MATCH {pat} WHERE elementId(e) = $eid");
    let mut p = BTreeMap::from([("eid".to_string(), Value::String(Arc::from(eid)))]);
    let q = match edit {
        Edit::SetOne(k, v) => {
            p.insert("v".into(), v.clone());
            format!("{at} SET e.{} = $v", quoted(k))
        }
        Edit::SetPlus(m) => {
            p.insert("m".into(), map_value(m));
            format!("{at} SET e += $m")
        }
        Edit::SetReplace(m) => {
            p.insert("m".into(), map_value(m));
            format!("{at} SET e = $m")
        }
        Edit::Remove(keys) => {
            let items: Vec<String> = keys.iter().map(|k| format!("e.{}", quoted(k))).collect();
            format!("{at} REMOVE {}", items.join(", "))
        }
        Edit::SetNull(k) => format!("{at} SET e.{} = null", quoted(k)),
        Edit::MergeMatch(k, v) => {
            p = BTreeMap::from([
                (
                    "mk".to_string(),
                    mk.expect("a merge row carries mk").clone(),
                ),
                ("v".to_string(), v.clone()),
            ]);
            format!(
                "MERGE (e{} {{mk: $mk}}) ON MATCH SET e.{} = $v",
                labels_clause(&plan.labels),
                quoted(k)
            )
        }
    };
    conn.query_with_params(&q, p).unwrap();
}

struct World {
    nodes: Vec<ExpectedEntity>,
    rels: Vec<ExpectedEntity>,
    /// Labels per node and type per rel, in the same order.
    node_labels: Vec<Vec<String>>,
    rel_types: Vec<String>,
}

fn build(conn: &mut Connection, seed: u64, csv: &std::path::Path) -> World {
    let samples = SampleValues::from_conn(conn);
    let (placement, plans) = generate(seed, &samples);
    if std::env::var_os("RELATE_SCHEMA_PERTURB_SHOW").is_some() {
        eprintln!("seed {seed:#x}: {placement:?}, {} plans", plans.len());
    }
    let anchors = {
        let r = conn
            .query("CREATE (a), (b) RETURN elementId(a), elementId(b)")
            .unwrap();
        (id_of(&r, 0, 0), id_of(&r, 0, 1))
    };
    let mut world = World {
        nodes: vec![],
        rels: vec![],
        node_labels: vec![],
        rel_types: vec![],
    };
    for (n, plan) in plans.iter().enumerate() {
        let ids = write_plan(conn, plan, &anchors, csv, n);
        for (row, eid) in plan.rows.iter().zip(ids) {
            let mut props = row.props.clone();
            let mk = props.get("mk").cloned();
            for edit in &row.edits {
                apply_to_store(conn, plan, &eid, edit, mk.as_ref());
                apply_edit(&mut props, edit);
            }
            let entity = ExpectedEntity { eid, props };
            // Read it back before any later write can intern a key it uses:
            // a name the interner has not met yet is a distinct read path.
            verify_entity(conn, plan.kind, &entity);
            if plan.kind == EntityKind::Node {
                world.nodes.push(entity);
                world.node_labels.push(plan.labels.clone());
            } else {
                world.rels.push(entity);
                world.rel_types.push(plan.rel_type.clone());
            }
        }
    }
    // Indexed relationship properties: Int `ix` and String `tx`.
    if placement != Placement::NodesOnly {
        for i in 0..5i64 {
            let props: Props = BTreeMap::from([
                ("ix".to_string(), Value::Int(i * 7 - 9)),
                (
                    "tx".to_string(),
                    Value::String(Arc::from(format!("t{}", i % 3))),
                ),
            ]);
            let mut p = BTreeMap::from([
                (
                    "a".to_string(),
                    Value::String(Arc::from(anchors.0.as_str())),
                ),
                (
                    "b".to_string(),
                    Value::String(Arc::from(anchors.1.as_str())),
                ),
            ]);
            p.extend(param(&props));
            let q = format!("MATCH (a), (b) WHERE elementId(a) = $a AND elementId(b) = $b CREATE (a)-[e:{IX_TYPE} $props]->(b) RETURN elementId(e)");
            let eid = id_of(&conn.query_with_params(&q, p).unwrap(), 0, 0);
            world.rels.push(ExpectedEntity { eid, props });
            world.rel_types.push(IX_TYPE.to_string());
        }
        conn.query(&format!(
            "CREATE RANGE INDEX ix_range FOR ()-[r:{IX_TYPE}]-() ON (r.ix)"
        ))
        .unwrap();
        conn.query(&format!(
            "CREATE TEXT INDEX ix_text FOR ()-[r:{IX_TYPE}]-() ON (r.tx)"
        ))
        .unwrap();
    }
    world
}

fn verify_world(conn: &mut Connection, world: &World, seed: u64) {
    for (n, labels) in world.nodes.iter().zip(&world.node_labels) {
        verify_entity(conn, EntityKind::Node, n);
        let mut p = BTreeMap::from([("eid".to_string(), Value::String(Arc::from(n.eid.as_str())))]);
        let res = conn
            .query_with_params(
                "MATCH (e) WHERE elementId(e) = $eid RETURN labels(e)",
                p.clone(),
            )
            .unwrap();
        let mut got: Vec<String> = match &res.rows[0][0] {
            Value::List(l) => l
                .iter()
                .map(|v| v.as_string().unwrap().to_string())
                .collect(),
            other => panic!("labels(e) is not a list: {other:?}"),
        };
        let mut want = labels.clone();
        got.sort();
        want.sort();
        want.dedup();
        assert_eq!(got, want, "labels of {} (seed {seed:#x})", n.eid);
        // By label name: a node is found through each of its labels.
        for l in &want {
            p.insert("x".into(), Value::Null);
            let q = format!(
                "MATCH (e:{}) WHERE elementId(e) = $eid RETURN count(e)",
                quoted(l)
            );
            p.remove("x");
            let r = conn.query_with_params(&q, p.clone()).unwrap();
            assert_eq!(
                r.rows,
                vec![vec![Value::Int(1)]],
                "label `{l}` lookup of {} (seed {seed:#x})",
                n.eid
            );
        }
    }
    for (r, ty) in world.rels.iter().zip(&world.rel_types) {
        verify_entity(conn, EntityKind::Rel, r);
        let p = BTreeMap::from([("eid".to_string(), Value::String(Arc::from(r.eid.as_str())))]);
        let q = format!(
            "MATCH ()-[e:{}]->() WHERE elementId(e) = $eid RETURN count(e)",
            quoted(ty)
        );
        let res = conn.query_with_params(&q, p).unwrap();
        assert_eq!(
            res.rows,
            vec![vec![Value::Int(1)]],
            "type `{ty}` lookup of {} (seed {seed:#x})",
            r.eid
        );
    }
    // Index-backed reads over the indexed relationships.
    let ixs: Vec<(i64, String)> = world
        .rels
        .iter()
        .zip(&world.rel_types)
        .filter(|(_, t)| t.as_str() == IX_TYPE)
        .map(|(r, _)| {
            (
                match &r.props["ix"] {
                    Value::Int(i) => *i,
                    v => panic!("{v:?}"),
                },
                r.props["tx"].as_string().unwrap().to_string(),
            )
        })
        .collect();
    if !ixs.is_empty() {
        let lo = -1i64;
        let want: Vec<i64> = ixs.iter().map(|(i, _)| *i).filter(|i| *i >= lo).collect();
        let r = conn
            .query_with_params(
                &format!("MATCH ()-[r:{IX_TYPE}]->() WHERE r.ix >= $lo RETURN count(r), sum(r.ix)"),
                BTreeMap::from([("lo".to_string(), Value::Int(lo))]),
            )
            .unwrap();
        assert_eq!(
            r.rows,
            vec![vec![
                Value::Int(want.len() as i64),
                Value::Int(want.iter().sum())
            ]],
            "range index (seed {seed:#x})"
        );
        let r = conn
            .query(&format!(
                "MATCH ()-[r:{IX_TYPE}]->() RETURN r.ix ORDER BY r.ix"
            ))
            .unwrap();
        let mut sorted: Vec<i64> = ixs.iter().map(|(i, _)| *i).collect();
        sorted.sort();
        assert_eq!(
            r.rows,
            sorted
                .iter()
                .map(|i| vec![Value::Int(*i)])
                .collect::<Vec<_>>(),
            "ORDER BY (seed {seed:#x})"
        );
        let r = conn
            .query(&format!(
                "MATCH ()-[r:{IX_TYPE}]->() WHERE r.tx CONTAINS 't1' RETURN count(r)"
            ))
            .unwrap();
        let n1 = ixs.iter().filter(|(_, t)| t.contains("t1")).count() as i64;
        assert_eq!(
            r.rows,
            vec![vec![Value::Int(n1)]],
            "text index (seed {seed:#x})"
        );
    }
}

/// Prints the seed when the run panics, so the failure replays.
struct SeedOnFailure(u64);

impl Drop for SeedOnFailure {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "schema perturbation FAILED for seed {s:#x}: replay with {SEED_ENV}={s:#x}; \
                 add it to schema_perturbation_seeds.txt once fixed",
                s = self.0
            );
        }
    }
}

fn run_seed(seed: u64) {
    let _guard = SeedOnFailure(seed);
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("csv");
    std::fs::create_dir(&csv).unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();
    let opts = || OpenOptions {
        load_csv_dir: Some(csv.clone()),
        mode: OpenMode::Writable,
        ..OpenOptions::default()
    };

    let world = {
        let db = Database::open_with(&path, opts()).unwrap();
        let mut conn = db.connect().unwrap();
        let world = build(&mut conn, seed, &csv);
        verify_world(&mut conn, &world, seed);
        // A second connection reads the same store.
        let mut other = db.connect().unwrap();
        verify_world(&mut other, &world, seed);
        world
    };
    // WAL-only reopen, then checkpoint.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        verify_world(&mut conn, &world, seed);
        assert_eq!(
            conn.query("CALL db.checkpoint()").unwrap().rows[0][0],
            Value::Bool(true)
        );
    }
    // Checkpoint reopen, writable and read-only.
    {
        let db = Database::open(&path).unwrap();
        verify_world(&mut db.connect().unwrap(), &world, seed);
    }
    {
        let db = Database::open_read_only(&path).unwrap();
        verify_world(&mut db.connect().unwrap(), &world, seed);
    }
}

fn parse_seed(text: &str) -> u64 {
    let t = text.trim();
    match t.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => t.parse(),
    }
    .unwrap_or_else(|_| panic!("not a seed: {t:?}"))
}

fn corpus_seeds() -> Vec<u64> {
    CORPUS
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(parse_seed)
        .collect()
}

#[test]
fn schema_perturbation_fixed_seed_and_corpus_round_trip_every_write_path() {
    let mut seeds = corpus_seeds();
    match std::env::var(SEED_ENV) {
        Ok(_) => seeds.push(read_seed()),
        Err(_) => seeds.extend(PER_PR_SEEDS),
    }
    for seed in seeds {
        run_seed(seed);
    }
}
