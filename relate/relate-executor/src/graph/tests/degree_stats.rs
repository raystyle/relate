use std::collections::BTreeMap;

use relate_names::{NamedToken, SmallName, Token};
use relate_planner::{DegreeDir, PatternStats, TwoHopShape};

use super::*;
use crate::graph::test_support::live_rows;
use crate::graph::two_hop_stats::{
    TwoHopTable, MAX_TWO_HOP_ENTRIES, MAX_TWO_HOP_NODE_LABELS, MAX_TWO_HOP_NODE_TYPES,
};
use crate::GraphStats;

fn rt(id: u32) -> relate_names::RelTypeId {
    relate_names::RelTypeId::from_raw(id)
}

fn named<K>(name: &str) -> NamedToken<K> {
    (SmallName::from(name), Token::Unresolved)
}

#[test]
fn in_degree_histogram_and_max_degree_track_inserts_labels_and_rebuild() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let srcs: Vec<_> = (0..20)
        .map(|_| g.create_node(vec!["Src".into()], BTreeMap::new()).unwrap())
        .collect();
    let hub = g.create_node(vec!["Dst".into()], BTreeMap::new()).unwrap();
    let spoke = g.create_node(vec!["Dst".into()], BTreeMap::new()).unwrap();
    let mut hub_rels = Vec::new();
    for &s in &srcs {
        hub_rels.push(g.create_rel(s, hub, "R".into(), BTreeMap::new()).unwrap());
    }
    g.create_rel(srcs[0], spoke, "R".into(), BTreeMap::new())
        .unwrap();
    g.commit_write();

    let dst_id = g.interner.label_id("Dst").unwrap();
    let r_id = g.interner.rel_type_id("R").unwrap();

    // Hub has in-degree 20 (bucket 4 => floor 16), spoke has in-degree 1 (bucket 0 => floor 1).
    assert_eq!(g.pattern_in_degree_tail("Dst", "R"), Some(16));
    assert_eq!(
        g.pattern_max_degree_by_id(dst_id, r_id, DegreeDir::In),
        Some(20)
    );
    let in_stats = g.pattern_directional_degree_stats_by_id(dst_id, r_id, DegreeDir::In);
    assert_eq!(in_stats.edges, 21);
    assert_eq!(in_stats.label_rows, 2);
    assert_eq!(in_stats.max_degree, 20);
    assert_eq!(in_stats.tail, 16);
    assert_eq!(in_stats.sum_sq, 20 * 20 + 1);

    // Label add on hub transfers its in-degree (20) to the new label.
    g.begin_write().unwrap();
    g.add_labels(hub, &["Hot".into()]);
    g.commit_write();
    let hot_id = g.interner.label_id("Hot").unwrap();
    let hot_in = g.pattern_directional_degree_stats_by_id(hot_id, r_id, DegreeDir::In);
    assert_eq!(hot_in.edges, 20);
    assert_eq!(hot_in.label_rows, 1);
    assert_eq!(hot_in.max_degree, 20);
    assert_eq!(hot_in.tail, 16);
    assert_eq!(hot_in.sum_sq, 400);

    // Label remove releases the node from the histogram and sum_sq.
    g.begin_write().unwrap();
    g.remove_labels(hub, &["Hot".into()]);
    g.commit_write();
    let hot_after = g.pattern_directional_degree_stats_by_id(hot_id, r_id, DegreeDir::In);
    assert_eq!(hot_after.edges, 0);
    assert_eq!(hot_after.label_rows, 0);
    assert_eq!(hot_after.sum_sq, 0);

    // Delete 15 of hub's 20 incoming edges: high-water until rebuild, exact after rebuild.
    g.begin_write().unwrap();
    for &rid in &hub_rels[..15] {
        g.delete_rel(rid);
    }
    g.commit_write();
    let before_rebuild = g.pattern_directional_degree_stats_by_id(dst_id, r_id, DegreeDir::In);
    assert_eq!(before_rebuild.edges, 6);
    assert_eq!(before_rebuild.max_degree, 20); // high-water before rebuild

    g.rebuild_adj();
    let after_rebuild = g.pattern_directional_degree_stats_by_id(dst_id, r_id, DegreeDir::In);
    assert_eq!(after_rebuild.edges, 6);
    assert_eq!(after_rebuild.label_rows, 2);
    assert_eq!(after_rebuild.max_degree, 5);
    assert_eq!(after_rebuild.tail, 4); // bucket for degree 5 is [4, 7]
    assert_eq!(after_rebuild.sum_sq, 5 * 5 + 1);
}

