//! PROFILE names the path that served a vector `SEARCH` (ADR-0424): the
//! binary companion (on by default for a BINARY-quantized index), or the
//! exact `Value` sweep it declines to. The companion reranks its overfetch
//! window exactly, so the returned scores are the sweep's and the ids are
//! approximate (ADR-0801); the plan is the one place the choice is visible.
//! This example shows the companion on a BINARY index, its decline under an
//! uncommitted write, and the exact sweep a NONE-quantized index takes.
//!
//! Run with `cargo run -p relate --example profile_vector_scan`.

use relate::{Database, PlanNode, Result};

const SEARCH: &str = "PROFILE MATCH (d:Doc) \
     SEARCH d IN (VECTOR INDEX doc_emb FOR [1.0, 0.0] LIMIT 2) SCORE AS s \
     RETURN d.id AS id, s";

const SEARCH_NONE: &str = "PROFILE MATCH (d:DocNone) \
     SEARCH d IN (VECTOR INDEX doc_none_emb FOR [1.0, 0.0] LIMIT 2) SCORE AS s \
     RETURN d.id AS id, s";

/// The vector-scan counters summed over every operator of a PROFILE tree, in
/// the product's own named type so a new counter cannot be silently dropped.
fn scans(node: &PlanNode) -> relate::VectorScanCounters {
    let mut total = node
        .metrics
        .as_ref()
        .map_or(relate::VectorScanCounters::default(), |m| m.vector_scan);
    for child in &node.children {
        total += scans(child);
    }
    total
}

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;
    // The DDL default quantization is BINARY, so the companion serves it.
    conn.query(
        "CREATE VECTOR INDEX doc_emb FOR (d:Doc) ON d.emb OPTIONS \
         {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
    )?;
    conn.query(
        "CREATE (:Doc {id: 1, emb: vector([1.0, 0.0], 2, FLOAT32)}), \
         (:Doc {id: 2, emb: vector([0.0, 1.0], 2, FLOAT32)})",
    )?;
    // A NONE-quantized index has no companion: the exact Value sweep serves.
    conn.query(
        "CREATE VECTOR INDEX doc_none_emb FOR (d:DocNone) ON d.emb OPTIONS \
         {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine', \
         `vector.quantization.type`: 'NONE'}}",
    )?;
    conn.query(
        "CREATE (:DocNone {id: 1, emb: vector([1.0, 0.0], 2, FLOAT32)}), \
         (:DocNone {id: 2, emb: vector([0.0, 1.0], 2, FLOAT32)})",
    )?;

    // A committed BINARY store: the companion answers.
    let served = conn.query(SEARCH)?;
    let root = served.plan_root().expect("PROFILE stamps the plan");
    assert_eq!(
        scans(root),
        relate::VectorScanCounters {
            companion: 1,
            ..Default::default()
        }
    );

    // An uncommitted write in the view makes the companion decline: the
    // same statement is now the exact Value sweep, with the same rows.
    conn.begin()?;
    conn.query("CREATE (:Scratch)")?;
    let declined = conn.query(SEARCH)?;
    conn.rollback()?;
    assert_eq!(declined.rows, served.rows);
    let root = declined.plan_root().expect("PROFILE stamps the plan");
    assert_eq!(
        scans(root),
        relate::VectorScanCounters {
            value_scan: 1,
            ..Default::default()
        }
    );

    // A NONE-quantized index always takes the exact Value sweep.
    let exact = conn.query(SEARCH_NONE)?;
    let root = exact.plan_root().expect("PROFILE stamps the plan");
    assert_eq!(
        scans(root),
        relate::VectorScanCounters {
            value_scan: 1,
            ..Default::default()
        }
    );

    Ok(())
}
