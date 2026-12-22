//! Tail-degree tests (LABS-426's mean-to-tail flip, LABS-991's any-label
//! tail): the tail-carrying stats stubs and the `apply_*` pins over them,
//! split from the order tests' root (the shared scaffolding — `rows_of`,
//! `first_hop` and the parse front half — stays there; the child reaches
//! up, never down).

use super::*;

/// LABS-426 (the mean-to-tail flip): the tail-carrying stats — one
/// (label, rel-type) tail beside the mean's inputs, so the flip's
/// own arithmetic is pinned without the executor's graphs.
struct TailStub {
    labels: &'static [(&'static str, u64)],
    rels: &'static [(&'static str, u64)],
    tails: &'static [(&'static str, &'static str, u64)],
}

impl PatternStats for TailStub {
    fn label_rows(&self, (label, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        label.with_str(|text| rows_of(self.labels, text))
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
        rel_type.with_str(|text| rows_of(self.rels, text))
    }

    fn degree_tail(
        &self,
        (label, _): &NamedToken<relate_names::LabelId>,
        (rel_type, _): &NamedToken<RelTypeId>,
    ) -> Option<u64> {
        self.tails
            .iter()
            .find(|(l, t, _)| *l == label && *t == rel_type)
            .map(|(_, _, tail)| *tail)
    }
}

/// LABS-426: an outgoing hop's fanout rides the (start-label,
/// rel-type) out-degree tail, not the mean — the label's mean (53)
/// hides the one 50k-degree supernode; the tail (32768, the log2
/// bucket top) does not. An incoming or undirected hop keeps the mean
/// (the histogram's key side is the far side), and a multi-label
/// start takes the min tail across its labels (every label's tail
/// bounds the intersection's max degree).
#[test]
fn apply_degree_rides_the_tail_on_an_outgoing_hop() {
    let stats = TailStub {
        labels: &[("P", 1000), ("A", 1000), ("B", 1000)],
        rels: &[("KNOWS", 53000)],
        tails: &[("P", "KNOWS", 32768), ("A", "KNOWS", 16384)],
    };
    // Outgoing, a small-seed seek: rows x tail, clamped by the type
    // total — 1 x 32768 (the mean would price the supernode at 53).
    let (start, rel) = first_hop("MATCH (p:P)-[:KNOWS]->(q:Q) RETURN q");
    assert!(seed_on_rel_start(&rel, false));
    assert_eq!(apply_degree(1, &start, &rel, true, &stats), 32_768);
    // Outgoing, a whole-label scan: the clamp holds the sum at the
    // type total — 53000, the mean's own scale, not 1000 x 32768.
    assert_eq!(apply_degree(1000, &start, &rel, true, &stats), 53_000);
    // Incoming: the mean — the histogram's key side is the far side.
    let (start, rel) = first_hop("MATCH (p:P)<-[:KNOWS]-(q:Q) RETURN q");
    assert!(!seed_on_rel_start(&rel, false));
    assert_eq!(apply_degree(1000, &start, &rel, false, &stats), 53_000);
    // Undirected: no start side in EITHER orientation (round 1,
    // F-1-1: the XOR coincidence answered true for reversed) — the
    // mean in both walks.
    let (start, rel) = first_hop("MATCH (p:P)-[:KNOWS]-(q:Q) RETURN q");
    assert!(!seed_on_rel_start(&rel, false));
    assert!(!seed_on_rel_start(&rel, true));
    assert_eq!(apply_degree(1000, &start, &rel, false, &stats), 53_000);
    assert_eq!(apply_degree(1000, &start, &rel, true, &stats), 53_000);
    // A multi-label start takes the min tail across its labels
    // (a small seed: 1 x 16384, clamped by the 53000 total).
    let (start, rel) = first_hop("MATCH (p:A:B)-[:KNOWS]->(q:Q) RETURN q");
    assert_eq!(apply_degree(1, &start, &rel, true, &stats), 16_384);
    // A label with no histogram entry keeps the mean (B alone: no
    // (B,KNOWS) tail).
    let (start, rel) = first_hop("MATCH (p:B)-[:KNOWS]->(q:Q) RETURN q");
    assert_eq!(apply_degree(1000, &start, &rel, true, &stats), 53_000);
    // The seed on the rel's END side (the reversed walk of a
    // written-outgoing hop): the histogram's key side is the far
    // side, so the mean stays even when the seed's label carries a
    // tail.
    let (start, rel) = first_hop("MATCH (p:P)-[:KNOWS]->(q:Q) RETURN q");
    assert!(!seed_on_rel_start(&rel, true));
    assert_eq!(apply_degree(1000, &start, &rel, false, &stats), 53_000);
    // The reversed walk of a written-INCOMING hop: the seed IS the
    // rel's start side — the tail rides again (a small seed).
    let (start, rel) = first_hop("MATCH (p:P)<-[:KNOWS]-(q:Q) RETURN q");
    assert!(seed_on_rel_start(&rel, true));
    assert_eq!(apply_degree(1, &start, &rel, true, &stats), 32_768);
}

/// The path-multiset hop (`apply_path_degree`): the same fanout policy,
/// without the degree-sum clamp — rows that are paths revisit nodes, so
/// a chained multiplicity (4 paths x tail 4 = 16 on a 12-rel type)
/// outgrows the type total the distinct-seed hop clamps at.
#[test]
fn apply_path_degree_drops_the_degree_sum_clamp() {
    let stats = TailStub {
        labels: &[("P", 3)],
        rels: &[("KNOWS", 12)],
        tails: &[("P", "KNOWS", 4)],
    };
    let (start, rel) = first_hop("MATCH (p:P)-[:KNOWS]->(q:Q) RETURN q");
    assert_eq!(apply_degree(4, &start, &rel, true, &stats), 12);
    assert_eq!(apply_path_degree(4, &start, &rel, true, &stats), 16);
    // The mean arm carries no clamp in either form: 4 x 12 / 3.
    let (start, rel) = first_hop("MATCH (p:P)<-[:KNOWS]-(q:Q) RETURN q");
    assert_eq!(apply_degree(4, &start, &rel, false, &stats), 16);
    assert_eq!(apply_path_degree(4, &start, &rel, false, &stats), 16);
}

/// LABS-991: stats with an any-label tail per rel type (`""` keys the
/// any-type tail) beside the label and rel-type counts.
struct AnyTailStub {
    labels: &'static [(&'static str, u64)],
    rels: &'static [(&'static str, u64)],
    any_tails: &'static [(&'static str, u64)],
}

