//! The Cypher keyword for a parser [`Clause`] or a planner IR
//! [`relate_ir::Clause`]. Lives in the planner so the namespace rules
//! ([`crate::namespaces`]) and the facade's `EXPLAIN` renderer share one
//! table and report identical clause names.

use relate_parser::Clause;

/// The Cypher clause keyword(s) for any parser [`Clause`] — e.g. `"MATCH"`,
/// `"SHOW INDEXES"`. The table lives beside the enum
/// ([`relate_parser::Clause::keyword`]); this keeps the planner's
/// existing public path.
pub fn clause_keyword(clause: &Clause) -> &'static str {
    clause.keyword()
}

/// The Cypher clause keyword(s) for a planner IR [`relate_ir::Clause`]
/// — e.g. `"MATCH"`, `"LOAD CSV"`. Exhaustive over the IR enum; `Catalog`
/// delegates to [`clause_keyword`] so catalog names come from the parser
/// table.
pub(crate) fn ir_clause_keyword(clause: &relate_ir::Clause) -> &'static str {
    use relate_ir::Clause as Ir;
    match clause {
        Ir::Catalog(command) => clause_keyword(command),
        Ir::Match { .. } => "MATCH",
        Ir::Create { .. } => "CREATE",
        Ir::Merge { .. } => "MERGE",
        Ir::Call { .. } => "CALL",
        Ir::Delete { .. } => "DELETE",
        Ir::Set { .. } => "SET",
        Ir::Remove { .. } => "REMOVE",
        Ir::With { .. } => "WITH",
        Ir::Unwind { .. } => "UNWIND",
        Ir::Return { .. } => "RETURN",
        Ir::CreateIndex { .. } => "CREATE INDEX",
        Ir::DropIndex { .. } => "DROP INDEX",
        Ir::ShowIndexes => "SHOW INDEXES",
        Ir::Finish => "FINISH",
        Ir::LoadCsv { .. } => "LOAD CSV",
        Ir::CallSubquery { .. } => "CALL",
        Ir::Conditional { .. } => "WHEN",
        Ir::Foreach { .. } => "FOREACH",
        Ir::Use { .. } => "USE",
    }
}

/// The read/write/schema class of a planner IR clause — the ONE home of
/// the schema-vs-write split the namespace gates ([`crate::namespaces`])
/// and the query-type classifier ([`crate::query_type`]) share through the
/// access fold ([`crate::access`]). Catalog DDL — index, constraint and
/// graph-type commands — is [`ClauseClass::Schema`] in either its IR or
/// `Catalog` form; `ALTER DATABASE` and the plain data-write variants are
/// [`ClauseClass::Write`] (ADR-0447: a graph type is schema, so a read tool
/// refuses it and a DDL tool admits it). CALL, CALL { … } and
/// WHEN/ELSE are [`ClauseClass::Read`] here: the consumers classify those
/// differently by design — `validate.rs` rejects writes in subquery
/// expressions (inspecting CALL bodies), the access fold classifies a
/// top-level CALL { … } by its body (ADR-0820).
///
/// [`clause_mutates_store`] is the published per-clause reading of this
/// table; the table itself (this enum and [`clause_class`]) stays
/// crate-private, so the classification has one exported answer instead of
/// two spellings of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClauseClass {
    Read,
    Write,
    Schema,
}

/// Whether the clause is pure routing: a `USE` positions the statement's
/// graph and produces nothing — every composition rule that counts a
/// part's substantive clauses (the DDL-standalone rule, the terminal
/// check) drops it, and the `USE` placement rule counts only it.
pub(crate) fn clause_is_routing(clause: &relate_ir::Clause) -> bool {
    matches!(clause, relate_ir::Clause::Use { .. })
}

/// A part's substantive clauses: every clause but routing
/// ([`clause_is_routing`]). The one count the composition rules read —
/// the DDL-standalone rule and the standalone call form alike.
pub(crate) fn query_clause_count(part: &[relate_ir::Clause]) -> usize {
    part.iter()
        .filter(|clause| !clause_is_routing(clause))
        .count()
}

