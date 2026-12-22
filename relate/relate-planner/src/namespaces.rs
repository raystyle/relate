//! ADR-0116 namespace classifiers: the §2 database-administration
//! classifiers (the admin-command classifier and the `SHOW DATABASES` +
//! `NEXT` rule), the §4 `system` gate and the statement read/write
//! classification they build on. This module is the one home for the
//! namespace rules — the sibling §3 `USE` rules live in
//! [`crate::use_target`]; the facade (`relate::connection`) calls here
//! and keeps only `CALL`-shape validation. A hidden namespace (ADR-0830)
//! has no rules here: no statement can be routed to it.
//!
//! The procedure-aware check ([`plan_calls_write_procedure`]) takes the
//! write-procedure predicate as an argument: the canonical procedure
//! signature registry lives in the executor, which depends on this crate
//! (never the reverse).

use relate_ir::Clause;
use relate_parser::DatabaseFilter;

use crate::clause_kind::ir_clause_keyword;
use crate::LogicalPlan;

/// The write classifier is a projection of the one shared clause fold
/// ([`crate::access::plan_access_for`]): each part's TOP-LEVEL clauses (plus
/// `NEXT` stages, `WHEN`/`ELSE` branch bodies and `CALL { … }` bodies,
/// ADR-0820) — it deliberately does NOT descend into expression
/// subqueries, because a read-only `CALL { … }` nested in an
/// `EXISTS`/`COUNT`/`COLLECT` expression must not reclassify the statement
/// as a write. Schema (index/constraint DDL) counts as a write here; see
/// [`crate::access::Access::is_write`].
pub fn is_write(plan: &LogicalPlan) -> bool {
    crate::access::plan_access_for(plan, crate::access::AccessView::Gate, &mut |_| false).is_write()
}

/// Whether any `CALL` of a write procedure appears anywhere in the plan.
/// [`crate::walk_plan_clauses`] descends into `CALL { … }` subqueries,
/// `WHEN`/`ELSE` branches, `FOREACH` bodies, expression subqueries and
/// `NEXT` stages, so a write procedure nested in any of those positions
/// still counts — the query-type classification reads it
/// ([`crate::query_type`]).
pub fn plan_calls_write_procedure(
    plan: &LogicalPlan,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> bool {
    // The procedure-write probe stays in its one home (the
    // clause_kind bridge); the walk-and-accumulate stays in its one
    // home too (plan_any_clause, so the classifier is a one-line
    // predicate).
    crate::plan_any_clause(plan, &mut |clause| {
        matches!(
            clause,
            Clause::Call { name, .. }
                if crate::clause_kind::procedure_call_writes(name, is_write_procedure)
        )
    })
}

/// ADR-0116 §2: the database-administration `Catalog` vocabulary, matched
/// once. [`is_database_admin_command`] asks whether a clause is one of the
/// commands; the `SHOW DATABASES` + `NEXT` rule
/// ([`is_show_databases_with_next`]) and ADR-0590's composition rule
/// ([`composed_show_databases`]) ask for a `SHOW DATABASES` spelling
/// specifically.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DatabaseAdminCommand {
    ShowDatabases(ShowDatabasesSpelling),
    AlterDatabase,
    /// `SHOW SETTINGS` (ADR-0719): the read-only settings report joins
    /// the any-namespace family — it names store-level resolved state,
    /// never a namespace's graph.
    ShowSettings,
}

/// The `SHOW DATABASE[S]` spelling a clause is — the four CE refuses
/// composed, each named as written. The parser's clause-keyword table names
/// the clause *kind* (always the plural), so the spelling has to come from
/// the clause's own filter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShowDatabasesSpelling {
    /// Bare `SHOW DATABASE[S]` — every database.
    All,
    /// `SHOW DATABASE <name>` — the singular form.
    Named,
    /// `SHOW DEFAULT DATABASE`.
    Default,
    /// `SHOW HOME DATABASE`.
    Home,
}

impl ShowDatabasesSpelling {
    /// The spelling as CE's rejection carries it (live 2026.10.1).
    fn label(self) -> &'static str {
        match self {
            ShowDatabasesSpelling::All => "SHOW DATABASES",
            ShowDatabasesSpelling::Named => "SHOW DATABASE",
            ShowDatabasesSpelling::Default => "SHOW DEFAULT DATABASE",
            ShowDatabasesSpelling::Home => "SHOW HOME DATABASE",
        }
    }
}

