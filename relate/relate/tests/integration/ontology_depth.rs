//! The ontology document depth cap at the public `Database` boundary.
//!
//! (a) `CALL db.ontology.set($doc)` with a document nesting deeper than
//!     128 levels fails with a typed semantic error and leaves the store
//!     unchanged.
//! (b) A store whose WAL carries a too-deep `OntologySet` record fails
//!     `Database::open` with a typed error — not a stack-overflow abort.
//!     saphyr recurses per nesting level with no cap, so a `"- "` ×
//!     100_000 document (well under the 16 MiB envelope) aborts the
//!     process without the pre-screen in `relate-ontology`.
//!
//! Frame-crafting: the shared `ontology_set_frame` helper in
//! `common/mod.rs` (same CRC/length framing as `unknown_op_frame` in
//! `recovery_fails_closed.rs`; here the record decodes fine — the planted
//! document is the payload).

use crate::common;

use relate::Value;
use relate_storage::SnapshotCodecKind;

use common::rows::err_text;
use common::store::{plant_ontology_record, seed_store};

/// The typed error text the depth pre-screen raises (`OntologyError`).
const DEPTH_ERROR: &str = "nesting exceeds the 128-level depth limit";

/// The attack payload: 100_000 nested block sequences on one line
/// (saphyr's compact `- `-run notation) — ~200 KB, far under the 16 MiB
/// document cap; only the depth screen stops it.
fn deep_yaml() -> String {
    format!("{}1", "- ".repeat(100_000))
}

#[test]
fn ontology_set_rejects_deep_document_and_store_stays_unchanged() {
    let db = common::env_seam::open(":memory:", common::ontology::options());
    let mut conn = db.connect().unwrap();

    let err = err_text(common::ontology::set_doc(&mut conn, &deep_yaml()));
    assert!(err.contains(DEPTH_ERROR), "{err}");

    // The failed set changed nothing: the store still holds no ontology.
    assert_eq!(
        common::ontology::get_doc(
            &mut conn,
            "CALL db.ontology.get() YIELD ontology RETURN ontology"
        ),
        Value::Null
    );
}

#[test]
fn deep_ontology_in_wal_fails_open_with_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().join("db");
    seed_store(&uri, SnapshotCodecKind::Json);

    // The planted ontology commit is the next record after the seeded ones.
    plant_ontology_record(&uri, &deep_yaml());

    // Open must fail with the typed depth error from replaying the
    // planted document — not a stack-overflow abort. Two attempts: the
    // failed open must leave the WAL byte-identical for the next one.
    for _ in 0..2 {
        let err = common::env_seam::try_open(uri.to_str().unwrap(), common::ontology::options())
            .err()
            .expect("a store with a too-deep ontology in the WAL must fail open");
        assert!(err.to_string().contains(DEPTH_ERROR), "{err}");
    }
}