/// The part's one substantive clause, when it is exactly one —
/// [`query_clause_count`]'s filter (routing `USE`s do not count). The
/// standalone call shape reads it: a part whose sole substantive clause
/// IS a `CALL` holds the whole-statement standalone call, and any other
/// sole clause (a lone `WHEN`, `FOREACH` or naked `CALL { … }` statement)
/// does not.
pub(crate) fn sole_query_clause(part: &[relate_ir::Clause]) -> Option<&relate_ir::Clause> {
    let mut query_clauses = part.iter().filter(|clause| !clause_is_routing(clause));
    let sole = query_clauses.next()?;
    query_clauses.next().is_none().then_some(sole)
}

/// The grammar-ending DDL family: the commands whose own grammar ends at
/// its `OPTIONS`/EOF, so no continuation may follow them. Membership is
/// decided here, explicitly — not through `clause_class`, which is the
/// *access* classification and puts `ALTER DATABASE` in `Write`:
///
/// - every `ClauseClass::Schema` clause, whichever AST carries it (the
///   rich `Catalog` DDL commands and the compact `CreateIndex`/
///   `DropIndex`);
/// - `ALTER DATABASE` (and its `AlterCurrentGraphType` kin already land
///   in `Schema`), a database-alteration command whose grammar ends the
///   same way — live 2026.10.1 rejects `ALTER DATABASE … FINISH`, `…
///   WITH …` and `… RETURN …` as parse errors (probed 2026-11-08).
///
/// The compact `ShowIndexes` spelling is explicitly **not** a member: it
/// is `ClauseClass::Read` and projects rows, so the SHOW family composes.
/// The SHOW commands that *are* database-administration queries
/// (`SHOW DATABASES` et al., ADR-0116) compose too — including
/// `YIELD … RETURN` and UNION arms — so they are not members either. The
/// standalone rule ([`crate::validate`]) reads this one answer instead of
/// assembling the family at its use site.
pub fn clause_is_ddl_command(clause: &relate_ir::Clause) -> bool {
    use relate_ir::Clause as Ir;
    clause_class(clause) == ClauseClass::Schema
        || matches!(
            clause,
            Ir::Catalog(command) if matches!(
                command.as_ref(),
                relate_parser::Clause::AlterDatabase(_)
            )
        )
}

/// The family that cannot appear in a `UNION` arm. Two members by two
/// reasons: the DDL family (grammar-ending — see
/// [`clause_is_ddl_command`]), and the compact `ShowIndexes` spelling,
/// which is `Read` and row-projecting yet still cannot join a UNION —
/// the pre-composability spelling's own limit, retained from the rule
/// this predicate replaced. The rich SHOW commands compose, including in
/// UNION arms (`SHOW DATABASES … UNION …` is legal, pinned in
/// `namespaces`); their per-command UNION limits are not this rule's.
pub(crate) fn clause_cannot_join_union(clause: &relate_ir::Clause) -> bool {
    use relate_ir::Clause as Ir;
    clause_is_ddl_command(clause) || matches!(clause, Ir::ShowIndexes)
}

/// Whether the clause only feeds the row stream forward — the interior
/// `MATCH`/`WITH`/`UNWIND` and the routing `USE`: no statement result of
/// its own, no store mutation. The one NAME of the feeding family: the
/// membership itself is spelled once, as the create-only gate's
/// `Neutral` arm ([`clause_create_only_role`], compile-forced when the
/// IR grows a variant), and this classification is the reading every
/// other consumer of the family uses — the conclude rule's per-part
/// check (a part ending in a feeding clause is refused wherever it
/// sits) — so the list is never re-derived at a use site.
pub(crate) fn clause_feeds_stream(clause: &relate_ir::Clause) -> bool {
    clause_create_only_role(clause) == CreateOnlyRole::Neutral
}