#[test]
fn rate_includes_zero_degree_nodes_and_rate_unique_clamps_to_one() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let people: Vec<_> = (0..100)
        .map(|_| {
            g.create_node(vec!["Person".into()], BTreeMap::new())
                .unwrap()
        })
        .collect();
    let forums: Vec<_> = (0..10)
        .map(|_| {
            g.create_node(vec!["Forum".into()], BTreeMap::new())
                .unwrap()
        })
        .collect();
    // Only 10 of 100 Person nodes moderate a Forum (90 zero-degree Person nodes!).
    for i in 0..10 {
        g.create_rel(people[i], forums[i], "MODERATES".into(), BTreeMap::new())
            .unwrap();
    }
    // Each Forum has 5 HAS_MEMBER edges (50 total across 10 forums => rate 5.0).
    for (fi, &forum) in forums.iter().enumerate() {
        for j in 0..5 {
            g.create_rel(
                forum,
                people[fi * 5 + j],
                "HAS_MEMBER".into(),
                BTreeMap::new(),
            )
            .unwrap();
        }
    }
    g.commit_write();

    let person_id = g.interner.label_id("Person").unwrap();
    let forum_id = g.interner.label_id("Forum").unwrap();
    let mod_id = g.interner.rel_type_id("MODERATES").unwrap();
    let mem_id = g.interner.rel_type_id("HAS_MEMBER").unwrap();

    // Zero-degree nodes MUST be in the denominator: 10 / 100 = 0.1.
    let mod_stats = g.pattern_directional_degree_stats_by_id(person_id, mod_id, DegreeDir::Out);
    assert_eq!(mod_stats.edges, 10);
    assert_eq!(mod_stats.label_rows, 100);
    assert!((mod_stats.rate() - 0.1).abs() < 1e-12);
    assert!((mod_stats.rate_unique() - 0.1).abs() < 1e-12);
    // max_degree = 1, avg = 0.1 => uncertainty = 10.0 (sparse participation).
    assert!((mod_stats.uncertainty() - 10.0).abs() < 1e-12);

    // Forum -> HAS_MEMBER: 50 / 10 = 5.0, clamped to 1.0 for unique bound keys.
    let mem_stats = g.pattern_directional_degree_stats_by_id(forum_id, mem_id, DegreeDir::Out);
    assert_eq!(mem_stats.edges, 50);
    assert_eq!(mem_stats.label_rows, 10);
    assert!((mem_stats.rate() - 5.0).abs() < 1e-12);
    assert!((mem_stats.rate_unique() - 1.0).abs() < 1e-12);
    // Uniform degree 5 across all 10 forums => uncertainty = 1.0.
    assert!((mem_stats.uncertainty() - 1.0).abs() < 1e-12);
}

