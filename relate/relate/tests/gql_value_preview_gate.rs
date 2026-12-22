//! The `gql-value` preview gate and its three opt-in sources (ADR-0371,
//! ADR-0719, ADR-0811): the closed gate across every `VALUE` shape, the
//! typed `OpenOptions.preview` carrier, the store-committed `relate.yaml`,
//! and the `RELATE_PREVIEW` environment variable, plus the `SHOW SETTINGS`
//! provenance description that names each source.
//!
//! `RELATE_PREVIEW` is process-global and read once per `Database::open`
//! (ADR-0371), so this file is its own test binary: it clears and pins the
//! variable across opens, and must never share a process with the merged
//! `tests/integration/` binary.

mod common;

use common::rows::{count, rows, text};
use common::store::{preview_rows, write_store_config};
use common::values::int;
use relate::PreviewFeature;

/// The one `SHOW SETTINGS` reader of this suite: the description of the
/// `gql-value` preview row, whose text names the source(s) that enabled it.
fn preview_description(c: &mut relate::Connection) -> String {
    text(
        c,
        "SHOW SETTINGS YIELD name, description \
         WHERE name = 'relate.preview.gql-value' \
         RETURN description",
    )
}

/// The closed gate: without an opt-in every `VALUE` shape — top level,
/// brace-isolated arm, `CALL` body, subquery expression, `WHEN` arm —
/// fails with the authored preview error, and the settings report names
/// no row.
#[test]
fn without_the_opt_in_every_value_shape_fails_closed() {
    let _unset = common::env_seam::EnvSeamWindow::clear("RELATE_PREVIEW");
    for query in [
        "VALUE x = 1 RETURN x",
        "{ VALUE x = 1 RETURN x }",
        "CALL () { VALUE x = 1 RETURN x } RETURN x",
        "RETURN EXISTS { VALUE x = 1 RETURN x } AS res",
        "WHEN true THEN { VALUE x = 1 RETURN x }",
    ] {
        common::rows::assert_preview_closed(PreviewFeature::GqlValue, query);
    }
    let mut c = common::fixtures::connection();
    assert_eq!(
        count(
            &mut c,
            "SHOW SETTINGS YIELD name WHERE name = 'relate.preview.gql-value' RETURN count(*) AS n"
        ),
        0,
        "an off feature is named by nothing"
    );
}

/// The typed opt-in: `OpenOptions.preview` enables the definitions and
/// `SHOW SETTINGS` reports the row with its source named.
#[test]
fn the_typed_opt_in_enables_value_and_names_itself() {
    let mut c = common::fixtures::gated_connection(&[PreviewFeature::GqlValue]);
    assert_eq!(rows(&mut c, "VALUE x = 1 RETURN x"), vec![vec![int(1)]]);
    assert_eq!(
        preview_description(&mut c),
        "The preview feature opt-in resolved at open; enabled by the typed opt-in."
    );
}

/// The store-committed config: a directory store's `relate.yaml`
/// `preview:` list is the store's own client contract — the definitions
/// run, the row is reported, and the description names the file. A second
/// source beside it joins the provenance.
#[test]
fn the_store_config_enables_value_and_names_the_file() {
    let dir = tempfile::tempdir().unwrap();
    write_store_config(dir.path(), "version: 1\npreview:\n  - gql-value\n");
    {
        let db = common::env_seam::open(
            relate_test_support::uri(dir.path()),
            relate::OpenOptions::default(),
        );
        assert_eq!(preview_rows(&db), ["relate.preview.gql-value"]);
        let mut c = db.connect().unwrap();
        assert_eq!(rows(&mut c, "VALUE x = 1 RETURN x"), vec![vec![int(1)]]);
        assert_eq!(
            preview_description(&mut c),
            "The preview feature opt-in resolved at open; enabled by the store's relate.yaml."
        );
    }
    let both = common::env_seam::open(
        relate_test_support::uri(dir.path()),
        common::fixtures::preview_options(&[PreviewFeature::GqlValue]),
    );
    let mut c = both.connect().unwrap();
    assert_eq!(
        preview_description(&mut c),
        "The preview feature opt-in resolved at open; \
         enabled by the store's relate.yaml + the typed opt-in."
    );
}

/// The variable source: `RELATE_PREVIEW` is read once at open, so the
/// pin holds the env seam across the open and the description names the
/// variable.
#[test]
fn the_env_var_enables_value_and_names_itself() {
    let window = common::env_seam::EnvSeamWindow::pin(&[("RELATE_PREVIEW", "gql-value")]);
    let mut c = common::env_seam::open(":memory:", relate::OpenOptions::default())
        .connect()
        .unwrap();
    drop(window);
    assert_eq!(rows(&mut c, "VALUE x = 1 RETURN x"), vec![vec![int(1)]]);
    assert_eq!(
        preview_description(&mut c),
        "The preview feature opt-in resolved at open; enabled by RELATE_PREVIEW."
    );
}