/// The 42N71 allowed-conclusion verdict for one clause at a UNION arm's
/// conclusion — the COUNT-body distinct-UNION arm rule's IR half
/// (REL8-2678, live 2026.10.2): `Some(keyword)` names the clause when it
/// cannot conclude an arm — the feeding family,
/// [`clause_feeds_stream`]'s one membership — for the caller's refusal;
/// `None` when it may (the list the refusal's message states: a RETURN,
/// a FINISH, an update clause, a unit subquery call, a procedure call).
/// The parser-AST half of the family is
/// `relate_parser::first_refused_arm_conclusion` (the fold over the
/// parser-AST twin this module keeps private), and the refusal's one
/// message spelling is `relate_parser::error::conclusion_refusal_message`
/// — each AST
/// carries its own table of the family, the crate boundary forbidding
/// one shared spelling. Published for the executor's COUNT-body
/// defense-in-depth scan (`admit_count_union_shapes`): the seam a
/// hand-built body reaches reads this one verdict, so it refuses
/// exactly as the parser's COUNT-site screen and the front's validate
/// battery refuse parsed text.
pub fn refused_arm_conclusion(clause: &relate_ir::Clause) -> Option<&'static str> {
    clause_feeds_stream(clause).then(|| ir_clause_keyword(clause))
}

/// Whether the clause is a result-returning, unbatched `CALL { … }` —
/// the one body-dependent clause fact, on the IR kit's unit answer
/// ([`relate_ir::Query::projects_columns`], ADR-0740's naming verdict)
/// and the crate's one batched spelling ([`clause_is_in_transactions`];
/// ADR-0210 §2 gives the concluding batched call its own projection
/// semantics, so it is never this shape). The conclude rule reads it for
/// a query's own conclusion only — the statement's final clause
/// (REL8-2594: live Neo4j refuses "Query cannot conclude with CALL … a
/// unit subquery call …") and a `WHEN`/`ELSE` arm body's (the arm's
/// return/update discipline, live-probed); upstream's acceptance corpus
/// pins the opposite for every other position — a `UNION` arm and a
/// nested `CALL { … }` body may end in an exporting call — so the
/// chain driver scopes the refusal, never this predicate's consumer.
pub(crate) fn clause_is_result_subquery(clause: &relate_ir::Clause) -> bool {
    matches!(
        clause,
        relate_ir::Clause::CallSubquery { query, .. }
            if !clause_is_in_transactions(clause) && query.projects_columns()
    )
}

/// Classify one parser catalog command — the `Ir::Catalog` arm of
/// [`clause_class`], and so the one home for that arm's table: the published
/// [`clause_mutates_store`] reads this classification rather than a second
/// list of catalog commands.
fn catalog_command_class(command: &relate_parser::Clause) -> ClauseClass {
    use relate_parser::Clause as C;
    match command {
        C::CreateIndex(_)
        | C::DropIndex(_)
        | C::CreateConstraint(_)
        | C::DropConstraint(_)
        | C::CreateGraphType(_)
        | C::AlterCurrentGraphType(_) => ClauseClass::Schema,
        // Catalog writes the namespace gate already treats as writes; a
        // database command is administration, not a schema definition.
        C::AlterDatabase(_) => ClauseClass::Write,
        // The SHOW family and the other read-only commands. The plain
        // data-write variants (Create/Merge/Delete/Set/Remove/Foreach/
        // LoadCSV) are Read in `Catalog` form: the front-end lowers them
        // to the native IR variants classified below, so this arm only
        // ever sees catalog/admin commands in practice — the
        // classification is preserved, not widened.
        C::Match(_)
        | C::Create(_)
        | C::Merge(_)
        | C::Delete(_)
        | C::Set(_)
        | C::Remove(_)
        | C::Return(_)
        | C::With(_)
        | C::Unwind(_)
        | C::Foreach(_)
        | C::LoadCSV(_)
        | C::CallSubquery(_)
        | C::CallProcedure(_)
        | C::ShowFunctions(_)
        | C::ShowConstraints(_)
        | C::ShowIndexes(_)
        | C::ShowDatabases(_)
        | C::ShowRoles(_)
        | C::ShowServers(_)
        | C::ShowUsers(_)
        | C::ShowProcedures(_)
        | C::ShowSettings(_)
        | C::ShowTransactions(_)
        | C::TerminateTransactions(_)
        | C::Use(_)
        | C::Finish(_)
        | C::StandaloneOrderBy(_)
        | C::Conditional(_)
        | C::ShowGraphType(_)
        | C::ShowCurrentGraphType(_) => ClauseClass::Read,
    }
}

