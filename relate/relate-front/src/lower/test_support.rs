//! Shared test helpers for `lower` unit test modules.

use super::lower_statement;
use relate_ir as mdb;
use relate_parser as cl;

pub(super) fn lower(query: &str) -> mdb::Query {
    lower_statement(&cl::parse(query).expect("parse")).expect("lower")
}

pub(super) fn last_return_items(query: &str) -> Vec<mdb::Projection> {
    let lowered = lower(query);
    let Some(mdb::Clause::Return { items, .. }) = lowered.parts[0].clauses.last() else {
        panic!("expected a final RETURN in `{query}`");
    };
    items.clone()
}
