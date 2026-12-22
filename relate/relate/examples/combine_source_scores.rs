//! Per-source scores in a hybrid `COMBINE` (ADR-0953): `SCORE AS` on a
//! source reports the score that source ranked the entity with, beside the
//! fused score. A real `0.0` stays `0.0`; an entity the source did not rank
//! inside its own window reads `null`.
//!
//! Run with `cargo run -p relate --example combine_source_scores`.

use relate::{Database, OpenOptions, PreviewFeature, PreviewFeatures, Result, Value};

fn statement(vector_limit: u32) -> String {
    format!(
        "MATCH (c:Concept) SEARCH c IN (COMBINE ( \
           VECTOR INDEX concept_embedding FOR [1.0, 0.0] LIMIT {vector_limit} SCORE AS vectorScore, \
           FULLTEXT INDEX concept_text FOR 'relay' LIMIT 3 SCORE AS textScore \
         ) USING WRRF) SCORE AS fused \
         RETURN c.id AS id, vectorScore, textScore, fused ORDER BY fused DESC, id"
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
        "CREATE VECTOR INDEX concept_embedding FOR (c:Concept) ON c.embedding \
         OPTIONS {indexConfig: {`vector.dimensions`: 2, `vector.similarity_function`: 'cosine'}}",
    )?;
    conn.query("CREATE FULLTEXT INDEX concept_text FOR (c:Concept) ON EACH [c.text]")?;
    conn.query(
        "CREATE (:Concept {id:'A', text:'relay relay', embedding:[1.0, 0.0]}), \
                (:Concept {id:'B', text:'beacon', embedding:[0.0, 1.0]}), \
                (:Concept {id:'M', text:'relay'}), \
                (:Concept {id:'Z', text:'relay obsolete', embedding:[-1.0, 0.0]})",
    )?;

    let wide = conn.query(&statement(3))?;
    let row = |id: &str| {
        wide.rows
            .iter()
            .find(|row| row[0] == Value::String(id.into()))
            .expect("the entity is in the fused list")
    };
    // Z sits in the vector window with a real cosine score of 0.0; M has no
    // embedding, so the vector source never ranked it.
    assert_eq!(row("Z")[1], Value::Float(0.0));
    assert_eq!(row("M")[1], Value::Null);

    // Narrowing only the vector window moves Z out of it: its vector score
    // becomes null while its text score and the fused ranking of the
    // others are unchanged by the aliases themselves.
    let narrow = conn.query(&statement(2))?;
    let z = narrow
        .rows
        .iter()
        .find(|row| row[0] == Value::String("Z".into()))
        .expect("Z still matches the text source");
    assert_eq!(z[1], Value::Null);
    assert_eq!(z[2], row("Z")[2]);
    Ok(())
}
