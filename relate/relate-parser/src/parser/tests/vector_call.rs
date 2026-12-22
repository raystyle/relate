//! The `vector()` call's argument list: the shared comma policy (ADR-0822).

use super::*;

/// A trailing comma is the same rejection it is in every other call's
/// argument list; the size-agnostic `vector()` grammar never admits one
/// (ADR-0822's two-argument form is a count, not a laxer list).
#[test]
fn test_vector_call_rejects_a_trailing_comma() {
    for q in [
        "RETURN vector([1.0], 1,) AS v",
        "RETURN vector([1.0], 1, FLOAT32,) AS v",
    ] {
        assert!(parse(q).is_err(), "{q} must be rejected");
    }
    parse_ok("RETURN vector([1.0], 1) AS v");
    parse_ok("RETURN vector([1.0], 1, FLOAT32) AS v");
}
