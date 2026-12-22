//! Exact logical-memory pins for the shared shape generator (ADR-0042).
//! These integers move only when the live-graph formula changes.

use relate::Database;
use relate_datasets::shapes::{
    census, statements, GraphShape, IndexCounts, ShapeScale, DEFAULT_NODE_ATTRIBUTES,
};

/// Measured `Database::memory_usage` for [`ShapeScale::Small`] at one attribute
/// and no indexes.
// Every pin is 129 bytes smaller: ADR-0229 dropped the
// always-allocated empty `system_ontologies` graph.
// Property slots use `size_of::<Value>()`. `Node`, `Relationship`, and
// `Path` live behind `Arc`, so that slot is 32 bytes smaller than when
// those payloads were inline in the enum.
// ADR-0904: `Value` boxes its `Temporal` and `Point` variants and is 32
// bytes, not 48, so every property slot is 16 bytes smaller: flat -16,000
// (1,000 nodes), ring and fanout -32,384 (1,000 nodes and 1,000 relationship
// records over a 1,024-slot id vector), dense ring -145,440 and mid-degree
// -1,490,688 (the relationship record is 16 bytes smaller over each
// reserved slot).
// The stub label cache is charged once per distinct label-id list.
// The rel-bearing shapes' bytes include the (label, rel-type) degree
// histograms' accounting term (+288 at Small scale, LABS-351) and the
// (start-label, rel-type, end-label) pair counts' term (+132 at Small
// scale, LABS-370) — the entries each shape's label triples create,
// charged to used_bytes with the rest of the retained structure.
// LABS-370 v1 follow-up: every pin with a node population is +124 per
// distinct node label — the exact label-count map's LABEL_COUNT_ENTRY_BYTES
// entries (Flat/Ring/DenseRing one label, Fanout two).
// ADR-0529: a never-updated node or relationship is an inline slot, not a
// one-version list — 32 bytes less per node, 24 less per relationship.
// ADR-0532: those slots sit in an id vector. The hash-map slot is gone and
// the array reserves the next power of two, so flat (1,000 nodes, no
// relationships) drops another 22,080. Relationship shapes also drop the
// relationship and adjacency map slots.
// ADR-0599: the adjacency floor's 16-byte hop and the sealed tier's
// exact-size pricing move the rel-bearing shapes down — ring -16,000,
// fanout -16,160, dense ring -128,000, mid-degree -1,796,096; the
// relationship-free shapes are untouched.
// ADR-0589: each distinct label set adds one entry to the label-set map
// (148 bytes for a one-label set): flat and ring carry one set, fanout two.
// ADR-0617: the dense span arrays reserve the smaller of the 1.5 ladder
// and the doubling. The Small shapes' 1,000-span arrays sit on the
// doubling's own rung (1,024), so their pins stand; dense ring's
// relationship span (8,008) passes the ladder's 8,090 rung below the
// doubling's 8,192, so it drops 14,688.
// ADR-0900: a live node stores a 4-byte label-set id instead of a label Vec
// (24-byte header + 8-byte heap leave the node account, -24,148 on flat); the
// label-set table's seeded empty set and its interner charge add 176 to base.
// ADR-0909: a node's properties are one packed, key-sorted byte record, not
// a vector of keys and `Value` slots, so every shape with 1,000 nodes is
// 65,640 bytes smaller than under ADR-0900 alone (flat, ring, fanout, dense
// ring and mid-degree alike); the relationship-free base is untouched.
const BASE: u64 = 434;
// REL8-280: every delta chunk's header carries the 8-byte stability
// baseline, so each unsealed (node, type, direction) chunk charges 40 B —
// ring and dense ring +16,000 (2,000 out+in chunks), fanout +8,000.
// REL8-2251: each (label, rel-type) histogram entry now carries both out
// and in histograms, max degrees, and exact 2nd moments (HISTOGRAM_ENTRY_BYTES
// 288 -> 504, +216 per entry) and incoming endpoints mint their own
// (end-label, rel-type) entry — ring, dense ring, and mid-degree +216 (1 entry
// each), fanout +720 (2 entries × 504 vs 1 × 288).
// ADR-1007: `LiveRel` drops `Payload::Triple` and redundant `type_name: Arc<str>`,
// shrinking each MVCC relationship slot from 128 B to 56 B (-72 B/slot):
// ring and fanout -73,728 (1,024 slots), dense ring -582,480 (8,090 slots),
// mid-degree -6,636,096 (92,168 slots). Relationship-free shapes are untouched.
const RING: u64 = 380_100;
const FANOUT: u64 = 316_762;
const FLAT: u64 = 116_900;
const DENSE_RING: u64 = 1_312_806;
/// One label set like ring and dense ring (ADR-0589's +148), one node
/// label count entry, and the same per-relationship terms as dense ring
/// at 91,552 relationships — the straddling ladder's smaller group
/// (1,456 hops over 16 nodes, average 91, REL8-280). The adjacency is
/// the dominant term: 91 average hops on both endpoints of every node.
const MID_DEGREE: u64 = 12_954_294;
/// Flat, one attribute, one range index on `id`. `1,000 × 62` on top of [`FLAT`].
const FLAT_RANGE: u64 = 178_900;
/// Flat, one attribute, plus one text, one point, and one range index.
/// The text term is 14 width-3 postings on `abcdefghijklmnop` (ADR-0207).
/// The index term is unchanged by the id vector, so this is the previous
/// pin minus flat's 22,080. ADR-0904 moves it a further -24,000: three
/// property slots are 48,000 smaller, the boxed point payload adds 24,000.
/// ADR-0929 moves it a further -36,000: a 3-property node (id, text, point)
/// is built exact at 108 B instead of 144 B (one dead slot of 36 B on the
/// power-of-two ladder), 1,000 nodes. The 2-property range-only shape sits
/// on the ladder already, so [`FLAT_RANGE`] is unchanged.
/// ADR-0909 moves it a further -169,640: the 3-property node is one record,
/// not a vector of 3 keys and 3 slots (-104,000 beyond the -65,640 every
/// 1,000-node shape drops), and the same drop takes [`FLAT_RANGE`] to
/// 178,900.
const FLAT_INDEXED: u64 = 435_034;