/// Whether the clause is a `TERMINATE TRANSACTIONS` command.
pub fn clause_terminates_transactions(clause: &relate_ir::Clause) -> bool {
    matches!(
        clause,
        relate_ir::Clause::Catalog(c) if matches!(**c, relate_parser::Clause::TerminateTransactions(_))
    )
}

/// Whether `plan` contains a `TERMINATE TRANSACTIONS` clause, walked through
/// the canonical plan descent. Refused in READ access mode (ADR-0742).
pub fn plan_terminates_transactions(plan: &crate::LogicalPlan) -> bool {
    crate::plan_any_clause(plan, &mut clause_terminates_transactions)
}

/// Classify one IR clause; see [`ClauseClass`] for the rules.
///
/// Both matches are exhaustive on purpose — no `_ =>` fallback — so a
/// new IR variant or a new parser command routed through `Ir::Catalog`
/// is a compile error here instead of silently classifying as
/// [`ClauseClass::Read`] (which would let a write reach a read-only
/// namespace undetected).
pub(crate) fn clause_class(clause: &relate_ir::Clause) -> ClauseClass {
    use relate_ir::Clause as Ir;
    match clause {
        Ir::Catalog(command) => catalog_command_class(command.as_ref()),
        Ir::CreateIndex { .. } | Ir::DropIndex { .. } => ClauseClass::Schema,
        Ir::Create { .. }
        | Ir::Merge { .. }
        | Ir::Delete { .. }
        | Ir::Set { .. }
        | Ir::Remove { .. }
        | Ir::LoadCsv { .. }
        | Ir::Foreach { .. } => ClauseClass::Write,
        // CALL, CALL { … } and WHEN/ELSE are Read AT THIS LAYER: the
        // consumers classify them by design — the access fold
        // ([`crate::access`]) classifies a top-level CALL via the
        // write-procedure predicate and recurses into CALL { … } / WHEN
        // bodies, and `validate.rs` rejects writes in subquery
        // expressions.
        Ir::Match { .. }
        | Ir::Call { .. }
        | Ir::With { .. }
        | Ir::Unwind { .. }
        | Ir::Return { .. }
        | Ir::ShowIndexes
        | Ir::Finish
        | Ir::CallSubquery { .. }
        | Ir::Conditional { .. }
        | Ir::Use { .. } => ClauseClass::Read,
    }
}

/// Whether `clause` projects statement rows of its own: a `RETURN`, a
/// row-producing catalog command (the SHOW family and
/// `TERMINATE TRANSACTIONS`), `MATCH`/`WITH`/`UNWIND`/`CALL { … }`/`WHEN`
/// and every other read clause do; a data write, `FINISH` and schema/admin
/// DDL do not. The one published per-clause answer to "does this clause
/// produce rows?", beside [`clause_mutates_store`] and read by the
/// executor's `CALL { … }` merge policy and NEXT-stage seeding policy, so
/// no consumer keeps a second list of write clauses.
///
/// The catalog arm delegates to `relate_front`'s
/// [`is_catalog_clause`](relate_front::show_columns::is_catalog_clause)
/// — the catalog command table's one row answer — rather than re-listing
/// the SHOW family here.
pub fn clause_projects_rows(clause: &relate_ir::Clause) -> bool {
    use relate_ir::Clause as Ir;
    match clause {
        Ir::Catalog(command) => relate_front::show_columns::is_catalog_clause(command.as_ref()),
        Ir::Finish
        | Ir::Create { .. }
        | Ir::Merge { .. }
        | Ir::Delete { .. }
        | Ir::Set { .. }
        | Ir::Remove { .. }
        | Ir::Foreach { .. }
        | Ir::CreateIndex { .. }
        | Ir::DropIndex { .. } => false,
        Ir::Match { .. }
        | Ir::Call { .. }
        | Ir::With { .. }
        | Ir::Unwind { .. }
        | Ir::Return { .. }
        | Ir::ShowIndexes
        | Ir::LoadCsv { .. }
        | Ir::CallSubquery { .. }
        | Ir::Conditional { .. }
        | Ir::Use { .. } => true,
    }
}