#[test]
fn uncertainty_and_second_moments_distinguish_uniform_from_skewed_zipfian() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let targets: Vec<_> = (0..40)
        .map(|_| {
            g.create_node(vec!["Target".into()], BTreeMap::new())
                .unwrap()
        })
        .collect();
    // Uniform label: 20 nodes each with out-degree 4.
    for i in 0..20 {
        let u = g
            .create_node(vec!["Uniform".into()], BTreeMap::new())
            .unwrap();
        for j in 0..4 {
            g.create_rel(
                u,
                targets[(i + j) % targets.len()],
                "LINK".into(),
                BTreeMap::new(),
            )
            .unwrap();
        }
    }
    // Skewed label: 1 hub with degree 40 + 40 spokes with degree 1 (80 edges, 41 nodes).
    let hub = g
        .create_node(vec!["Skewed".into()], BTreeMap::new())
        .unwrap();
    for &t in &targets {
        g.create_rel(hub, t, "LINK".into(), BTreeMap::new())
            .unwrap();
    }
    for &t in &targets {
        let s = g
            .create_node(vec!["Skewed".into()], BTreeMap::new())
            .unwrap();
        g.create_rel(s, t, "LINK".into(), BTreeMap::new()).unwrap();
    }
    g.commit_write();

    let link_id = g.interner.rel_type_id("LINK").unwrap();
    let uniform_id = g.interner.label_id("Uniform").unwrap();
    let skewed_id = g.interner.label_id("Skewed").unwrap();

    let u_stats = g.pattern_directional_degree_stats_by_id(uniform_id, link_id, DegreeDir::Out);
    assert_eq!(u_stats.edges, 80);
    assert_eq!(u_stats.label_rows, 20);
    assert_eq!(u_stats.max_degree, 4);
    assert_eq!(u_stats.sum_sq, 20 * 16);
    assert!((u_stats.uncertainty() - 1.0).abs() < 1e-12);
    assert!((u_stats.size_biased_degree() - 4.0).abs() < 1e-12);

    let s_stats = g.pattern_directional_degree_stats_by_id(skewed_id, link_id, DegreeDir::Out);
    assert_eq!(s_stats.edges, 80);
    assert_eq!(s_stats.label_rows, 41);
    assert_eq!(s_stats.max_degree, 40);
    assert_eq!(s_stats.sum_sq, 40 * 40 + 40);
    let expected_uncertainty = 40.0 / (80.0 / 41.0);
    assert!((s_stats.uncertainty() - expected_uncertainty).abs() < 1e-9);
    assert!((s_stats.size_biased_degree() - (1640.0 / 80.0)).abs() < 1e-9);
}

