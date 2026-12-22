//! The preview opt-in's three sources (ADR-0371 as amended by ADR-0719):
//! the `RELATE_PREVIEW` variable, the typed `OpenOptions.preview` field,
//! and the store-committed `relate.yaml` `preview:` list — additive,
//! resolved once at `Database::open` into the union the dialect gates
//! read. This example drives the typed field, the embedder's source;
//! no runtime surface reads or writes the set afterwards.
//!
//! Run with `cargo run -p relate --example preview_opt_in`.

use relate::{Database, OpenOptions, PreviewFeatures, Value};

fn main() -> relate::Result<()> {
    let parsed = PreviewFeatures::parse_named("example preview", "ontology");
    let opts = OpenOptions {
        preview: parsed.features(),
        ..OpenOptions::default()
    };
    let db = Database::open_with(":memory:", opts)?;
    for warning in parsed.warnings().iter().chain(db.preview_warnings()) {
        eprintln!("{warning}");
    }
    let mut conn = db.connect()?;

    // The resolved union is visible: `SHOW SETTINGS` — a read-only
    // database-administration command, runnable from any namespace
    // (ADR-0719) — carries one row per ENABLED feature
    // (`relate.preview.<name>`); a feature that is off is named by
    // nothing (ADR-0593's rule).
    let result =
        conn.query("SHOW SETTINGS YIELD name WHERE name = 'relate.preview.ontology' RETURN name")?;
    assert_eq!(result.rows.len(), 1, "the enabled feature's row");

    // And the gated family runs (ADR-0378): `SHOW PROCEDURES` lists the
    // four `db.ontology.*` rows.
    let result = conn.query(
        "SHOW PROCEDURES YIELD name WHERE name STARTS WITH 'db.ontology.' \
         RETURN count(*) AS n",
    )?;
    assert_eq!(result.rows[0][0], Value::Int(4), "the four rows are listed");

    // The union is per-open: the same shape of store opened with no
    // source at all gates the family again, and no runtime surface can
    // flip it — the resolve-once contract (ADR-0371, ADR-0719).
    let plain = Database::open(":memory:")?;
    let mut plain_conn = plain.connect()?;
    let refused = plain_conn
        .query("CALL db.ontology.get() YIELD ontology RETURN ontology")
        .expect_err("the plain open gates the family");
    assert!(
        refused
            .to_string()
            .contains("preview feature 'ontology' is not enabled"),
        "the authored refusal, got {refused}"
    );
    let result = plain_conn
        .query("SHOW SETTINGS YIELD name WHERE name = 'relate.preview.ontology' RETURN name")?;
    assert_eq!(result.rows.len(), 0, "an off feature is named by nothing");

    println!("preview_opt_in: the typed field resolved, the plain open gated");
    Ok(())
}