/// ADR-0116 §2: classify a parser `Catalog` command as one of the
/// database-administration commands, or `None` for every other `Catalog`
/// clause. Matched once here, lowered once per clause by
/// [`admin_command_clause`] — every §2 classifier reads the one match.
fn database_admin_command(command: &relate_parser::Clause) -> Option<DatabaseAdminCommand> {
    use relate_parser::Clause as C;
    match command {
        C::ShowDatabases(show) => Some(DatabaseAdminCommand::ShowDatabases(match show.filter {
            DatabaseFilter::All => ShowDatabasesSpelling::All,
            DatabaseFilter::Named(_) => ShowDatabasesSpelling::Named,
            DatabaseFilter::Default => ShowDatabasesSpelling::Default,
            DatabaseFilter::Home => ShowDatabasesSpelling::Home,
        })),
        C::AlterDatabase(_) => Some(DatabaseAdminCommand::AlterDatabase),
        // ADR-0719 decision 6: the settings report is administration —
        // read-only, store-level, runnable from any namespace.
        C::ShowSettings(_) => Some(DatabaseAdminCommand::ShowSettings),
        _ => None,
    }
}

/// ADR-0116 §2: the §2 command a top-level IR clause is, or `None` for
/// every other clause — the one clause-level lowering every §2 classifier
/// reads: [`is_database_admin_command`]'s all-quantifier,
/// [`is_show_databases_with_next`]'s and [`composed_show_databases`]'s
/// `SHOW DATABASES` refinement, [`admin_command_heads_statement`]'s head
/// probe and the §4 composability walk's containment test all go through
/// it, so the vocabulary is matched once.
fn admin_command_clause(clause: &Clause) -> Option<DatabaseAdminCommand> {
    match clause {
        Clause::Catalog(command) => database_admin_command(command.as_ref()),
        _ => None,
    }
}

/// ADR-0116 §2: database-administration commands run from any namespace and
/// execute against the store's catalog (the `neo4j` graph). A plan qualifies
/// when it is one flat part ([`LogicalPlan::single_part`], the
/// whole-statement shape accessor — the VALUE exclusion stated once)
/// whose every clause is a database-administration `Catalog` command.
pub fn is_database_admin_command(plan: &LogicalPlan) -> bool {
    plan.single_part().is_some_and(|clauses| {
        clauses
            .iter()
            .all(|clause| admin_command_clause(clause).is_some())
    })
}

/// ADR-0590: the command spelling for a plan that *composes* `SHOW
/// DATABASES` with other clauses, or `None` when every occurrence stands in
/// the canonical shape (the command alone, or with a trailing `RETURN` over
/// its yielded columns, as the statement's whole body). Off the `system`
/// namespace such a plan is CE's 51N28 `NotSystemDatabaseError`; on `system`
/// the command is where it belongs and §4's clause whitelist governs
/// instead.
///
/// `SHOW DATABASES` is the whole subject: the other §2 command, `ALTER
/// DATABASE`, cannot be composed at all — the front end rejects every
/// composed form of it (`WITH … ALTER …` and `MATCH … ALTER …` as an
/// invalid composition, the trailing-`RETURN`/`NEXT` forms as 51N27), and
/// live's grammar does not parse them either. The spelling returned is the
/// one live refuses — see [`show_databases_label`].
///
/// Part-granular over each part's TOP-LEVEL clauses, the granularity the §4
/// whitelist and the `NEXT` backstop already use. A part's command is
/// composed when anything substantive precedes it (a leading routing `USE`
/// run is not composition), when its part is not the statement's only one (a
/// `UNION` arm is never the standalone shape), when a `NEXT` stage follows,
/// or when a clause other than a trailing `RETURN` follows it. Live
/// 2026.10.1 raises the same rejection for the head and the mid-body
/// position alike. A command inside a nested body — a `CALL { … }` body, a
/// `WHEN`/`ELSE` arm, an `EXISTS`/`COUNT`/`COLLECT` body — is composed
/// wherever it sits.
pub fn composed_show_databases(plan: &LogicalPlan) -> Option<&'static str> {
    composed_command(plan, show_databases_label)
}

