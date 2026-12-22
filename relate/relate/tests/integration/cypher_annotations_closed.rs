//! The `cypher-annotations` preview gate, CLOSED side (ADR-0371, CIP-281):
//! without the opt-in `@` is the parser's own unexpected-character syntax
//! error -- the gate sits at the lexer, so the disabled form is not the
//! authored preview error.
//!
//! The enabled side (`cypher_annotations_gate.rs`) opts in per connection,
//! and no file in this binary sets `RELATE_PREVIEW` (the merge script keeps
//! setters separate), so the two sides share this process safely.

use crate::common;

use common::fixtures::connection;

#[test]
fn an_annotation_needs_the_opt_in() {
    let mut c = connection();
    for query in [
        "@profile() RETURN 1",
        "@a(name: \"x\", type: 2) MATCH (n) RETURN n",
    ] {
        let error = c.query(query).expect_err(query).to_string();
        assert!(
            error.contains("unexpected character: @"),
            "{query}: {error}"
        );
    }
}

#[test]
fn an_unannotated_query_is_unchanged() {
    let mut c = connection();
    c.query("RETURN 1 AS x").unwrap();
}
