//! Canonical built-in procedure signature registry: the single table of
//! argument/return-column names and types for every procedure the engine
//! executes or lists.
//!
//! Five consumers share this table so they cannot drift apart (e.g. the
//! vector `query` argument typed `ANY` in one place and `LIST<FLOAT>` in
//! another):
//!
//! - `exec::procedure_rows::builtin_procedure_rows` — the executor's `CALL`
//!   dispatch (arg names/types, yield columns, arity, and the rows);
//! - `relate::Database`'s compile-time `validate_calls` (same shapes);
//! - `relate`'s namespace write classification (`writes`, ADR-0116 §4);
//! - `show_catalog::procedure_catalog_rows` — the `SHOW PROCEDURES` catalog
//!   (CIP-84/CIP-113/CIP-157 display, which additionally reads the
//!   description/mode/deprecation fields);
//! - `procedure_gate::procedure_preview_feature` — the preview-feature
//!   mapping of the `db.ontology.*` family (ADR-0378).

use crate::catalog_meta::{DeprecatedBy, ProcArgMeta};

/// Which row producer a row-declaring executable signature carries: the
/// registry owns the fact, so a signature that declares return columns but
/// names no producer cannot be written without the table saying so, and the
/// producer table cannot drift into a second name-keyed list.
///
/// The variants are listed in the same order as their arms in the `produce`
/// dispatch (`exec::procedure_rows`); keeping the two in step is a
/// readability convention, not an enforced invariant.
///
/// Crate-internal: no reader outside this crate names a producer, matching
/// `args`/`returns`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum RowProducer {
    ApocAlgoDijkstra,
    TxGetMetaData,
    /// A void signature's producer: runs per bound row for its effect.
    TxSetMetaData,
    DbmsComponents,
    DbPing,
    DbCheckpoint,
    DbAwaitIndex,
    DbLabels,
    DbRelationshipTypes,
    DbPropertyKeys,
    DbInfo,
    DbmsInfo,
    DbmsShowCurrentUser,
    DbmsConfig,
    DbmsLicenseAgreementDetails,
    DbmsListCapabilities,
    FulltextAnalyzers,
    DbStatsRetrieve,
    SchemaNodeTypeProperties,
    SchemaRelTypeProperties,
    SchemaVisualization,
    ApocMetaSchema,
}

/// Catalog-rendered execution mode (`SHOW PROCEDURES`'s `mode` column).
/// Separate from [`ProcWriteEffect`]: DBMS-mode entries such as
/// `dbms.components` and `tx.setMetaData` are not graph/catalog writes,
/// and catalog-only WRITE entries cannot execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcMode {
    Read,
    Write,
    Schema,
    Dbms,
}

impl ProcMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "READ",
            Self::Write => "WRITE",
            Self::Schema => "SCHEMA",
            Self::Dbms => "DBMS",
        }
    }
}

/// How `CALL` executes a registered built-in signature.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ProcDispatch {
    /// Listing-only catalog inventory row (CIP-84/CIP-113/CIP-157); not callable.
    CatalogOnly,
    /// Answered by a built-in [`RowProducer`] arm in `exec::procedure_rows`.
    RowProducer(RowProducer),
    /// Executable void procedure with no rows (`db.awaitIndexes`, `db.createLabel`).
    VoidNoOp,
    /// Front-end rewritten compatibility callable (ADR-0699; `relate_front::compat_callables`).
    CompatRewritten,
    /// Diverted to a dedicated executor (`divert_call`: `db.ontology.*`, vector/fulltext queries).
    Diverted,
}

/// What a `CALL` mutates — the write classification read by namespace gates
/// (ADR-0116 §4), zero-effect tracking (ADR-0402), file checkpoints (ADR-0839),
/// and store-level ontology commits (ADR-0120 §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcWriteEffect {
    /// Does not mutate graph, catalog, or store files.
    None,
    /// Writes store files without mutating graph or catalog (`db.checkpoint`, ADR-0839).
    Files,
    /// Mutates graph or catalog in the transaction overlay (ADR-0116 §4).
    Graph,
    /// Performs its own store-level commit (`db.ontology.set`/`drop`, ADR-0120 §3).
    StoreLevel,
}

impl ProcWriteEffect {
    pub(crate) const fn writes_store(self) -> bool {
        matches!(self, Self::Graph | Self::StoreLevel)
    }

    pub(crate) const fn writes_any(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) const fn is_store_level(self) -> bool {
        matches!(self, Self::StoreLevel)
    }
}