/// The composition rule for `SHOW CURRENT USER`, the second command live
/// refuses composed off `system` (51N28, verified 2026.10.1: `SHOW CURRENT
/// USER YIELD user MATCH (n) RETURN n`). Same shape rule as
/// [`composed_show_databases`], but a *composition-only* classifier: the
/// ADR-0116 §2 vocabulary ([`DatabaseAdminCommand`]) is untouched, so the
/// bare command's behaviour ([`is_database_admin_command`]) does not
/// move. `SHOW USERS`/`ROLES`/
/// `SERVERS` are not covered: they were not probed (`SHOW USERS` does not
/// compose on live at all — a parse error).
pub fn composed_show_current_user(plan: &LogicalPlan) -> Option<&'static str> {
    composed_command(plan, show_current_user_label)
}

/// The command spelling for `SHOW CURRENT USER`, or `None` for every other
/// clause (the plural/`SHOW USER[S]` forms are not a composition subject).
fn show_current_user_label(clause: &Clause) -> Option<&'static str> {
    match clause {
        Clause::Catalog(command) => match command.as_ref() {
            relate_parser::Clause::ShowUsers(show) if show.current_only => {
                Some("SHOW CURRENT USER")
            }
            _ => None,
        },
        _ => None,
    }
}

/// The shared composition walk of [`composed_show_databases`] and
/// [`composed_show_current_user`]: `label` names the command a clause is.
fn composed_command(
    plan: &LogicalPlan,
    label: fn(&Clause) -> Option<&'static str>,
) -> Option<&'static str> {
    nested_command(plan, label).or_else(|| top_level_command(plan, label))
}

/// The command a nested body of the plan carries — a `CALL { … }` body, a
/// `WHEN`/`ELSE` arm, an `EXISTS`/`COUNT`/`COLLECT` body, at any depth. A
/// nested command is composed wherever it sits: the body is part of a
/// larger statement (live 2026.10.1 refuses every such position 51N28).
fn nested_command(
    plan: &LogicalPlan,
    label: fn(&Clause) -> Option<&'static str>,
) -> Option<&'static str> {
    let mut found = None;
    for stage in plan.stages() {
        for defs in std::iter::once(stage.value_defs.as_slice())
            .chain(stage.parts.iter().map(|part| part.value_defs.as_slice()))
        {
            relate_ir::walk_value_clauses(
                defs,
                &mut |clause| {
                    if found.is_none() {
                        found = label(clause);
                    }
                },
                &mut |_| {},
                &mut |_| {},
            );
        }
        for part in &stage.parts {
            relate_ir::walk_clauses_with_roles(
                &part.clauses,
                &mut |clause, nested| {
                    if nested && found.is_none() {
                        found = label(clause);
                    }
                },
                &mut |_, _| {},
                &mut |_| {},
            );
        }
    }
    found
}

/// The command a part carries at its top level, when composed there.
fn top_level_command(
    plan: &LogicalPlan,
    label: fn(&Clause) -> Option<&'static str>,
) -> Option<&'static str> {
    // A standalone plan (one part, no `UNION`, no `NEXT`) judges its command
    // by position and followers; any other shape is composed the moment any
    // part carries the command.
    let standalone = plan.single_part().is_some();
    plan.parts().find_map(|part| {
        let mut clauses = part
            .clauses
            .iter()
            .skip_while(|clause| crate::clause_kind::clause_is_routing(clause));
        let (index, label) = clauses
            .by_ref()
            .enumerate()
            .find_map(|(index, clause)| label(clause).map(|label| (index, label)))?;
        let composed = !standalone
            || index != 0
            || clauses.any(|clause| !matches!(clause, Clause::Return { .. }));
        composed.then_some(label)
    })
}

/// The `SHOW DATABASE[S]` spelling a clause is, or `None` for every other
/// clause — the one `SHOW DATABASES` test the §2 classifiers share, and the
/// command name CE's rejection carries. A projection of the vocabulary
/// match, never a second reading of the clause.
fn show_databases_label(clause: &Clause) -> Option<&'static str> {
    match admin_command_clause(clause)? {
        DatabaseAdminCommand::ShowDatabases(spelling) => Some(spelling.label()),
        DatabaseAdminCommand::AlterDatabase | DatabaseAdminCommand::ShowSettings => None,
    }
}