#[test]
fn two_hop_markov2_counts_exact_on_skewed_graph_across_seal_and_rebuild() {
    // LDBC-like multi-hop schema covering Q1/Q2/Q8/Q9 hop patterns:
    // - (Person)-[:KNOWS]->(Person)-[:LIKES]->(Post)  [InOut]
    // - (Post)<-[:LIKES]-(Person)-[:KNOWS]->(Person)  [OutOut]
    // - (Comment)-[:REPLY_OF]->(Post)<-[:CONTAINER_OF]-(Forum) [InIn]
    let g = Graph::default();
    g.begin_write().unwrap();
    let p0 = g
        .create_node(vec!["Person".into()], BTreeMap::new())
        .unwrap();
    let p1 = g
        .create_node(vec!["Person".into()], BTreeMap::new())
        .unwrap();
    let p2 = g
        .create_node(vec!["Person".into()], BTreeMap::new())
        .unwrap();
    let posts: Vec<_> = (0..6)
        .map(|_| g.create_node(vec!["Post".into()], BTreeMap::new()).unwrap())
        .collect();
    let comments: Vec<_> = (0..5)
        .map(|_| {
            g.create_node(vec!["Comment".into()], BTreeMap::new())
                .unwrap()
        })
        .collect();
    let forum = g
        .create_node(vec!["Forum".into()], BTreeMap::new())
        .unwrap();

    // KNOWS: p0->p1, p2->p1 (p1 has d_in(KNOWS)=2); p1->p2 (p1 has d_out(KNOWS)=1)
    g.create_rel(p0, p1, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    g.create_rel(p2, p1, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    g.create_rel(p1, p2, "KNOWS".into(), BTreeMap::new())
        .unwrap();

    // LIKES: p1 likes 4 posts (skewed hub!), p2 likes 1 post, p0 likes 1 post
    for &post in &posts[..4] {
        g.create_rel(p1, post, "LIKES".into(), BTreeMap::new())
            .unwrap();
    }
    g.create_rel(p2, posts[4], "LIKES".into(), BTreeMap::new())
        .unwrap();
    g.create_rel(p0, posts[5], "LIKES".into(), BTreeMap::new())
        .unwrap();

    // REPLY_OF + CONTAINER_OF on posts:
    // posts[0]: 3 comments, 1 forum
    // posts[1]: 2 comments, 1 forum
    // posts[2]: 0 comments, 1 forum
    for &c in &comments[..3] {
        g.create_rel(c, posts[0], "REPLY_OF".into(), BTreeMap::new())
            .unwrap();
    }
    for &c in &comments[3..5] {
        g.create_rel(c, posts[1], "REPLY_OF".into(), BTreeMap::new())
            .unwrap();
    }
    for &post in &posts[..3] {
        g.create_rel(forum, post, "CONTAINER_OF".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();

    let person_id = g.interner.label_id("Person").unwrap();
    let post_id = g.interner.label_id("Post").unwrap();
    let knows_id = g.interner.rel_type_id("KNOWS").unwrap();
    let likes_id = g.interner.rel_type_id("LIKES").unwrap();
    let reply_id = g.interner.rel_type_id("REPLY_OF").unwrap();
    let container_id = g.interner.rel_type_id("CONTAINER_OF").unwrap();

    // Before seal or rebuild: two-hop table is unbuilt.
    assert!(!g.two_hop_stats_ready());
    assert_eq!(
        g.pattern_two_hop_count(TwoHopShape::InOut, Some(person_id), knows_id, likes_id),
        None
    );

    let assert_exact_two_hop = |g: &Graph| {
        assert!(g.two_hop_stats_ready());
        // InOut (KNOWS -> Person -> LIKES):
        //   p0: d_in(KNOWS)=0, d_out(LIKES)=1 => 0
        //   p1: d_in(KNOWS)=2, d_out(LIKES)=4 => 8
        //   p2: d_in(KNOWS)=1, d_out(LIKES)=1 => 1
        //   Total = 9 (note: independence estimate would be 3 * 6 / 3 = 6, underestimating by 33%!).
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::InOut, Some(person_id), knows_id, likes_id),
            Some(9)
        );
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::InOut, None, knows_id, likes_id),
            Some(9)
        );

        // OutOut (KNOWS <- Person -> LIKES), symmetric in (knows, likes):
        //   p0: d_out(KNOWS)=1, d_out(LIKES)=1 => 1
        //   p1: d_out(KNOWS)=1, d_out(LIKES)=4 => 4
        //   p2: d_out(KNOWS)=1, d_out(LIKES)=1 => 1
        //   Total = 6.
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::OutOut, Some(person_id), knows_id, likes_id),
            Some(6)
        );
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::OutOut, Some(person_id), likes_id, knows_id),
            Some(6)
        );

        // OutOut self-pair (LIKES <- Person -> LIKES) = ∑ d_out(LIKES)^2 = 1^2 + 4^2 + 1^2 = 18.
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::OutOut, Some(person_id), likes_id, likes_id),
            Some(18)
        );

        // InIn (REPLY_OF -> Post <- CONTAINER_OF), symmetric:
        //   posts[0]: 3 * 1 = 3, posts[1]: 2 * 1 = 2, posts[2]: 0 * 1 = 0 => Total = 5.
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::InIn, Some(post_id), reply_id, container_id),
            Some(5)
        );
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::InIn, Some(post_id), container_id, reply_id),
            Some(5)
        );

        // Absent pair on a non-truncated table returns exact Some(0).
        assert_eq!(
            g.pattern_two_hop_count(TwoHopShape::InOut, Some(post_id), knows_id, likes_id),
            Some(0)
        );
    };

    // Seal via gc_versions computes exact two-hop counts.
    g.gc_versions();
    assert_exact_two_hop(&g);

    // Wholesale rebuild computes identical exact two-hop counts.
    g.rebuild_adj();
    assert_exact_two_hop(&g);
}