fn apply(
    db: &Database,
    shape: GraphShape,
    scale: ShapeScale,
    indexes: IndexCounts,
    attributes: u32,
) {
    let mut conn = db.connect().unwrap();
    for statement in statements(shape, scale, indexes, attributes).unwrap() {
        conn.query(&statement)
            .unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
}

fn measure(db: &Database, shape: GraphShape, indexes: IndexCounts, attributes: u32) -> u64 {
    let expected = census(shape, ShapeScale::Small, indexes, attributes).unwrap();
    let mut conn = db.connect().unwrap();
    // The pins include the stub label cache (charged once per distinct
    // label-id list, on a node's first materialization), so the measure
    // materializes every node once — explicitly, never as a side effect
    // of the count: `count(n)` answers from the count store (LABS-851)
    // without touching a node, and a replayed graph has materialized
    // nothing until a read does.
    let warmed = scalar(&mut conn, "MATCH (n) RETURN count(labels(n)) AS n");
    assert_eq!(warmed, expected.nodes as i64, "{shape:?} warmed nodes");
    let nodes = scalar(&mut conn, "MATCH (n) RETURN count(n) AS n");
    let rels = scalar(&mut conn, "MATCH ()-[r]->() RETURN count(r) AS n");
    assert_eq!(nodes, expected.nodes as i64, "{shape:?} nodes");
    assert_eq!(
        rels, expected.relationships as i64,
        "{shape:?} relationships"
    );
    let (used, limit) = db.memory_usage().unwrap();
    assert_eq!(limit, None);
    used
}

fn load(shape: GraphShape) -> u64 {
    load_with(shape, IndexCounts::NONE, DEFAULT_NODE_ATTRIBUTES)
}

fn load_with(shape: GraphShape, indexes: IndexCounts, attributes: u32) -> u64 {
    let db = Database::open(":memory:").unwrap();
    apply(&db, shape, ShapeScale::Small, indexes, attributes);
    measure(&db, shape, indexes, attributes)
}

fn scalar(conn: &mut relate::Connection, cypher: &str) -> i64 {
    let result = conn.query(cypher).unwrap();
    result.rows[0][0].as_int().unwrap()
}

#[test]
fn small_shapes_pin_logical_bytes() {
    let base = load(GraphShape::Base);
    let flat = load(GraphShape::Flat);
    let fanout = load(GraphShape::Fanout);
    let ring = load(GraphShape::Ring);
    let dense = load(GraphShape::DenseRing);
    let mid = load(GraphShape::MidDegree);
    assert_eq!(
        (base, flat, fanout, ring, dense, mid),
        (BASE, FLAT, FANOUT, RING, DENSE_RING, MID_DEGREE),
        "measured base={base} flat={flat} fanout={fanout} ring={ring} dense={dense} mid={mid}"
    );
}

/// A second integer property adds one key id, one tag, one offset entry and
/// a one-byte varint payload to the node's record: 5 bytes a node (ADR-0909).
/// The new key `a1` is interned once.
#[test]
fn a_second_attribute_grows_the_property_vectors() {
    let one = load(GraphShape::Ring);
    let two = load_with(GraphShape::Ring, IndexCounts::NONE, 2);
    assert_eq!(two - one, 5 * 1_000 + 2);
}

/// A range index on `id` adds one posting per node. Text and point add
/// their property and their postings. The combined pin is one of each.
#[test]
fn one_of_each_index_pins_flat_logical_bytes() {
    let range_only = load_with(
        GraphShape::Flat,
        IndexCounts {
            text: 0,
            point: 0,
            range: 1,
        },
        DEFAULT_NODE_ATTRIBUTES,
    );
    assert_eq!(range_only, FLAT_RANGE, "range-only flat={range_only}");
    let indexed = IndexCounts {
        text: 1,
        point: 1,
        range: 1,
    };
    let combined = load_with(GraphShape::Flat, indexed, DEFAULT_NODE_ATTRIBUTES);
    assert_eq!(
        (range_only, combined),
        (FLAT_RANGE, FLAT_INDEXED),
        "range-only={range_only} combined={combined}"
    );
}

// Disk tier (ADR-0251): WAL replay is the behavior under test, and the
// engine appends to the WAL only on a durable VFS — a shared MemoryVfs
// re-open finds nothing to replay — so this test keeps a real directory.
#[test]
fn ring_replay_reports_the_same_logical_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ring");
    let path = path.to_str().unwrap();
    let used = {
        let db = Database::open(path).unwrap();
        apply(
            &db,
            GraphShape::Ring,
            ShapeScale::Small,
            IndexCounts::NONE,
            DEFAULT_NODE_ATTRIBUTES,
        );
        let used = measure(
            &db,
            GraphShape::Ring,
            IndexCounts::NONE,
            DEFAULT_NODE_ATTRIBUTES,
        );
        assert_eq!(used, RING);
        used
    };
    let db = Database::open(path).unwrap();
    assert_eq!(
        measure(
            &db,
            GraphShape::Ring,
            IndexCounts::NONE,
            DEFAULT_NODE_ATTRIBUTES
        ),
        used,
        "replayed file graph"
    );
}