/// ADR-0116 §2: whether the plan combines `SHOW DATABASES`
/// with a `NEXT` stage. The front-end's NEXT-chain validation rejects the
/// combination before planning; this classifier is the execution-phase
/// backstop the facade checks after its EXPLAIN early return (EXPLAIN plans
/// without executing, so the rule does not apply there). Part-granular over
/// every stage's TOP-LEVEL clauses, matching the front-end's per-body scan:
/// a `SHOW DATABASES` nested in an expression subquery does not participate
/// in a `NEXT` chain.
pub fn is_show_databases_with_next(plan: &LogicalPlan) -> bool {
    plan.next.is_some()
        && crate::plan::plan_any_part_level_clause(plan, |clause| {
            show_databases_label(clause).is_some()
        })
}

/// ADR-0116 §2, amended 2026-11-04: whether the statement's body is
/// *headed* by a database-administration command — the first top-level
/// clause after any leading `USE` clauses is one of the §2 commands. This
/// is the shape the 42N79 auto-routing gate is scoped to: every headed
/// spelling under a non-system `USE` (bare, `YIELD … RETURN …`, `UNION`
/// arm, `ALTER DATABASE`) is 42N79. A command later in the body (after
/// e.g. a `MATCH`, or behind a leading `WITH`) is not headed, so that gate
/// passes it through to the namespace gates — where, off `system`, it is
/// the composed-form rejection instead (ADR-0590). Part-granular on the
/// head part only: a command headed in a `NEXT` stage is already refused
/// by the NEXT-chain rule ([`is_show_databases_with_next`]), and `USE`
/// clauses never split parts.
pub fn admin_command_heads_statement(plan: &LogicalPlan) -> bool {
    plan.parts.first().is_some_and(|head| {
        head.clauses
            .iter()
            .find(|clause| !crate::clause_kind::clause_is_routing(clause))
            .and_then(admin_command_clause)
            .is_some()
    })
}

/// ADR-0116 §4: on a `system` session only SHOW commands, supported
/// administration commands and standalone procedure calls
/// (`CALL … [YIELD …] [RETURN …]`) run. Returns the offending clause kinds
/// (deduplicated, in order of appearance) for CE's 42N17 text, or `None`
/// when the statement is allowed.
pub fn unsupported_system_clause_names(plan: &LogicalPlan) -> Option<String> {
    let mut offending: Vec<&'static str> = Vec::new();
    // Part-granular coverage is deliberate: only each part's TOP-LEVEL
    // clauses (plus `NEXT` stages, via `walk_plan_parts`) are judged — a
    // read MATCH nested in an expression subquery attached to a standalone
    // CALL is allowed on `system`. `walk_plan_clauses` would descend into
    // those nested positions and is the wrong walk here.
    //
    // Deliberate contrast with the facade's `validate_calls`, which walks
    // the FULL clause tree (`walk_plan_clauses`) so a `CALL` nested in a
    // `CALL { … }` subquery is still validated against the procedure
    // registry: 42N17 judges the statement's top-level shape, while CALL
    // validation must cover every call site. Do not "unify" the two walks.
    crate::walk_plan_parts(plan, &mut |clauses| {
        collect_system_offenders(clauses, &mut offending);
    });
    if offending.is_empty() {
        None
    } else {
        Some(offending.join(", "))
    }
}

/// ADR-0116 §4: the tail-clause keywords CE suppresses from the 42N17
/// offender list when a non-tail offender is present. Encoded ONCE — both
/// the offender collection (`is_tail` below) and the suppression
/// (`partition` below) read this list, so the two can never drift apart.
const SYSTEM_TAIL_KEYWORDS: &[&str] = &["RETURN", "WITH", "FINISH"];

fn collect_system_offenders(clauses: &[Clause], out: &mut Vec<&'static str>) {
    // A RETURN/WITH/FINISH is only allowed as the tail of a SHOW or a
    // standalone procedure call in the same query part. The anchor set is
    // encoded ONCE: both `has_show_or_call` and `allowed` read
    // `is_system_head`, so the two can never drift apart. `Use` is
    // deliberately absent — it is allowed on `system` but does not anchor
    // a tail.
    let has_show_or_call = clauses.iter().any(is_system_head);
    let is_tail = |clause: &Clause| SYSTEM_TAIL_KEYWORDS.contains(&ir_clause_keyword(clause));
    let allowed = |clause: &Clause| {
        is_system_head(clause)
            || matches!(clause, Clause::Use { .. })
            || (is_tail(clause) && has_show_or_call)
    };
    // CE lists only the clause kinds outside its supported
    // CALL/YIELD/RETURN structure: `MATCH (n) RETURN count(n)` reports
    // `MATCH`, not `MATCH, RETURN` (testdata/ce-errors/neo4j-ce.json
    // `system_data_clause`). A lone tail offender (`RETURN 1`) still
    // reports itself.
    let (non_tail, tail): (Vec<&'static str>, Vec<&'static str>) = clauses
        .iter()
        .filter(|clause| !allowed(clause))
        .map(ir_clause_keyword)
        .partition(|name| !SYSTEM_TAIL_KEYWORDS.contains(name));
    let part_offenders = if non_tail.is_empty() { tail } else { non_tail };
    for name in part_offenders {
        if !out.contains(&name) {
            out.push(name);
        }
    }
}