impl PatternStats for AnyTailStub {
    fn label_rows(&self, (label, _): &NamedToken<relate_names::LabelId>) -> Option<u64> {
        label.with_str(|text| rows_of(self.labels, text))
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
        rel_type.with_str(|text| rows_of(self.rels, text))
    }

    fn any_degree_tail(&self, rel_type: Option<&NamedToken<RelTypeId>>) -> Option<u64> {
        let key = rel_type.map_or(String::new(), |(name, _)| name.to_string());
        rows_of(self.any_tails, &key)
    }
}

/// LABS-991: a hop the walk model cannot price — an untyped rel, or a hop
/// leaving an unlabeled node — rides the any-label tail in the kernel
/// gate's [`apply_hop_bound`], unclamped so it compounds across a chain
/// (an alternation rides the any-type tail); every hop the model CAN price
/// keeps `apply_degree`'s price, and the shapes with no histogram to ride
/// (incoming, undirected, no stats) keep the row count.
#[test]
fn apply_hop_bound_prices_what_the_walk_model_leaves_unpriced() {
    let stats = AnyTailStub {
        labels: &[("P", 1000)],
        rels: &[("KNOWS", 53000)],
        any_tails: &[("KNOWS", 1024), ("", 2048)],
    };
    // Unlabeled seed side, typed: the walk model leaves the rows; the
    // bound is the type's any-label tail, and it compounds hop on hop.
    let (start, rel) = first_hop("MATCH ()-[:KNOWS]->(q) RETURN q");
    assert_eq!(apply_degree(1, &start, &rel, true, &stats), 1);
    assert_eq!(apply_hop_bound(1, &start, &rel, true, &stats), 1024);
    assert_eq!(apply_hop_bound(1024, &start, &rel, true, &stats), 1_048_576);
    // Untyped rel (labeled or not): the any-type tail.
    let (start, rel) = first_hop("MATCH (p:P)-->(q) RETURN q");
    assert_eq!(apply_degree(1, &start, &rel, true, &stats), 1);
    assert_eq!(apply_hop_bound(1, &start, &rel, true, &stats), 2048);
    // Incoming or undirected: no histogram side to ride — unchanged.
    let (start, rel) = first_hop("MATCH ()<-[:KNOWS]-(q) RETURN q");
    assert_eq!(apply_hop_bound(7, &start, &rel, false, &stats), 7);
    let (start, rel) = first_hop("MATCH ()-[:KNOWS]-(q) RETURN q");
    assert_eq!(apply_hop_bound(7, &start, &rel, false, &stats), 7);
    // An alternation rides the any-type tail, which bounds every type.
    let (start, rel) = first_hop("MATCH ()-[:KNOWS|LIKES]->(q) RETURN q");
    assert_eq!(apply_hop_bound(7, &start, &rel, true, &stats), 7 * 2048);
    // A priceable hop (labeled seed, typed, mean arm) keeps apply_degree's
    // price — the bound never replaces a price the model has.
    let (start, rel) = first_hop("MATCH (p:P)<-[:KNOWS]-(q) RETURN q");
    assert_eq!(
        apply_hop_bound(1000, &start, &rel, false, &stats),
        apply_degree(1000, &start, &rel, false, &stats)
    );
    // No histogram (the null stats): the rows pass through, as before.
    let (start, rel) = first_hop("MATCH ()-[:KNOWS]->(q) RETURN q");
    assert_eq!(apply_hop_bound(5, &start, &rel, true, &NoPatternStats), 5);
}