#[test]
fn two_hop_table_respects_max_entries_cap_and_marks_truncated() {
    let mut table = TwoHopTable::new_built();
    // Feed nodes well within per-node type/label caps whose combined distinct
    // pairs exceed MAX_TWO_HOP_ENTRIES (10 nodes × 30 types => 4650 > 4096).
    for group in 0..10u32 {
        let base = group * 30 + 1;
        let out_degs: Vec<(relate_names::RelTypeId, u64)> = (base..base + 30)
            .map(|t| (relate_names::RelTypeId::from_raw(t), 2))
            .collect();
        if table.record_node(&[], &[], &out_degs).is_break() {
            break;
        }
    }

    assert!(table.is_truncated());
    // Partial prefix sums are cleared on truncation so callers never observe
    // an undercounted figure after short-circuiting.
    assert_eq!(table.len(), 0);
    assert!(table.len() <= MAX_TWO_HOP_ENTRIES);
    assert_eq!(table.get(TwoHopShape::OutOut, None, rt(1), rt(1)), None);
    assert_eq!(
        table.get(TwoHopShape::OutOut, None, rt(999), rt(1000)),
        None
    );
}

#[test]
fn two_hop_table_short_circuits_adversarial_node_caps() {
    // Adversarial node exceeding MAX_TWO_HOP_NODE_TYPES short-circuits before
    // any O(T^2) work.
    let mut wide_types = TwoHopTable::new_built();
    let many_types: Vec<(relate_names::RelTypeId, u64)> = (1..=(MAX_TWO_HOP_NODE_TYPES as u32 + 1))
        .map(|t| (relate_names::RelTypeId::from_raw(t), 1))
        .collect();
    assert!(wide_types
        .record_node(&[relate_names::LabelId::from_raw(1)], &[], &many_types)
        .is_break());
    assert!(wide_types.is_truncated());
    assert_eq!(wide_types.len(), 0);
    assert_eq!(
        wide_types.get(TwoHopShape::OutOut, None, rt(1), rt(1)),
        None
    );

    // Adversarial node exceeding MAX_TWO_HOP_NODE_LABELS short-circuits before
    // any O(L * T^2) work.
    let mut wide_labels = TwoHopTable::new_built();
    let many_labels: Vec<relate_names::LabelId> = (1..=(MAX_TWO_HOP_NODE_LABELS as u32 + 1))
        .map(relate_names::LabelId::from_raw)
        .collect();
    assert!(wide_labels
        .record_node(&many_labels, &[(rt(1), 2)], &[(rt(2), 3)])
        .is_break());
    assert!(wide_labels.is_truncated());
    assert_eq!(wide_labels.len(), 0);
    assert_eq!(
        wide_labels.get(
            TwoHopShape::InOut,
            Some(relate_names::LabelId::from_raw(1)),
            rt(1),
            rt(2)
        ),
        None
    );
}

