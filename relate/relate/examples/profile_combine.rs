//! `COMBINE` in the plan (ADR-0897): EXPLAIN marks each vector source the
//! filter-first pre-filter may serve, and PROFILE reports one record per
//! source — kind, index, candidates fetched and the scan facts of its
//! kind — beside the fused stage's set size. This example fuses a filtered
//! vector source with a fulltext source and reads both halves off the plan.
//!
//! Run with `cargo run -p relate --example profile_combine`.

use relate::{CombineSourceScan, Database, OpenOptions, PreviewFeature, PreviewFeatures, Result};

const SOURCES: &str = "VECTOR INDEX doc_emb FOR [1.0, 0.0] WHERE n.id = 3 LIMIT 3, \
     FULLTEXT INDEX doc_text FOR 'alpha' LIMIT 5";

fn statement(mode: &str) -> String {
    format!(
        "{mode} MATCH (n:Doc) SEARCH n IN (COMBINE ({SOURCES}) USING WRRF) \
         SCORE AS s RETURN n.id AS id, s ORDER BY s DESC, id"
    )
}

fn main() -> Result<()> {
    let opts = OpenOptions {
        preview: PreviewFeatures::none().with_feature(PreviewFeature::HybridSearch),
        ..OpenOptions::default()
    };
    let db = Database::open_with(":memory:", opts)?;
    let mut conn = db.connect()?;
    conn.query(
        "CREATE VECTOR INDEX doc_emb FOR (n:Doc) ON (n.emb) WITH [n.id] OPTIONS \
         {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine', \
         `vector.quantization.type`: 'NONE'}}",
    )?;
    conn.query("CREATE FULLTEXT INDEX doc_text FOR (n:Doc) ON EACH [n.body]")?;
    conn.query(
        "UNWIND range(1, 8) AS i CREATE (:Doc {id: i, \
         body: CASE WHEN i % 2 = 0 THEN 'alpha' ELSE 'beta' END, \
         emb: vector([toFloat(i), 1.0], 2, FLOAT32)})",
    )?;
    conn.query("CALL db.awaitIndexes()")?;

    // EXPLAIN: the eligible vector source carries its own marker; the
    // fulltext source never does.
    let explained = conn.query(&statement("EXPLAIN"))?;
    let root = explained.plan_root().expect("EXPLAIN builds the plan");
    let combine = find(root, |node| node.details.contains("SEARCH COMBINE"))
        .expect("the plan carries a COMBINE operator");
    assert!(combine
        .details
        .contains("VECTOR INDEX doc_emb (filter-first: eligible), FULLTEXT INDEX doc_text)"));

    // PROFILE: one record per source, in source order.
    let profiled = conn.query(&statement("PROFILE"))?;
    let root = profiled.plan_root().expect("PROFILE stamps the plan");
    let node = find(root, |node| {
        node.metrics.as_ref().is_some_and(|m| m.combine.ran())
    })
    .expect("an operator reports the COMBINE profile");
    let profile = &node.metrics.as_ref().expect("PROFILE metrics").combine;
    let [vector, fulltext] = &profile.sources[..] else {
        panic!("two sources, got {:?}", profile.sources);
    };
    assert_eq!(vector.path, [0]);
    assert_eq!(vector.index.as_deref(), Some("doc_emb"));
    assert_eq!(vector.candidates, 1, "one document has id 3");
    let CombineSourceScan::Vector(paths) = vector.scan else {
        panic!("the first source is the vector one");
    };
    assert_eq!(paths.filter_first, 1, "the pre-filter served it");
    assert_eq!(fulltext.path, [1]);
    assert_eq!(fulltext.index.as_deref(), Some("doc_text"));
    assert_eq!(fulltext.candidates, 4, "four documents say alpha");
    let CombineSourceScan::Fulltext(facts) = fulltext.scan else {
        panic!("the second source is the fulltext one");
    };
    assert_eq!(facts.docs_scored, 4);
    assert!(profile.fused_entries >= 4);
    Ok(())
}

/// The first node of the tree satisfying `pick`, in pre-order.
fn find(
    node: &relate::PlanNode,
    pick: impl Fn(&relate::PlanNode) -> bool + Copy,
) -> Option<&relate::PlanNode> {
    if pick(node) {
        return Some(node);
    }
    node.children.iter().find_map(|child| find(child, pick))
}
