//! The load crate's shared test fixtures, one module per family: `wire`
//! reads the captured typed Query API v2 bodies (typed_roundtrip's
//! suite), `push` holds the push scenarios' store/opts/report fixtures
//! (the `push` and `push_wire` suites). Each test binary includes this
//! module and uses one family.
pub(crate) mod push;
pub(crate) mod wire;
