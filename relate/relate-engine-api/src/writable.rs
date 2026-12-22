//! The writable extension of the query engine: what a write engine drives.

use relate_core::Result;

use crate::export::{GraphExport, GraphImport};
use crate::query::{QueryEngine, StatementContext};
use crate::redo::RedoOp;

/// A write the facade has already planned. `scratch` is the engine's
/// private transaction state.
pub struct WriteRequest<'a, S> {
    pub scratch: &'a mut S,
    pub statement: StatementContext<'a>,
}

/// A query engine Relate writes through. It adds the transaction scratch,
/// the redo contract, version coordination, and the graph export and
/// import the write engine checkpoints and recovers through.
pub trait WritableQueryEngine: QueryEngine + GraphExport + GraphImport {
    /// Private transaction scratch. Not shared across engines.
    type Scratch;

    fn gc_versions(&self);
    fn snapshot_pinned(&self) -> bool;
    fn apply_redo(&self, ops: Vec<RedoOp>, commit_ts: u64) -> Result<()>;
    fn validate_redo_group(&self, records: &[(&[RedoOp], u64)]) -> Result<()>;
    fn execute_write(&self, request: WriteRequest<'_, Self::Scratch>) -> Result<Self::Output>;
    fn take_redo(&self, scratch: &mut Self::Scratch) -> Vec<RedoOp>;
}