/// Whether `clause` is a mutation operator against the store — the ONE
/// published per-clause answer to "does this clause write?", read by the
/// namespace gates, `validate.rs`'s composition rules, the executor's
/// ADR-0402 statement write-attempt walk and its read-path admission policy
/// alike, so no consumer keeps a second list of write clauses.
///
/// The answer is the clause table: every `Write` and `Schema` class,
/// **catalog commands included** (`ALTER DATABASE` and the graph-type
/// commands are catalog writes that persist while moving no ADR-0309
/// counter, and index/constraint DDL is a schema write). Two clause shapes
/// are deliberately not this table's to answer, because only the caller's
/// layer knows: `CALL` is `Read` here — whether the procedure writes is the
/// registry's fact ([`crate::is_write`]'s predicate) — and `LOAD CSV` is
/// `Write` here for the conservative access fold (ADR-0332) although it only
/// reads a file. A clause that carries a nested body (`CALL { … }`,
/// `WHEN`/`ELSE`, `FOREACH`) is answered for the clause itself; a caller that
/// needs the bodies' answer walks them
/// ([`crate::walk_plan_clauses`] / [`relate_ir::walk_query`]), never a
/// hand-rolled recursion.
///
/// `FOREACH` is a mutation operator outright: its body is an updating clause
/// list, so it is never a read-only clause and a statement cannot admit it to
/// a read path. The body's own clauses are visited individually by the walk,
/// so a body that applies nothing still leaves the `FOREACH` clause itself
/// saying "this statement carries a write".
pub fn clause_mutates_store(clause: &relate_ir::Clause) -> bool {
    matches!(
        clause_class(clause),
        ClauseClass::Write | ClauseClass::Schema
    )
}

/// Whether `clause` mutates the store as the composition rules and the
/// executor read it: the clause table's answer ([`clause_mutates_store`])
/// minus `LOAD CSV`, which only reads a file — the table classes it `Write`
/// for the conservative access fold (ADR-0332), but it never makes a part
/// (or stage) a writing one. The ONE home of that "LOAD CSV is not a store
/// mutation" fact, beside the table it refines; the 42I25 composition rule
/// and the executor's per-clause write-attempt answer both read it.
/// `CALL` stays `Read` here: the registry's writes flag is the caller's
/// layer's fact.
pub fn clause_writes_store(clause: &relate_ir::Clause) -> bool {
    clause_mutates_store(clause) && !matches!(clause, relate_ir::Clause::LoadCsv { .. })
}

/// One clause's graph-reads verdict — the published answer to the
/// cross-clause visibility question: whether running the clause can
/// observe graph state that another clause of the same body, or
/// another row of the same batch, wrote (ADR-0748). Three answers, so
/// "does not read" and "cannot tell" are never the same `false` a
/// consumer could silently take for a procedure body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClauseReadsGraph {
    /// A `MATCH`'s bindings, a `MERGE`'s pattern: they observe graph
    /// state beyond their own clause.
    Reads,
    /// The clause's reads — if any — never cross its own boundary.
    DoesNotRead,
    /// A procedure `CALL`: whether it reads per invocation is not
    /// knowable from the IR — extension procedures register outside
    /// the built-in table — so this verdict carries no reads answer at
    /// all (ADR-0748 treats the clause as opaque and takes the per-row
    /// path; the procedure's *writes* are the registry's fact, the
    /// executor's `exec::mutates_store` ruling).
    Opaque,
}

