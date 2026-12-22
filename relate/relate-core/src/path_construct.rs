//! The `PATH [ ... ]` constructor grammar contract shared by the front-end
//! validator, the static-input type table, and the executor's runtime
//! backstop (ADR-0872).

/// The one spelling of `PATH [ ... ]`'s arity requirement — the bare detail,
/// without the `SyntaxError` class token, which each layer composes
/// ([`crate::Error::syntax`] in the executor, `EngineError::semantic` in the
/// front end; matching the [`crate::FUNCTION_REQUIRES_ONE_ARGUMENT`]
/// convention).
pub const PATH_CONSTRUCT_ARITY: &str =
    "PATH [ ... ] requires an odd number of at least three elements (node, relationship, ..., node)";

/// Whether `len` satisfies `PATH [ ... ]`'s element-count rule: odd and at
/// least three (`node, relationship, ..., node`, ADR-0872).
pub const fn is_valid_path_construct_arity(len: usize) -> bool {
    len >= 3 && !len.is_multiple_of(2)
}

/// Whether the 0-based `position` of a `PATH [n1, r1, n2, ...]` element expects
/// a `Node` (`true`, even positions) or a `Relationship` (`false`, odd
/// positions) — shared by static typing and executor evaluation (ADR-0872).
pub const fn path_element_is_node(position: usize) -> bool {
    position.is_multiple_of(2)
}

/// The expected Cypher type name for the 0-based `position` of a
/// `PATH [n1, r1, n2, ...]` element (`"Node"` at even positions,
/// `"Relationship"` at odd positions) — the one spelling shared by static
/// typing and executor evaluation (ADR-0872).
pub const fn path_element_expected_name(position: usize) -> &'static str {
    if path_element_is_node(position) {
        crate::typename::NODE_CAMEL_NAME
    } else {
        crate::typename::RELATIONSHIP_CAMEL_NAME
    }
}