/// Static signature and catalog metadata of a built-in procedure.
pub struct ProcSignature {
    pub name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) mode: ProcMode,
    pub(crate) works_on_system: bool,
    pub(crate) admin: bool,
    pub(crate) args: &'static [ProcArgMeta],
    pub(crate) returns: &'static [ProcArgMeta],
    pub deprecated_by: Option<DeprecatedBy>,
    pub(crate) listed: bool,
    pub(crate) dispatch: ProcDispatch,
    pub(crate) write_effect: ProcWriteEffect,
}

impl ProcSignature {
    /// Listed, executable read-mode procedure; `mode` is the catalog rendering
    /// while [`ProcWriteEffect`] controls write routing independently.
    pub(crate) const fn read(name: &'static str) -> Self {
        Self {
            name,
            description: "",
            mode: ProcMode::Read,
            works_on_system: false,
            admin: false,
            args: &[],
            returns: &[],
            deprecated_by: None,
            listed: true,
            dispatch: ProcDispatch::VoidNoOp,
            write_effect: ProcWriteEffect::None,
        }
    }

    pub(crate) const fn dbms(name: &'static str) -> Self {
        let mut sig = Self::read(name);
        sig.mode = ProcMode::Dbms;
        sig
    }

    pub(crate) const fn write(name: &'static str) -> Self {
        let mut sig = Self::read(name);
        sig.mode = ProcMode::Write;
        sig
    }

    pub(crate) const fn schema(name: &'static str) -> Self {
        let mut sig = Self::read(name);
        sig.mode = ProcMode::Schema;
        sig
    }

    pub(crate) const fn rows(mut self, rows: RowProducer) -> Self {
        self.dispatch = ProcDispatch::RowProducer(rows);
        self
    }

    pub(crate) const fn compat_rewritten(mut self) -> Self {
        self.dispatch = ProcDispatch::CompatRewritten;
        self
    }

    pub(crate) const fn diverted(mut self) -> Self {
        self.dispatch = ProcDispatch::Diverted;
        self
    }

    pub(crate) const fn works_on_system(mut self) -> Self {
        self.works_on_system = true;
        self
    }

    pub(crate) const fn described(mut self, description: &'static str) -> Self {
        self.description = description;
        self
    }

    pub(crate) const fn admin(mut self) -> Self {
        self.admin = true;
        self
    }

    pub(crate) const fn writes(mut self) -> Self {
        self.write_effect = ProcWriteEffect::Graph;
        self
    }

    pub(crate) const fn writes_files(mut self) -> Self {
        self.write_effect = ProcWriteEffect::Files;
        self
    }

    pub(crate) const fn store_level(mut self) -> Self {
        self.write_effect = ProcWriteEffect::StoreLevel;
        self
    }

    pub(crate) const fn args(mut self, args: &'static [ProcArgMeta]) -> Self {
        self.args = args;
        self
    }

    pub(crate) const fn returns(mut self, returns: &'static [ProcArgMeta]) -> Self {
        self.returns = returns;
        self
    }

    pub(crate) const fn deprecated_by(mut self, by: DeprecatedBy) -> Self {
        self.deprecated_by = Some(by);
        self
    }

    pub(crate) const fn catalog_only(mut self) -> Self {
        self.dispatch = ProcDispatch::CatalogOnly;
        self
    }

    pub(crate) const fn listed(mut self, listed: bool) -> Self {
        self.listed = listed;
        self
    }
}

impl ProcSignature {
    pub const fn is_executable(&self) -> bool {
        matches!(
            self.dispatch,
            ProcDispatch::RowProducer(_)
                | ProcDispatch::VoidNoOp
                | ProcDispatch::CompatRewritten
                | ProcDispatch::Diverted
        )
    }

    pub(crate) const fn row_producer(&self) -> Option<RowProducer> {
        match self.dispatch {
            ProcDispatch::RowProducer(producer) => Some(producer),
            ProcDispatch::CatalogOnly
            | ProcDispatch::VoidNoOp
            | ProcDispatch::CompatRewritten
            | ProcDispatch::Diverted => None,
        }
    }

    pub const fn writes_store(&self) -> bool {
        self.write_effect.writes_store()
    }

    pub const fn is_store_level(&self) -> bool {
        self.write_effect.is_store_level()
    }

    /// Number of leading parameters without a default — the minimum arity a
    /// `CALL` may pass. (`args` lists required parameters first.)
    pub fn required_args(&self) -> usize {
        self.args.iter().take_while(|a| a.default.is_none()).count()
    }

    /// The formal parameters as `(name, declared type)` pairs, required
    /// parameters first — a caller outside this crate's view of `args`
    /// (`ProcArgMeta` is crate-internal). The compile-time `CALL`
    /// validation reads this.
    pub fn parameters(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        self.args.iter().map(|arg| (arg.name, arg.type_str))
    }