/// The per-clause graph-reads verdict, the clause half of ADR-0748's
/// read evidence, read by the executor's `CALL { … } IN TRANSACTIONS`
/// admission (the batch-pass/per-row strategy) — beside
/// [`clause_writes_store`], the IR tables' home. The match is
/// exhaustive over the IR enum, the file's discipline: a new clause
/// variant fails compilation here instead of silently reading as
/// non-reading.
///
/// Every graph-reading *expression* is a fact of its expression —
/// [`Expr::reads_graph`](relate_ir::Expr::reads_graph), the one home
/// of that shape list — not of its clause: a caller that needs the
/// expressions' answer walks them (`relate_ir::walk_query`), never a
/// per-clause list here. A clause that carries a nested body
/// (`CALL { … }`, `WHEN`/`ELSE`, `FOREACH`) is answered for the clause
/// itself; a caller that needs the bodies' answer walks them, as with
/// [`clause_mutates_store`].
///
/// The same-named private helper in `relate-front`'s safe-mode
/// validation is this table's parser-AST sibling — it folds its own
/// expression walk into the clause answer (this table keeps
/// expressions to the caller's walk) — and differs on one arm,
/// deliberately: safe mode's fold is position-unaware and does not
/// count a `MERGE`'s pattern as a read, where this table does —
/// ADR-0748's position rule needs it (a `MERGE` after an earlier
/// write clause diverges on the batch pass). A second copy by layer,
/// not by drift: the two ASTs are distinct (`relate_parser::Clause`
/// vs `relate_ir::Clause`) and neither layer may import down into the
/// other's vocabulary, so each AST carries its own table.
pub fn clause_reads_graph(clause: &relate_ir::Clause) -> ClauseReadsGraph {
    use relate_ir::Clause as Ir;
    match clause {
        // A `MERGE`'s pattern read is a real read: it observes graph
        // state other clauses wrote (an earlier `CREATE`'s nodes, a
        // later `SET`'s properties). What keeps a lone `MERGE` upsert
        // on the `IN TRANSACTIONS` batch pass is not this table but
        // the admission's position rule — the pattern read and the
        // `MERGE`'s own write share one clause position, and
        // same-position read-and-write is coincident (ADR-0669's
        // within-clause rule, ADR-0748).
        Ir::Match { .. } | Ir::Merge { .. } => ClauseReadsGraph::Reads,
        Ir::Call { .. } => ClauseReadsGraph::Opaque,
        Ir::Catalog(_)
        | Ir::Create { .. }
        | Ir::Delete { .. }
        | Ir::Set { .. }
        | Ir::Remove { .. }
        | Ir::Foreach { .. }
        | Ir::With { .. }
        | Ir::Unwind { .. }
        | Ir::Return { .. }
        | Ir::CreateIndex { .. }
        | Ir::DropIndex { .. }
        | Ir::LoadCsv { .. }
        | Ir::CallSubquery { .. }
        | Ir::Conditional { .. }
        | Ir::Use { .. }
        | Ir::Finish
        | Ir::ShowIndexes => ClauseReadsGraph::DoesNotRead,
    }
}

/// Whether `clause` is a `WITH` — the membership fact the `IN
/// TRANSACTIONS` admission's structural exclusion reads (ADR-0669: a
/// `WITH`-carrying body needs the importing-scope re-attach, per-row
/// by construction). A one-variant membership predicate in
/// [`clause_is_routing`]'s shape, so every per-clause fact the
/// admission composes — reads, writes, DDL, `WITH` — has one home in
/// this table file, never a second inline spelling in a consumer.
pub fn clause_is_with(clause: &relate_ir::Clause) -> bool {
    matches!(clause, relate_ir::Clause::With { .. })
}

/// Whether a `CALL` clause's procedure is flagged writing — the one
/// bridge from the IR name domain to the registry's `&str` classifier,
/// read by the access fold, the namespace write-procedure sweep, the
/// write-composition rules and the arm-class `CALL` ruling (the four
/// sites that each threaded `name.with_str(|text| …)` before the bridge
/// had one home).
pub(crate) fn procedure_call_writes(
    name: &relate_names::SmallName,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> bool {
    name.with_str(|text| is_write_procedure(text))
}

/// How one clause participates in the pipelined write batch's create-only
/// gate ([`crate::plan::plan_is_create_only`], ADR-0642): beside
/// [`clause_mutates_store`] and [`clause_projects_rows`], the table the gate
/// folds instead of re-listing the eligible clauses at its use site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CreateOnlyRole {
    /// A `CREATE` — the statement must carry at least one.
    Create,
    /// A clause that reshapes the input stream into the create **without
    /// materializing the statement's own result rows or mutating**: the
    /// routing `USE` and the feeding `MATCH`/`WITH`/`UNWIND`. These DO project
    /// rows per [`clause_projects_rows`] — the gate's axis is the statement's
    /// final result set and stream shape, not per-clause row projection.
    Neutral,
    /// Anything else refuses the statement: a second write flavor
    /// (`MERGE`/`SET`/`REMOVE`/`DELETE`/`FOREACH`/`LOAD CSV`), a `RETURN`
    /// (whose result rows would be held past the statement boundary), a
    /// `CALL` (a writes-flagged procedure is a mutation the fold cannot see),
    /// schema DDL, and the nested `CALL { … }`/`WHEN` bodies.
    Refuse,
}

