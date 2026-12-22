//! The pull side of the typed Query API v2 wire (ADR-0181): the
//! decoder itself is the facade's one tag table
//! ([`relate::typed_response_value`], ADR-0743) — shared with the
//! serve request fold so both sides of the wire read the same
//! per-tag policy — and this module is the pull path's contract pin:
//! the verbatim captured responses (`tests/fixtures/typed_wire.json`,
//! `neo4j:2026.09-enterprise` and `neo4j:5.26-enterprise`) decode to
//! the engine values the ADR-0181 table assigns, and every
//! unrepresentable value fails loudly through
//! [`crate::TypedWireError`] (element id and property key attached by
//! the caller, ADR-0181 item 7).
//!
//! The pull path's positional policy is the facade fold's: an
//! envelope is required at every cell and property position
//! (`TypedValueError::Untagged` otherwise) — a server that ignored
//! the typed `Accept` fails the pull instead of silently loading
//! untyped values.

#[cfg(test)]
mod tests;