/// ADR-0116 §4's whitelist for a `system` query part: every catalog command —
/// the SHOW family and `TERMINATE TRANSACTIONS`, whose statement result is
/// their projected catalog rows — plus `ALTER DATABASE`, the one §2 command
/// that is not a catalog clause. (The §2 set proper is `ShowDatabases |
/// AlterDatabase`; `TERMINATE TRANSACTIONS` is admitted here, not there.)
///
/// Derived from the one [`is_catalog_clause`] classification rather than
/// re-listed: the hand-written enumeration this replaces had drifted from
/// it, which is why `TERMINATE TRANSACTIONS` was missing and the command was
/// rejected on `system` while its `SHOW` sibling ran.
///
/// [`is_catalog_clause`]: relate_front::show_columns::is_catalog_clause
fn catalog_allowed_on_system(command: &relate_parser::Clause) -> bool {
    relate_front::show_columns::is_catalog_clause(command)
        || matches!(command, relate_parser::Clause::AlterDatabase(_))
}

/// The clauses a `system` query part treats as its SHOW head: every catalog
/// command the namespace admits, plus `SHOW INDEXES` (its own IR variant).
/// The one predicate both the §4 valid-head set (`collect_system_offenders`,
/// which ORs in `Call`) and `composed_system_offence`'s composition
/// test read.
fn is_system_show(clause: &Clause) -> bool {
    match clause {
        Clause::Catalog(command) => catalog_allowed_on_system(command.as_ref()),
        Clause::ShowIndexes => true,
        _ => false,
    }
}

/// The clauses that anchor a `system` query part: every SHOW head
/// ([`is_system_show`]) plus a standalone procedure `CALL`. The one anchor
/// predicate the §4 whitelist (`collect_system_offenders`) and the
/// composition count ([`part_offence`]) both read, so the two can never
/// drift apart.
fn is_system_head(clause: &Clause) -> bool {
    is_system_show(clause) || matches!(clause, Clause::Call { .. })
}

/// ADR-0116 §4: the clause kind CE forbids in a query part that composes a
/// SHOW command on the `system` namespace — `WITH`, the one tail clause the
/// §4 whitelist (`collect_system_offenders`) still allows after a SHOW's
/// `YIELD`. The composition test is [`is_system_show`], the same predicate
/// the whitelist's head set reads. Live CE 2026.09/2026.10 rejects the
/// composed command with
/// `The following clauses are not allowed on a system database: WITH.`
/// (GQLSTATUS 42NA9) for both the `… YIELD … WITH …` and the
/// `WITH … <command> …` spelling (position within the part is not part of
/// the rule); the other §4 offenders keep CE's 42N17 text. Scope is every
/// catalog command the `system` namespace admits (`SHOW PROCEDURES`,
/// `SHOW FUNCTIONS`, `SHOW SETTINGS`, `SHOW CURRENT GRAPH TYPE`,
/// `SHOW TRANSACTIONS`, …), not only the §2 administration commands.
/// `SHOW CURRENT GRAPH TYPE` beside another command, and a `CALL` beside a
/// per-database schema catalog (`SHOW INDEXES`, `SHOW CONSTRAINTS`), are
/// the further offenders ([`part_offence`] orders the rules). Returns the
/// first offending part's [`SystemComposition`], or `None` when no part
/// offends.
///
/// The caller applies this only under `Namespace::System`; off-system
/// namespaces compose `SHOW … WITH … RETURN` freely.
///
/// The engine's 42N17 text still lists an `UNWIND`/`MATCH` tail after a
/// SHOW's `YIELD` (the whitelist above rejects it); live CE words those
/// with this family's text instead — same outcome, different message,
/// recorded in ADR-0116 §4's Later references.
pub fn composed_system_offence(plan: &LogicalPlan) -> Option<SystemComposition> {
    plan.parts().find_map(|part| part_offence(&part.clauses))
}