/// The per-clause verdict of [`CreateOnlyRole`]. Exhaustive over the IR
/// enum, no `_ =>`: a new variant must state whether it may join a batch.
pub(crate) fn clause_create_only_role(clause: &relate_ir::Clause) -> CreateOnlyRole {
    use relate_ir::Clause as Ir;
    match clause {
        Ir::Create { .. } => CreateOnlyRole::Create,
        // The feeding family — the one home of its membership, read
        // through the [`clause_feeds_stream`] classification by every
        // other consumer (the conclude rule's per-part check).
        Ir::Match { .. } | Ir::With { .. } | Ir::Unwind { .. } | Ir::Use { .. } => {
            CreateOnlyRole::Neutral
        }
        Ir::Merge { .. }
        | Ir::Delete { .. }
        | Ir::Set { .. }
        | Ir::Remove { .. }
        | Ir::Return { .. }
        | Ir::Call { .. }
        | Ir::Finish
        | Ir::CreateIndex { .. }
        | Ir::DropIndex { .. }
        | Ir::ShowIndexes
        | Ir::LoadCsv { .. }
        | Ir::CallSubquery { .. }
        | Ir::Conditional { .. }
        | Ir::Foreach { .. }
        | Ir::Catalog(_) => CreateOnlyRole::Refuse,
    }
}

/// ADR-0210: whether one clause is a `CALL { … } IN TRANSACTIONS` — the single
/// spelling both in-transactions classifiers
/// ([`crate::plan::plan_contains_in_transactions`],
/// [`crate::validate`]'s nested-call rule) ride, so neither layer has to
/// reach into the other for a per-clause reading.
pub(crate) fn clause_is_in_transactions(clause: &relate_ir::Clause) -> bool {
    clause.in_transactions_body().is_some()
}

#[cfg(test)]
mod tests {
    use relate_front::parse_and_lower;

    use super::*;

    /// The one published per-clause answer counts catalog writes: they persist
    /// a change while moving no ADR-0309 counter, so every reader of the table
    /// — the namespace gates, the composition rules and the executor's
    /// ADR-0402 write-attempt walk — must see them as writes. The catalog
    /// *reads* (the SHOW family) stay reads, and the plain data writes the
    /// front-end lowers to native variants keep their answer.
    #[test]
    fn catalog_writes_are_mutation_operators() {
        for (cypher, expected) in [
            ("ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 5", true),
            (
                "CREATE GRAPH TYPE gt AS { (n:Person => {name :: STRING}) }",
                true,
            ),
            ("ALTER CURRENT GRAPH TYPE SET GRAPH TYPE SOGraph", true),
            ("CREATE INDEX i FOR (n:N) ON (n.p)", true),
            ("SHOW DATABASES", false),
            ("SHOW INDEXES", false),
            ("MATCH (n) RETURN n", false),
        ] {
            let query = parse_and_lower(cypher).unwrap_or_else(|error| panic!("{cypher}: {error}"));
            let [part] = query.parts.as_slice() else {
                panic!("{cypher}: expected one part");
            };
            assert!(
                !part.clauses.is_empty(),
                "{cypher}: expected at least one top-level clause"
            );
            for clause in &part.clauses {
                assert_eq!(
                    clause_mutates_store(clause),
                    expected,
                    "{cypher} clause {clause:?}"
                );
            }
        }
    }
}
