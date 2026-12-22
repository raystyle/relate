//! The key grammar the shared map-literal body runs under — the one
//! vocabulary point its call sites differ on, kept in this leaf (the
//! least-common-ancestor home for a grammar consumed by `expressions`,
//! `patterns`, `schema`, and `expressions::collections`).

use crate::token::TokenType;

/// The key grammar [`Parser::parse_map_literal`](super::Parser) runs
/// under. A `<map literal>` *expression* takes [`MapKeyGrammar::Name`]:
/// a Cypher map key is a name (an identifier, a keyword, or a backticked
/// name), and a quoted string-literal key (`RETURN {'a': 1}`) is a
/// syntax error, as in Neo4j. Pattern property maps
/// (`CREATE (n {...})`) and schema-DDL `OPTIONS {...}` maps keep
/// Relate's historical wider reading, [`MapKeyGrammar::NameOrString`],
/// which additionally accepts a quoted string-literal key.
#[derive(Clone, Copy)]
pub(in crate::parser) enum MapKeyGrammar {
    /// Keys are schema names only — the map-literal expression grammar.
    Name,
    /// Schema names plus quoted string-literal keys — the pattern
    /// property-map and `OPTIONS` map grammar.
    NameOrString,
}

impl MapKeyGrammar {
    /// True when a token of type `ty` can open a map key under this
    /// grammar. Any other token falls to the key-position rejection.
    pub(in crate::parser) fn accepts(self, ty: TokenType) -> bool {
        if ty.is_schema_name() {
            return true;
        }
        matches!(self, MapKeyGrammar::NameOrString) && ty == TokenType::String
    }

    /// The `expected …` text of the key-rejection error, naming what this
    /// grammar accepts.
    pub(in crate::parser) fn expected(self) -> &'static str {
        match self {
            MapKeyGrammar::Name => "expected map key (identifier)",
            MapKeyGrammar::NameOrString => "expected map key (identifier or string)",
        }
    }
}