/// What a `system` query part is rejected for. The gate's ordering
/// ([`part_offence`] orders the first three): a `WITH` around a SHOW takes
/// the 42NA9 text, then `SHOW CURRENT GRAPH TYPE` beside another command
/// takes its 42001 `NotAllowedOnSystemDatabase` text, then a `CALL` beside a
/// schema catalog takes 42NA9 again, and only a part with none of these
/// falls through to the 42N17 whitelist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemComposition {
    /// CE's 42NA9 clauses-not-allowed rejection, naming the offending
    /// clause's keyword.
    ClausesNotAllowed(&'static str),
    /// `SHOW CURRENT GRAPH TYPE` beside another command: the
    /// `NotAllowedOnSystemDatabase` clause composition (42001, the syntax
    /// class the live corpus pins).
    GraphTypeNotAlone,
    /// `SHOW INDEXES`/`SHOW CONSTRAINTS` on `system`: per-database catalogs,
    /// rejected outright, as the front end rejects them under `USE system`
    /// (the same `NotAllowedOnSystemDatabase` class and text) and a live
    /// Neo4j rejects them on a `system` session. Reached here for the
    /// session routing, which the front end cannot see.
    SchemaCatalog,
}

/// The offence one `system` query part is rejected for, by explicit rule
/// priority (the first rule that finds an offender wins): a `WITH` around a
/// SHOW; `SHOW CURRENT GRAPH TYPE` beside any other command or `CALL` (it
/// describes one graph's type, which the `system` database has none of, so
/// it runs there alone — live corpus `CombineMultipleCommands`, 42001); a
/// `CALL` beside a per-database schema catalog (`SHOW INDEXES`/`SHOW
/// CONSTRAINTS`: the `system` database has no graph to list, and CE's
/// planner splits the call from the schema command with the same 42NA9
/// family), the offender being the catalog command; last, a schema catalog
/// on its own (the front end rejects it under a `USE system` clause before
/// the plan exists, so this is the `system`-session routing). A part that
/// composes no SHOW has no offence.
fn part_offence(clauses: &[Clause]) -> Option<SystemComposition> {
    if !clauses.iter().any(is_system_show) {
        return None;
    }
    let is_call = |clause: &Clause| matches!(clause, Clause::Call { .. });
    let commands = clauses
        .iter()
        .filter(|clause| is_system_head(clause))
        .count();
    let clauses_not_allowed =
        |clause: &Clause| SystemComposition::ClausesNotAllowed(ir_clause_keyword(clause));
    clauses
        .iter()
        .find(|clause| crate::clause_kind::clause_is_with(clause))
        .map(clauses_not_allowed)
        .or_else(|| {
            (commands > 1 && clauses.iter().any(is_show_current_graph_type))
                .then_some(SystemComposition::GraphTypeNotAlone)
        })
        .or_else(|| {
            clauses
                .iter()
                .find(|clause| is_graph_schema_show(clause))
                .map(|catalog| {
                    if clauses.iter().any(is_call) {
                        clauses_not_allowed(catalog)
                    } else {
                        SystemComposition::SchemaCatalog
                    }
                })
        })
}

/// Whether a clause is `SHOW CURRENT GRAPH TYPE` — the one graph-type
/// spelling the live corpus pins as running alone on `system` (plain `SHOW
/// GRAPH TYPE` takes no `YIELD`, so it cannot be composed at all).
fn is_show_current_graph_type(clause: &Clause) -> bool {
    matches!(
        clause,
        Clause::Catalog(command)
            if matches!(command.as_ref(), relate_parser::Clause::ShowCurrentGraphType(_))
    )
}

/// Whether a clause is one of the two per-database schema catalogs
/// (`SHOW INDEXES`, `SHOW CONSTRAINTS`): the IR's own `ShowIndexes` arm plus
/// the front end's one classification
/// (`relate_front::show_columns::is_graph_schema_catalog`) for the
/// passed-through parser clauses — the row answer is not re-listed here.
fn is_graph_schema_show(clause: &Clause) -> bool {
    match clause {
        Clause::ShowIndexes => true,
        Clause::Catalog(command) => {
            relate_front::show_columns::is_graph_schema_catalog(command.as_ref())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
