//! The captured typed Query API v2 bodies (ADR-0181) the load crate's
//! typed-wire integration tests share. The fixture
//! `fixtures/typed_wire.json` is owned by this crate and embedded at
//! compile time, so the test binaries call [`body_json`] / [`body`]
//! instead of re-inlining the fixture path and index chain. The fixture is parsed once ([`FIXTURE`]); a lookup that
//! misses panics naming both keys rather than silently serving `null`.

// Each test binary compiles the common modules and uses one family, so a
// helper dead in one binary is not dead in the crate.
#![allow(dead_code)]

use std::sync::LazyLock;

use serde_json::Value as Json;

/// The captured typed Query API v2 fixture (ADR-0181), embedded at compile
/// time and parsed once.
static FIXTURE: LazyLock<Json> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../fixtures/typed_wire.json"))
        .expect("the typed wire fixture parses")
});

/// One captured body for `image` (a `servers` key such as
/// `"neo4j:2026.09-enterprise"`) and `which` (`"mappable"`,
/// `"mappable_v1_1"`, `"unmappable"`), as the parsed JSON. A missing or
/// misspelled key panics here, naming both keys, instead of serving `null`.
pub(crate) fn body_json(image: &str, which: &str) -> Json {
    let body = &FIXTURE["servers"][image][which];
    assert!(
        !body.is_null(),
        "no captured body for servers[{image:?}][{which:?}]"
    );
    body.clone()
}

/// [`body_json`] serialized as the loopback response body.
pub(crate) fn body(image: &str, which: &str) -> String {
    body_json(image, which).to_string()
}