#[test]
fn graph_stats_pattern_stats_trait_exposes_directional_stats_and_two_hop() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let a = g.create_node(vec!["A".into()], BTreeMap::new()).unwrap();
    let b = g.create_node(vec!["B".into()], BTreeMap::new()).unwrap();
    let c = g.create_node(vec!["C".into()], BTreeMap::new()).unwrap();
    g.create_rel(a, b, "R1".into(), BTreeMap::new()).unwrap();
    g.create_rel(b, c, "R2".into(), BTreeMap::new()).unwrap();
    g.commit_write();
    g.gc_versions();

    let params = BTreeMap::new();
    let stats = GraphStats::new(&g, &params);
    let ps: &dyn PatternStats = &stats;

    let out_a = ps
        .directional_degree_stats(&named("A"), &named("R1"), DegreeDir::Out)
        .unwrap();
    assert_eq!(out_a.edges, 1);
    assert_eq!(out_a.label_rows, 1);
    assert_eq!(out_a.max_degree, 1);
    assert_eq!(out_a.sum_sq, 1);

    assert_eq!(ps.in_degree_tail(&named("B"), &named("R1")), Some(1));
    assert_eq!(ps.in_degree_tail(&named("A"), &named("R1")), None);

    // Uninterned label / rel_type return exact zeros.
    let missing_label = ps
        .directional_degree_stats(&named("NoSuchLabel"), &named("R1"), DegreeDir::Out)
        .unwrap();
    assert_eq!(missing_label.edges, 0);
    assert_eq!(missing_label.label_rows, 0);

    let missing_type = ps
        .directional_degree_stats(&named("A"), &named("NoSuchType"), DegreeDir::Out)
        .unwrap();
    assert_eq!(missing_type.edges, 0);
    assert_eq!(missing_type.label_rows, 1);

    // Two-hop through B: A-[:R1]->B-[:R2]->C => 1.
    assert_eq!(
        ps.two_hop_count(
            TwoHopShape::InOut,
            Some(&named("B")),
            &named("R1"),
            &named("R2"),
        ),
        Some(1)
    );
    assert_eq!(
        ps.two_hop_count(
            TwoHopShape::InOut,
            Some(&named("NoSuchLabel")),
            &named("R1"),
            &named("R2"),
        ),
        Some(0)
    );
}

#[test]
fn checkpoint_restore_reproduces_directional_stats_and_two_hop_counts() {
    let writer = Graph::default();
    writer.begin_write().unwrap();
    let a = writer
        .create_node(vec!["Person".into()], BTreeMap::new())
        .unwrap();
    let b = writer
        .create_node(vec!["Person".into()], BTreeMap::new())
        .unwrap();
    let c = writer
        .create_node(vec!["Post".into()], BTreeMap::new())
        .unwrap();
    let r1 = writer
        .create_rel(a, b, "KNOWS".into(), BTreeMap::new())
        .unwrap();
    let r2 = writer
        .create_rel(b, c, "LIKES".into(), BTreeMap::new())
        .unwrap();
    let r3 = writer
        .create_rel(a, c, "LIKES".into(), BTreeMap::new())
        .unwrap();
    writer.commit_write();

    // Delete r3 so only a->b->c remains live.
    writer.begin_write().unwrap();
    writer.delete_rel(r3);
    writer.commit_write();
    let _ = (r1, r2);

    let ts = writer.commit_ts();
    let (nodes, rels) = live_rows(&writer, ts);
    let restored = Graph::default();
    restored.set_commit_ts(ts);
    for node in nodes {
        restored.load_checkpoint_node(node).unwrap();
    }
    for rel in rels {
        restored.load_checkpoint_rel(rel).unwrap();
    }
    restored.finish_restore();

    let person_id = restored.interner.label_id("Person").unwrap();
    let post_id = restored.interner.label_id("Post").unwrap();
    let knows_id = restored.interner.rel_type_id("KNOWS").unwrap();
    let likes_id = restored.interner.rel_type_id("LIKES").unwrap();

    let post_in = restored.pattern_directional_degree_stats_by_id(post_id, likes_id, DegreeDir::In);
    assert_eq!(post_in.edges, 1);
    assert_eq!(post_in.label_rows, 1);
    assert_eq!(post_in.max_degree, 1);
    assert_eq!(post_in.sum_sq, 1);

    assert_eq!(
        restored.pattern_two_hop_count(TwoHopShape::InOut, Some(person_id), knows_id, likes_id),
        Some(1)
    );
    let used_before = restored.used_bytes();
    restored.recompute_used();
    assert_eq!(used_before, restored.used_bytes());
}
