//! The pinned Neo4j CE error-text suffixes for the fixed-namespace tests
//! (testdata/ce-errors/neo4j-ce.json) and the authored texts the suites
//! pin (the conclude rule).

/// The 42NA9 family's one sentence — the single literal behind both
/// [`WITH_ON_SYSTEM_SUFFIX`] and [`CLAUSES_NOT_ALLOWED_ON_SYSTEM_PREFIX`]
/// (a macro so `concat!` can build the `WITH` spelling from it).
macro_rules! clauses_not_allowed_on_system {
    () => {
        "The following clauses are not allowed on a system database:"
    };
}

/// CE 42N17 suffix (ADR-0116 §4; testdata/ce-errors/neo4j-ce.json
/// `system_data_clause`).
pub const SYSTEM_CLAUSES_SUFFIX: &str = "The system database supports a restricted set of Cypher clauses. The supported clause structure for procedure calls is: CALL, YIELD, RETURN. YIELD and RETURN clauses are optional. The order of the clauses is fixed and each can only occur once.";
/// The conclude rule's refusal — the engine's 42N71-family spelling, the
/// family CE names "Query cannot conclude with CALL" (REL8-2594 pins the
/// result-returning subquery call beside the feeding tails and the
/// exporting-subquery arm). The allowed set the message itself states is
/// the boundary — a `RETURN`, a `FINISH`, an update, a unit subquery
/// call.
pub const MUST_CONCLUDE_SUFFIX: &str =
    "InvalidClauseComposition: query must conclude with RETURN, FINISH, an update, or a unit subquery";
/// CE 2026.09's composability text for a `WITH` around a
/// database-administration command on the `system` namespace, live-pinned
/// 2026-11-04 (ADR-0116 §4 completion; testdata/ce-errors/neo4j-ce.json
/// `use_system_show_databases_with`; wire 42001 /
/// Neo.ClientError.Statement.SemanticError, cause chain 42N17 → 42NA9).
pub const WITH_ON_SYSTEM_SUFFIX: &str = concat!(clauses_not_allowed_on_system!(), " WITH.");
/// The 42NA9 clauses-not-allowed prefix every composition spelling of that
/// family shares (`… WITH.` above, `… SHOW CONSTRAINTS.` for a `CALL`
/// composed with a per-database schema catalog — corpus
/// `CombineCommandsAndRegularCypher` "A system procedure combined with SHOW
/// CONSTRAINTS is rejected on the system database", 42NA9).
pub const CLAUSES_NOT_ALLOWED_ON_SYSTEM_PREFIX: &str = clauses_not_allowed_on_system!();
/// The composition-family token the 42001 syntax-class rejections carry —
/// `SHOW CURRENT GRAPH TYPE` beside another command on `system` (corpus
/// `CombineMultipleCommands` "Should fail to show current graph type
/// together with other commands on system database"), and the per-database
/// schema catalogs on `system` — as the engine spells it
/// (`ce_messages::graph_type_composed_on_system_database`).
pub const NOT_ALLOWED_ON_SYSTEM_DATABASE_TOKEN: &str =
    "InvalidClauseComposition: NotAllowedOnSystemDatabase";
/// CE 2026.09's 42N79 auto-routing text, live-pinned 2026-11-04 (ADR-0116
/// §2 amendment; testdata/ce-errors/neo4j-ce.json
/// `use_neo4j_show_databases`; Neo.ClientError.Statement.SyntaxError).
pub const USE_WITH_ADMIN_SUFFIX: &str =
    "The `USE` clause is not required for administration commands. \
     Retry your query without the `USE` clause, and it will be routed automatically.";
/// CE's off-system 51N28 text, live-verified 2026-10 (ADR-0590;
/// Neo.ClientError.Statement.NotSystemDatabaseError). The refused command
/// is appended by the caller.
pub const NEEDS_SYSTEM_DATABASE_SUFFIX: &str =
    "This is an administration command and it should be executed against the system database: ";

/// CE 42NA7 text (ADR-0116 §3, §7; testdata/ce-errors/neo4j-ce.json
/// `byelementid_unknown`): an element id naming no database, echoed inside
/// CE's backticks — the one spelling the `USE` routing suite and the
/// hidden-namespace assertion share.
pub fn element_id_no_namespace_suffix(id: &str) -> String {
    format!(
        "No database is corresponding to `graph.byElementId({id})`. Verify that the elementId is correct."
    )
}
