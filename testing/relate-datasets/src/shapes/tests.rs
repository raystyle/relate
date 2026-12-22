//! The shape generator's tests, split from the shapes themselves at
//! the thousand-line ceiling (the memory_shape/tests.rs pattern).
use super::*;

fn none_small(shape: GraphShape) -> ShapeCensus {
    census(
        shape,
        ShapeScale::Small,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap()
}

#[test]
fn statements_are_stable_and_indexes_apply_to_every_filled_shape() {
    let once = statements(
        GraphShape::Ring,
        ShapeScale::Small,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    let twice = statements(
        GraphShape::Ring,
        ShapeScale::Small,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    assert_eq!(once, twice);
    assert!(once
        .iter()
        .any(|s| s.contains("id: 999") && s.contains("id: 0")));
    assert!(once.iter().all(|s| !s.contains("CREATE TEXT INDEX")));
    assert!(statements(GraphShape::Flat, ShapeScale::Small, IndexCounts::NONE, 0).is_err());
    assert!(statements(
        GraphShape::Flat,
        ShapeScale::Small,
        IndexCounts {
            text: 0,
            point: 0,
            range: 2
        },
        1
    )
    .is_err());

    let indexed = IndexCounts {
        text: 1,
        point: 1,
        range: 1,
    };
    let ring = statements(
        GraphShape::Ring,
        ShapeScale::Small,
        indexed,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    assert!(ring.iter().any(|s| s.contains("CREATE TEXT INDEX Ring_s0")));
    assert!(ring
        .iter()
        .any(|s| s.contains("CREATE POINT INDEX Ring_loc0")));
    assert!(ring
        .iter()
        .any(|s| s.contains("CREATE RANGE INDEX Ring_id")));
    assert!(ring.iter().any(|s| s.contains("s0: 'abcdefghijklmnop'")));
    assert!(statements(
        GraphShape::Base,
        ShapeScale::Small,
        indexed,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap()
    .is_empty());

    let fanout = statements(
        GraphShape::Fanout,
        ShapeScale::Small,
        IndexCounts {
            text: 1,
            point: 0,
            range: 0,
        },
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    assert!(fanout
        .iter()
        .any(|s| s.contains("CREATE TEXT INDEX Hub_s0")));
    assert!(fanout
        .iter()
        .any(|s| s.contains("CREATE TEXT INDEX Leaf_s0")));
    assert_eq!(indexed.token(), "text1+point1+range1");
    assert_eq!(IndexCounts::NONE.token(), "none");
}

#[test]
fn mid_degree_ladder_rungs_bound_and_average_the_seal_floor() {
    // The shape's contract with the sealed-delta tier (REL8-280): the
    // rungs straddle both seal floors — at or above the stability floor
    // (8), at least one at the knee (32) and one below it, all inside the
    // mid-degree band and powers of two so the logical charge is exact.
    let sub_knee = MID_DEGREE_LADDER.iter().any(|d| *d < 32);
    assert!(sub_knee, "the ladder no longer straddles the knee");
    let at_knee = MID_DEGREE_LADDER.contains(&32);
    assert!(at_knee, "the ladder lost its at-the-knee rung");
    for degree in MID_DEGREE_LADDER {
        assert!(degree >= 8, "rung {degree} dips under the stability floor");
        assert!(degree <= 512, "rung {degree} leaves the mid-degree band");
        assert!(
            degree.is_power_of_two(),
            "rung {degree} is not a power of two"
        );
    }
    // The derived facts follow the table: the floor is its minimum, the
    // group its length, the average its sum over its length.
    assert_eq!(MID_DEGREE_FLOOR, *MID_DEGREE_LADDER.iter().min().unwrap());
    assert_eq!(MID_DEGREE_GROUP, MID_DEGREE_LADDER.len() as u32);
    assert_eq!(
        MID_DEGREE_AVG * u64::from(MID_DEGREE_GROUP),
        u64::from(MID_DEGREE_GROUP_HOPS),
        "the average is the group's hops over its nodes, exact"
    );
    // The ladder is periodic, not a head: the same rungs repeat.
    assert_eq!(MID_DEGREE_LADDER[0], 512);
    assert_eq!(MID_DEGREE_LADDER[1], 256);
    assert_eq!(
        MID_DEGREE_LADDER[13], 16,
        "the sub-knee band is represented"
    );
    assert_eq!(
        MID_DEGREE_LADDER[15], 8,
        "the floor rung is the stability minimum"
    );
}

#[test]
fn mid_degree_statements_are_one_per_group_and_generated_from_the_ladder() {
    let once = statements(
        GraphShape::MidDegree,
        ShapeScale::Small,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    let twice = statements(
        GraphShape::MidDegree,
        ShapeScale::Small,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    assert_eq!(once, twice);
    // One create batch for the 1,000 nodes, then one link statement per
    // 16-node ladder group: 62 whole groups plus the 8-node trailing
    // half-group.
    assert_eq!(once.len(), 64, "{:?} statements", once.len());
    assert!(once[0].contains("CREATE (:MidDegree"));
    // The ladder's CASE arms come from the table: the rungs above the
    // floor are named, the floor is the ELSE.
    assert!(once.iter().skip(1).all(|s| s.contains("CASE i % 16")));
    assert!(once[1].contains("WHEN 0 THEN 512 WHEN 1 THEN 256"));
    assert!(once[1].contains("WHEN 12 THEN 16 WHEN 13 THEN 16"));
    assert!(once[1].contains("ELSE 8 END"));
    assert!(
        !once[1].contains("WHEN 14"),
        "the 8-floor rungs are the ELSE"
    );
    // A link statement links against the full pin count.
    assert!(once[1].contains("% 1000"));
    assert!(once.iter().all(|s| !s.contains("CREATE TEXT INDEX")));
}

#[test]
fn mid_degree_census_pins() {
    // The pin's 1,000 nodes are not a whole group count: the trailing
    // 8-node half-group carries the ladder's head (1,280 hops), so the
    // pin census is 91,552 relationships — 62 whole straddling groups
    // (90,272 hops) plus that head — summed from the ladder, never a
    // hand-typed constant.
    assert_eq!(
        none_small(GraphShape::MidDegree),
        ShapeCensus {
            nodes: 1_000,
            relationships: 91_552,
        }
    );
    // Large lands on whole 16-node groups so the average degree of 91
    // is exact: the census solver's own answer at the default target,
    // the same number the loadtest's fill target reads.
    let target = ShapeScale::Large {
        logical_bytes: DEFAULT_LOGICAL_TARGET_BYTES,
    };
    let got = census(
        GraphShape::MidDegree,
        target,
        IndexCounts::NONE,
        DEFAULT_NODE_ATTRIBUTES,
    )
    .unwrap();
    assert_eq!(
        got,
        ShapeCensus {
            nodes: u64::from(MID_DEGREE_LARGE_NODES),
            relationships: u64::from(MID_DEGREE_LARGE_NODES) * MID_DEGREE_AVG,
        }
    );
    assert_eq!(
        got.nodes % u64::from(MID_DEGREE_GROUP),
        0,
        "whole ladder groups only"
    );
    assert_eq!(got.relationships, got.nodes * MID_DEGREE_AVG);
}

/// The unindexed census at the default target, pinned once; every
/// index/attribute bound below compares against these.
const RING_NODES: u64 = 48_771;
const FANOUT_LEAVES_PER_HUB: u64 = 3_422;
const FANOUT_NODES: u64 = 16 + 16 * FANOUT_LEAVES_PER_HUB;
const FLAT_NODES: u64 = 129_056;
const DENSE_RING_NODES: u64 = 5_275;

const TEXT_INDEX: IndexCounts = IndexCounts {
    text: 1,
    point: 0,
    range: 0,
};

/// The unindexed node count at the default target, exhaustive over
/// [`GraphShape`] so a new shape must state its pin or its exemption.
/// `Base` is the one exemption: an empty census takes no text-index bound.
fn default_target_nodes(shape: GraphShape) -> Option<u64> {
    match shape {
        GraphShape::Ring => Some(RING_NODES),
        GraphShape::Fanout => Some(FANOUT_NODES),
        GraphShape::Flat => Some(FLAT_NODES),
        GraphShape::DenseRing => Some(DENSE_RING_NODES),
        GraphShape::MidDegree => Some(u64::from(MID_DEGREE_LARGE_NODES)),
        GraphShape::Base => None,
    }
}

fn target_census(shape: GraphShape, indexes: IndexCounts, attrs: u32) -> ShapeCensus {
    let target = ShapeScale::Large {
        logical_bytes: DEFAULT_LOGICAL_TARGET_BYTES,
    };
    census(shape, target, indexes, attrs).unwrap()
}

fn ring(nodes: u64) -> ShapeCensus {
    ShapeCensus {
        nodes,
        relationships: nodes,
    }
}

#[test]
fn census_matches_the_small_scale_constants() {
    assert_eq!(
        none_small(GraphShape::Base),
        ShapeCensus {
            nodes: 0,
            relationships: 0
        }
    );
    assert_eq!(none_small(GraphShape::Ring), ring(1_000));
    assert_eq!(
        none_small(GraphShape::Fanout),
        ShapeCensus {
            nodes: 1_000,
            relationships: 996
        }
    );
    assert_eq!(none_small(GraphShape::Flat).nodes, 1_000);
    assert_eq!(
        none_small(GraphShape::DenseRing),
        ShapeCensus {
            nodes: 1_000,
            relationships: 8_000
        }
    );
}

#[test]
fn census_matches_the_default_target_pins() {
    let attrs = DEFAULT_NODE_ATTRIBUTES;
    let none = IndexCounts::NONE;
    assert_eq!(
        target_census(GraphShape::Ring, none, attrs),
        ring(RING_NODES)
    );
    assert_eq!(
        target_census(GraphShape::Fanout, none, attrs),
        ShapeCensus {
            nodes: FANOUT_NODES,
            relationships: 16 * FANOUT_LEAVES_PER_HUB
        }
    );
    assert_eq!(
        target_census(GraphShape::Flat, none, attrs),
        ShapeCensus {
            nodes: FLAT_NODES,
            relationships: 0
        }
    );
    assert_eq!(
        target_census(GraphShape::DenseRing, none, attrs),
        ShapeCensus {
            nodes: DENSE_RING_NODES,
            relationships: DENSE_RING_NODES * 20
        }
    );
}

#[test]
fn a_text_index_fits_fewer_nodes_in_the_same_budget() {
    let attrs = DEFAULT_NODE_ATTRIBUTES;
    assert_eq!(
        target_census(GraphShape::Flat, TEXT_INDEX, attrs).nodes,
        15_413
    );
    for shape in ALL {
        if let Some(unindexed) = default_target_nodes(shape) {
            assert!(
                target_census(shape, TEXT_INDEX, attrs).nodes < unindexed,
                "{shape:?}"
            );
        }
    }
}

#[test]
fn census_scales_with_the_budget_and_attributes() {
    let attrs = DEFAULT_NODE_ATTRIBUTES;
    let half = ShapeScale::Large {
        logical_bytes: DEFAULT_LOGICAL_TARGET_BYTES / 2,
    };
    let ring_half = census(GraphShape::Ring, half, IndexCounts::NONE, attrs)
        .unwrap()
        .nodes;
    assert_eq!(ring_half, 24_385);
    assert!(census(
        GraphShape::Ring,
        ShapeScale::Large { logical_bytes: 0 },
        IndexCounts::NONE,
        attrs
    )
    .is_err());
    assert_eq!(
        target_census(GraphShape::Ring, IndexCounts::NONE, 2).nodes,
        45_590
    );
}

/// Fanout used to cross every hub with one leaf window (`16 × 2,000`
/// rows). Dense ring used to link the whole graph in one statement.
/// Both now stay within the same 2,000-row cap as flat and ring.
#[test]
fn relationship_batches_match_the_node_batch() {
    let target = ShapeScale::Large {
        logical_bytes: DEFAULT_LOGICAL_TARGET_BYTES,
    };
    let none = IndexCounts::NONE;
    let attrs = DEFAULT_NODE_ATTRIBUTES;

    let dense = statements(GraphShape::DenseRing, target, none, attrs).unwrap();
    let links: Vec<_> = dense.iter().filter(|s| s.contains("[:LINK]")).collect();
    assert!(
        links.len() > 1,
        "dense links must be split across statements"
    );
    for statement in &links {
        assert!(!statement.contains("collect("));
        let rows = unwind_width(statement, "i") * unwind_width(statement, "d");
        assert!(rows <= u64::from(BATCH), "{statement}");
    }

    let fanout = statements(GraphShape::Fanout, target, none, attrs).unwrap();
    let leaves: Vec<_> = fanout.iter().filter(|s| s.contains("[:LEAF]")).collect();
    assert!(leaves.len() > 16, "each hub needs its own leaf batches");
    for statement in &leaves {
        assert!(
            !statement.contains("UNWIND range(0, 15)"),
            "one statement must not cross every hub"
        );
        assert!(unwind_width(statement, "l") <= u64::from(BATCH));
    }
}

fn unwind_width(statement: &str, alias: &str) -> u64 {
    let marker = format!("AS {alias}");
    let head = statement
        .split(&marker)
        .next()
        .and_then(|prefix| prefix.rsplit("UNWIND range(").next())
        .unwrap_or_else(|| panic!("no UNWIND for {alias} in {statement}"));
    let (start, last) = head
        .trim()
        .trim_end_matches(')')
        .split_once(", ")
        .unwrap_or_else(|| panic!("range in {head}"));
    let start: u64 = start.parse().unwrap();
    let last: u64 = last.parse().unwrap();
    last - start + 1
}

#[test]
fn fill_cursor_keeps_emitting_the_large_batch_shape() {
    let mut base = FillCursor::new(GraphShape::Base, 1, IndexCounts::NONE);
    assert!(base.next_statement().unwrap().is_none());

    let mut flat = FillCursor::new(GraphShape::Flat, 1, IndexCounts::NONE);
    let first = flat.next_statement().unwrap().unwrap();
    assert!(first.contains("range(0, 1999)") && first.contains(":Flat"));
    flat.ack().unwrap();
    let second = flat.next_statement().unwrap().unwrap();
    assert!(second.contains("range(2000, 3999)"));
    flat.nack().unwrap();
    assert_eq!(flat.next_statement().unwrap().unwrap(), second);

    let mut ring = FillCursor::new(GraphShape::Ring, 1, IndexCounts::NONE);
    ring.next_statement().unwrap().unwrap();
    ring.ack().unwrap();
    assert!(ring.close_ring().is_none());
    let link = ring.next_statement().unwrap().unwrap();
    assert!(link.contains("[:NEXT]"));
    ring.ack().unwrap();
    assert_eq!((ring.nodes, ring.rels), (2_000, 1_999));
    let wrap = ring.close_ring().unwrap();
    assert!(wrap.contains("id: 1999") && wrap.contains("id: 0"));
    // The wrap is a pending tick like any other: a rollback leaves the
    // count alone, an ack counts the closing edge.
    ring.nack().unwrap();
    assert_eq!((ring.nodes, ring.rels), (2_000, 1_999));
    assert_eq!(ring.close_ring().unwrap(), wrap);
    ring.ack().unwrap();
    assert_eq!((ring.nodes, ring.rels), (2_000, 2_000));

    let mut dense = FillCursor::new(GraphShape::DenseRing, 1, IndexCounts::NONE);
    let window = dense.next_statement().unwrap().unwrap();
    assert!(window.contains("range(0, 99)"));
    assert!(window.contains("% 100") && window.contains("range(1, 20)"));
    dense.ack().unwrap();
    assert_eq!((dense.nodes, dense.rels), (100, 2_000));

    let mut fanout = FillCursor::new(GraphShape::Fanout, 1, IndexCounts::NONE);
    let hubs = fanout.next_statement().unwrap().unwrap();
    assert!(hubs.contains("range(0, 15)") && hubs.contains(":Hub"));
    fanout.ack().unwrap();
    let leaves = fanout.next_statement().unwrap().unwrap();
    assert!(leaves.contains(":Leaf") && leaves.contains("range(0, 1999)"));
    fanout.ack().unwrap();
    assert_eq!((fanout.nodes, fanout.rels), (16 + 2_000, 2_000));

    let indexed = IndexCounts {
        text: 1,
        point: 0,
        range: 0,
    };
    let mut text = FillCursor::new(GraphShape::Flat, 1, indexed);
    let ddl = text.next_statement().unwrap().unwrap();
    assert!(ddl.contains("CREATE TEXT INDEX Flat_s0"));
    text.ack().unwrap();
    assert_eq!(text.nodes, 0);
}

/// [`ALL`]'s doc promises the RSS matrix covers the same set — the
/// matrix's *order* is the report's, its *members* are the inventory's.
#[test]
fn rss_matrix_covers_every_shape() {
    let mut matrix = rss_matrix();
    let mut all = ALL;
    matrix.sort_by_key(|shape| shape.spellings().0);
    all.sort_by_key(|shape| shape.spellings().0);
    assert_eq!(matrix, all);
}

#[test]
fn shape_cli_spelling_roundtrips() {
    let pinned = [
        (GraphShape::Ring, "ring"),
        (GraphShape::Fanout, "fanout"),
        (GraphShape::Flat, "flat"),
        (GraphShape::DenseRing, "dense-ring"),
        (GraphShape::MidDegree, "mid-degree"),
    ];
    // The pinned list is the point (it pins the strings); [`loadable`]
    // keeps it complete, so a new shape cannot skip this test.
    for shape in loadable() {
        assert!(
            pinned.iter().any(|(pinned, _)| *pinned == shape),
            "{shape} has no pinned CLI spelling"
        );
    }
    for (shape, kebab) in pinned {
        assert_eq!(shape.to_string(), kebab);
        assert_eq!(kebab.parse::<GraphShape>().unwrap(), shape);
    }
    assert!("base".parse::<GraphShape>().is_err());
    assert!("dense ring".parse::<GraphShape>().is_err());
    assert!("mid degree".parse::<GraphShape>().is_err());
}

#[test]
fn next_statement_toward_takes_the_closing_edge_one_relationship_short() {
    let mut ring = FillCursor::new(GraphShape::Ring, 1, IndexCounts::NONE);
    ring.next_statement().unwrap().unwrap();
    ring.ack().unwrap();
    // Nodes are in, none linked yet: the ordinary next statement (the link).
    let link = ring.next_statement_toward(2_000, 2_000).unwrap().unwrap();
    assert!(link.contains("[:NEXT]"));
    ring.ack().unwrap();
    assert_eq!((ring.nodes, ring.rels), (2_000, 1_999));
    // One relationship short of the target: the closing edge, pending like any.
    let wrap = ring.next_statement_toward(2_000, 2_000).unwrap().unwrap();
    assert!(wrap.contains("id: 1999") && wrap.contains("id: 0"));
    ring.ack().unwrap();
    assert_eq!((ring.nodes, ring.rels), (2_000, 2_000));

    // A shape with no closing edge cannot reach the target: `None`, never a guess.
    let mut flat = FillCursor::new(GraphShape::Flat, 1, IndexCounts::NONE);
    flat.next_statement().unwrap().unwrap();
    flat.ack().unwrap();
    assert!(flat.next_statement_toward(2_000, 1).unwrap().is_none());
}

#[test]
fn fanout_step_transitions_nack_and_wraps_hubs() {
    let mut fanout = FillCursor::new(GraphShape::Fanout, 1, IndexCounts::NONE);
    assert!(fanout.ack().is_err());
    assert!(fanout.nack().is_err());

    let hubs = fanout.next_statement().unwrap().unwrap();
    assert!(hubs.contains(":Hub") && hubs.contains("range(0, 15)"));
    assert!(fanout.next_statement().is_err());
    fanout.nack().unwrap();
    assert_eq!((fanout.nodes, fanout.rels), (0, 0));

    let hubs_retry = fanout.next_statement().unwrap().unwrap();
    assert_eq!(hubs_retry, hubs);
    fanout.ack().unwrap();
    assert_eq!((fanout.nodes, fanout.rels), (16, 0));

    let first_leaf = fanout.next_statement().unwrap().unwrap();
    assert!(first_leaf.contains("Hub {id: 0}") && first_leaf.contains("range(0, 1999)"));
    fanout.nack().unwrap();
    assert_eq!(fanout.next_statement().unwrap().unwrap(), first_leaf);
    fanout.ack().unwrap();

    for hub in 1..16u32 {
        let leaf = fanout.next_statement().unwrap().unwrap();
        assert!(leaf.contains(&format!("Hub {{id: {hub}}}")));
        assert!(leaf.contains("range(0, 1999)"));
        fanout.ack().unwrap();
    }

    let wrapped = fanout.next_statement().unwrap().unwrap();
    assert!(wrapped.contains("Hub {id: 0}") && wrapped.contains("range(2000, 3999)"));
    fanout.ack().unwrap();
    assert_eq!((fanout.nodes, fanout.rels), (16 + 17 * 2_000, 17 * 2_000));
}