    /// The `YIELD` column names, in signature order — a caller outside this
    /// crate's view of `returns`.
    pub fn return_columns(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.returns.iter().map(|ret| ret.name)
    }

    /// Whether the procedure produces no rows — a unit procedure such as
    /// `tx.setMetaData`, `db.createLabel` or `db.awaitIndexes` declares no
    /// return columns. The one void fact: the clause engine's terminal-call
    /// check and the row-producer dispatch both read it instead of each
    /// re-deriving it from `returns`.
    pub(crate) fn is_void(&self) -> bool {
        self.returns.is_empty()
    }
}

mod proc_type;
mod signatures;

pub use proc_type::{kind_matches_proc_type, proc_argument_type_detail};
pub(crate) use proc_type::{matches_normalized_type, normalize_proc_type};
pub use signatures::BUILTIN_PROCEDURE_SIGNATURES;

/// Looks up a built-in procedure signature by name, case-sensitively.
/// Casing sensitivity: built-in *function* names are
/// case-insensitive, but built-in *procedure* names are case-sensitive --
/// `CALL DB.LABELS()` is an UnknownProcedure error, only the exact declared
/// casing (`CALL db.labels()`) resolves. The validator must agree.
pub fn builtin_procedure_signature(name: &str) -> Option<&'static ProcSignature> {
    BUILTIN_PROCEDURE_SIGNATURES
        .iter()
        .find(|sig| sig.name == name)
}

/// Whether the procedure behind `name` declares no return columns — the one
/// void-procedure fact, so the `CALL` contract validator and the
/// redundant-`OPTIONAL` notification detector cannot drift.
///
/// `registered` is the caller's own lookup of a user-registered procedure,
/// which shadows the built-in: it answers from its `yield_names`, the
/// built-in from the one signature table. A name that is neither is not a
/// procedure, and is not void.
pub fn is_void_procedure(registered: Option<&crate::graph::Procedure>, name: &str) -> bool {
    if let Some(procedure) = registered {
        return procedure.yield_names.is_empty();
    }
    builtin_procedure_signature(name).is_some_and(ProcSignature::is_void)
}

/// Whether `name` names one of the `db.ontology.*` procedures (ADR-0121 as
/// amended by ADR-0227). Derived from the one table so the facade's
/// compile-time gates (no-mixed-writes, transaction-mixing, target
/// namespace) and the executor's `CALL` dispatch cannot drift apart.
pub fn is_ontology_procedure(name: &str) -> bool {
    builtin_procedure_signature(name)
        .is_some_and(|signature| signature.name.starts_with("db.ontology."))
}

/// Whether `name` names a `db.ontology.*` write procedure (`set`, `drop`,
/// `apply` — ADR-0121 as amended by ADR-0227): registered with the
/// prefix AND flagged `writes`, both read from the one table.
pub fn is_ontology_write_procedure(name: &str) -> bool {
    is_ontology_procedure(name) && call_writes_store(name)
}

/// The one name of the checkpoint procedure (ADR-0557). The executor only
/// answers its rows; the checkpoint itself is the facade's store-level act
/// (`relate::Database::checkpoint`), run before the statement executes, so
/// the facade's gate and dispatch and this registry row key on one name.
pub const CHECKPOINT_PROCEDURE: &str = "db.checkpoint";

pub fn is_ontology_store_op(name: &str) -> bool {
    is_ontology_procedure(name)
        && builtin_procedure_signature(name).is_some_and(ProcSignature::is_store_level)
}

pub fn call_is_write(graph: &crate::graph::Graph, name: &str) -> bool {
    graph.has_procedure(name)
        || builtin_procedure_signature(name)
            .is_some_and(|signature| signature.write_effect.writes_any())
}

pub(crate) fn call_writes_store(name: &str) -> bool {
    builtin_procedure_signature(name).is_some_and(ProcSignature::writes_store)
}

/// The replacement when `name` resolves to a deprecated built-in procedure,
/// `None` otherwise; the procedure-side twin of
/// [`crate::function_registry::builtin_function_deprecation`] and the one
/// lookup the query-notification detector reads. The registry's
/// `deprecated_by` field is the whole deprecation fact — `None` means not
/// deprecated — so the lookup is a field read, never a bridge between two
/// flags.
pub fn builtin_procedure_deprecation(name: &str) -> Option<DeprecatedBy> {
    builtin_procedure_signature(name)?.deprecated_by
}

#[cfg(test)]
mod tests;
