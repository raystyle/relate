//! ADR-0116 §2/§6: fixed namespaces with Neo4j Community Edition database
//! semantics. Every database administration command outside CE's
//! supported set fails with `UnsupportedAdministrationCommand` (51N27),
//! echoing the statement verbatim (without a leading `CYPHER n`);
//! `ALTER DATABASE <name> [IF EXISTS] SET DEFAULT LANGUAGE CYPHER 25`
//! is the one supported alteration (ADR-0584 narrowed it from `CYPHER
//! 5|25`: every other integer fails with the authored
//! unsupported-version error), and `SHOW DATABASES` reports the
//! listed fixed namespaces, `neo4j` and `system` — `system_ontologies` is
//! hidden (ADR-0830; its hidden-name coverage is
//! `common::namespace::assert_system_ontologies_hidden`, run with and
//! without the `ontology` opt-in). Amended 2026-11-04: a `USE` clause targeting a
//! non-system namespace on an administration-command statement is
//! rejected with CE's 42N79 auto-routing text, and a `WITH` composing an
//! administration command on `system` is rejected with CE's
//! composability text (the §4 whitelist completed) — both pinned against
//! live CE 2026.09 (testdata/ce-errors/neo4j-ce.json).

use relate::{Database, Namespace, Value};

use crate::common;

use common::ce_errors::{
    NEEDS_SYSTEM_DATABASE_SUFFIX, USE_WITH_ADMIN_SUFFIX, WITH_ON_SYSTEM_SUFFIX,
};
use common::fixtures::{connection, connection_in};
use common::rows::{assert_ce_rejection, assert_ce_rejection_with_params, err_text};
use common::values::params;

/// The statement is echoed verbatim; a leading `CYPHER n` preamble is
/// stripped from the echo.
fn assert_unsupported(src: &str, echoed: &str) {
    let err = connection().query(src).unwrap_err().to_string();
    let expected =
        format!("UnsupportedAdministrationCommand: Unsupported administration command: {echoed}");
    assert!(
        err.ends_with(&expected),
        "wrong outcome for {src:?}: {err:?} does not end with {expected:?}"
    );
}

/// The unsupported-administration command table (statement, echo), from
/// the one shared home (testdata/unsupported-admin-commands.tsv).
fn unsupported_admin_commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testdata/unsupported-admin-commands.tsv"
    ))
    .lines()
    .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    .map(|l| l.split_once('\t').expect("TSV row: statement<TAB>echo"))
}

#[test]
fn unsupported_administration_commands_echo_the_statement() {
    for (src, echoed) in unsupported_admin_commands() {
        assert_unsupported(src, echoed);
    }
}

#[test]
fn alter_database_set_default_language_succeeds_on_every_listed_namespace() {
    let mut conn = connection();
    // (spelled, canonical): names match case-insensitively (ADR-0116 §1),
    // and the row reports the canonical name — a literal here, not the
    // resolver under test.
    for (name, canonical) in [
        ("neo4j", "neo4j"),
        ("system", "system"),
        ("NEO4J", "neo4j"),
        ("System", "system"),
    ] {
        conn.query(&format!(
            "ALTER DATABASE {name} SET DEFAULT LANGUAGE CYPHER 25"
        ))
        .unwrap();
        let shown = conn
            .query(&format!("SHOW DATABASE {name} YIELD name, defaultLanguage"))
            .unwrap();
        assert_eq!(
            shown.rows,
            vec![vec![
                Value::String(canonical.into()),
                Value::String("CYPHER 25".into()),
            ]],
            "wrong row after ALTER DATABASE {name}"
        );
    }
}

/// ADR-0584 (narrowing ADR-0116 §2): CYPHER 25 is the one admitted default
/// language; every other integer fails the command with the same authored
/// unsupported-version error the statement preamble raises, and the failed
/// ALTERs leave the stored language untouched.
#[test]
fn alter_database_rejects_every_language_but_25_with_the_authored_error() {
    let mut conn = connection();
    conn.query("ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25")
        .unwrap();
    for version in [4, 5, 99] {
        let err = err_text(conn.query(&format!(
            "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER {version}"
        )));
        let expected = relate_test_support::ce_text::unsupported_cypher_version(version);
        assert!(
            err.contains(&expected),
            "CYPHER {version}: wrong error: {err}"
        );
    }
    // The rejections changed nothing: the stored default language stays 25.
    let shown = conn
        .query("SHOW DATABASE neo4j YIELD defaultLanguage")
        .unwrap();
    assert_eq!(shown.rows, vec![vec![Value::String("CYPHER 25".into())]]);
}

#[test]
fn alter_database_unknown_name_fails_unless_if_exists() {
    let mut conn = connection();
    // An unknown name fails with the authored DatabaseNotFound error —
    // the NULL keyword included (LABS-1614: the admin-name readers share
    // one token set), which parses and fails at execution like any
    // unknown name, not as a parse error.
    for name in ["movies", "null"] {
        let err = err_text(conn.query(&format!(
            "ALTER DATABASE {name} SET DEFAULT LANGUAGE CYPHER 25"
        )));
        assert!(
            err.ends_with(&relate_test_support::ce_text::alter_unknown_database(name)),
            "wrong error for {name}: {err}"
        );
    }
    // `IF EXISTS` makes the same command a no-op.
    conn.query("ALTER DATABASE movies IF EXISTS SET DEFAULT LANGUAGE CYPHER 25")
        .unwrap();
}

#[test]
fn show_databases_reports_the_listed_fixed_namespaces() {
    let mut conn = connection();
    let result = conn
        .query(
            "SHOW DATABASES YIELD name, type, access, requestedStatus, currentStatus, \
             default, home, aliases, constituents, defaultLanguage \
             RETURN name, type, access, requestedStatus, currentStatus, \
             default, home, aliases, constituents, defaultLanguage",
        )
        .unwrap();
    let row = |name: &str, ty: &str, access: &str, default: bool, language: &str| -> Vec<Value> {
        vec![
            Value::String(name.into()),
            Value::String(ty.into()),
            Value::String(access.into()),
            Value::String("online".into()),
            Value::String("online".into()),
            Value::Bool(default),
            Value::Bool(default),
            Value::List(Vec::new().into()),
            Value::List(Vec::new().into()),
            Value::String(language.into()),
        ]
    };
    assert_eq!(
        result.rows,
        vec![
            row("neo4j", "standard", "read-write", true, "CYPHER 25"),
            row("system", "system", "read-write", false, "CYPHER 25"),
        ]
    );
}

/// ADR-0116 §8/§10 regression: the databases catalog is store-level, so an
/// `ALTER DATABASE` write (routed to the `neo4j` graph's catalog) and a
/// `SHOW DATABASES ... RETURN ...` read on a `system` session — composed
/// with RETURN, so the plan is not an all-Catalog admin command and runs on
/// the `system` graph — can never diverge. The historical per-graph
/// theater copies showed a stale row; under the one-version contract
/// (ADR-0584) the language value is always `CYPHER 25`, so the pin is that
/// every spelling finds the same store-level neo4j row — and that a bare
/// SHOW on the same system session still runs (42N17 must not misclassify
/// SHOW commands composed on `system`).
#[test]
fn alter_and_system_session_show_databases_agree_on_default_language() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25")
        .unwrap();

    // Column order varies with the projection (`RETURN *` sorts), so find
    // the columns by name and return neo4j's `defaultLanguage`.
    let neo4j_language = |result: relate::QueryResult| {
        let name_col = result
            .header
            .columns
            .iter()
            .position(|c| c == "name")
            .expect("a name column");
        let language_col = result
            .header
            .columns
            .iter()
            .position(|c| c == "defaultLanguage")
            .expect("a defaultLanguage column");
        let row = result
            .rows
            .into_iter()
            .find(|row| row[name_col] == Value::String("neo4j".into()))
            .expect("SHOW DATABASES carries a neo4j row");
        row[language_col].clone()
    };

    // The all-Catalog spelling routes to the store's catalog (neo4j graph).
    let admin = conn
        .query("SHOW DATABASES YIELD name, defaultLanguage")
        .unwrap();
    assert_eq!(
        neo4j_language(admin),
        Value::String("CYPHER 25".into()),
        "admin-routed SHOW DATABASES"
    );

    // The RETURN-composed spelling runs on the session's own graph; on a
    // `system` session it reads the same store-level catalog.
    let mut system = db.connect_namespace("system").unwrap();
    for src in [
        "SHOW DATABASES YIELD name, defaultLanguage RETURN *",
        "SHOW DATABASES YIELD name, defaultLanguage RETURN name, defaultLanguage",
    ] {
        let result = system.query(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert_eq!(
            neo4j_language(result),
            Value::String("CYPHER 25".into()),
            "{src}: system session disagrees with ALTER DATABASE"
        );
    }
    // A bare SHOW DATABASES on the same system session still runs (42N17
    // must not misclassify SHOW commands composed on `system`).
    system.query("SHOW DATABASES").unwrap();
}

/// ADR-0116 §2: `SHOW DATABASES` composed with a `NEXT`
/// stage is rejected before execution (`SystemDatabaseRequired`). The
/// front-end's NEXT-chain validation fires first; the connection's
/// post-EXPLAIN gates keep the execution-phase backstop.
#[test]
fn show_databases_with_next_is_rejected() {
    let error = connection()
        .query(
            "SHOW DATABASES YIELD name RETURN count(DISTINCT name) AS count \
             NEXT RETURN count * 2 AS res",
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("SystemDatabaseRequired"),
        "{error}"
    );
}

#[test]
fn show_default_and_home_database_return_neo4j() {
    let mut conn = connection();
    for src in ["SHOW DEFAULT DATABASE", "SHOW HOME DATABASE"] {
        let result = conn.query(src).unwrap();
        assert_eq!(result.rows.len(), 1, "{src}");
        assert_eq!(result.rows[0][0], Value::String("neo4j".into()), "{src}");
    }
}

#[test]
fn show_database_matches_case_insensitively_and_unknown_names_return_no_rows() {
    let mut conn = connection();
    for src in [
        "SHOW DATABASE NEO4J YIELD name RETURN name",
        "SHOW DATABASE System YIELD name RETURN name",
    ] {
        let result = conn.query(src).unwrap();
        assert_eq!(result.rows.len(), 1, "{src}");
    }
    // An unknown name returns no rows — the NULL keyword included
    // (LABS-1614's shared admin-name token set): a keyword name is an
    // unknown name like any other, zero rows, not a parse error.
    for name in ["movies", "null"] {
        let result = conn
            .query(&format!("SHOW DATABASE {name} YIELD name RETURN name"))
            .unwrap();
        assert!(result.rows.is_empty(), "{name}");
    }
}

#[test]
fn start_stop_alias_stay_usable_as_identifiers() {
    let mut conn = connection();
    conn.query("CREATE (start {alias: 'stop'})").unwrap();
    let result = conn
        .query("MATCH (start) WHERE start.alias = 'stop' RETURN start.alias AS alias")
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::String("stop".into())]]);
}

/// ADR-0116 §4: a `WITH` in a query part that composes a SHOW command is
/// rejected when the statement is routed to `system` — by a `USE system`
/// clause from any session, or by the session namespace itself without a
/// `USE` clause. Position within the part is not part of the rule (live CE
/// rejects the `WITH … <command> …` spelling with the same text), and every
/// catalog command the `system` namespace admits is covered, not only the
/// §2 administration commands (live Neo4j 2026.10.1: 42NA9).
#[test]
fn with_composing_a_show_command_is_rejected_on_system() {
    let mut conn = connection();
    for src in [
        "USE system SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        "USE system SHOW DEFAULT DATABASE YIELD name WITH 1 AS n RETURN n",
        "USE system SHOW HOME DATABASE YIELD name WITH 1 AS n RETURN n",
        "USE system SHOW DATABASE neo4j YIELD name WITH 1 AS n RETURN n",
        "USE system WITH 1 AS n SHOW DATABASES YIELD name RETURN name",
        "USE system SHOW PROCEDURES YIELD name AS p1 WITH 1 AS n RETURN n",
        "USE system SHOW FUNCTIONS YIELD name AS f1 WITH 1 AS n RETURN n",
        "USE system SHOW SETTINGS YIELD name AS s1 WITH 1 AS n RETURN n",
        "USE system SHOW CURRENT GRAPH TYPE YIELD specification AS spec1 WITH 1 AS n RETURN n",
    ] {
        assert_ce_rejection(
            &mut conn,
            src,
            &format!("SemanticError: {WITH_ON_SYSTEM_SUFFIX}"),
            "SemanticError",
        );
    }
    // The same rejection through the session namespace alone (no `USE`
    // clause): §4 gates the *routed* namespace.
    let mut system = connection_in(Namespace::System);
    assert_ce_rejection(
        &mut system,
        "SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        &format!("SemanticError: {WITH_ON_SYSTEM_SUFFIX}"),
        "SemanticError",
    );
    // The gate is plan-based, so EXPLAIN sees it too.
    assert_ce_rejection(
        &mut conn,
        "EXPLAIN USE system SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        &format!("SemanticError: {WITH_ON_SYSTEM_SUFFIX}"),
        "SemanticError",
    );
    // Off the `system` namespace the same composition is legal.
    conn.query("SHOW SETTINGS YIELD name AS s1 WITH 1 AS n RETURN n")
        .expect("SHOW … WITH … RETURN composes off-system");
}

/// ADR-0116 §2, amended 2026-11-04: a `USE` clause targeting any
/// non-system namespace on a statement headed by a database-administration
/// command is CE's 42N79 auto-routing rejection. Bare and
/// `YIELD … RETURN …`-composed heads alike (live CE rejects both), on
/// every §2 command — and through EXPLAIN, since the gate is plan-based.
/// (`USE system_ontologies SHOW DATABASES` never reaches this rule: the
/// hidden name is an unknown database, ADR-0830.)
#[test]
fn use_targeting_non_system_with_administration_command_is_rejected() {
    let mut conn = connection();
    for src in [
        "USE neo4j SHOW DATABASES",
        "USE neo4j SHOW DEFAULT DATABASE",
        "USE neo4j SHOW HOME DATABASE",
        "USE neo4j SHOW DATABASE neo4j",
        "USE neo4j ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
        "USE neo4j SHOW DATABASES YIELD name RETURN name",
        // A UNION arm headed by the command is still a headed statement
        // (live CE 2026.09 answers 42N79 for this shape).
        "USE neo4j SHOW DATABASES YIELD name AS a RETURN a \
         UNION SHOW DATABASES YIELD name AS a RETURN a",
        "EXPLAIN USE neo4j SHOW DATABASES",
    ] {
        assert_ce_rejection(
            &mut conn,
            src,
            &format!("UseClauseWithAdministrationCommand: {USE_WITH_ADMIN_SUFFIX}"),
            "SyntaxError", // 42N79 is a Neo.ClientError.Statement.SyntaxError
        );
    }
    // A command later in the body is not headed, so it is not this rule's
    // subject: it is the off-system 51N28 instead (ADR-0590), asserted in
    // `composed_show_databases_is_rejected_off_system` below. The distinction
    // is live's, and the earlier record that live *ran* those mid-body shapes
    // is superseded — live 2026.10.1 rejects them, as does Neo4j's own
    // acceptance suite, whose mid-body `SHOW FUNCTIONS … SHOW DATABASES …`
    // scenario the harness pins.
}

/// The complement the 42N79 rule keeps: `USE system` + administration
/// command stays accepted — bare, composed, and the multi-command shape
/// the harness's "SHOW DEFAULT DATABASE and SHOW DATABASES return the same
/// database row" scenario pins. Live CE 2026.09 rejects even `USE system
/// ALTER DATABASE …` with 42N79; Relate deliberately keeps the whole
/// `USE system` + §2 surface runnable (ADR-0116 §2's Later references).
#[test]
fn use_system_with_administration_command_stays_accepted() {
    let mut conn = connection();
    for src in [
        "USE system SHOW DATABASES",
        "USE system SHOW DATABASES YIELD name RETURN name",
        "USE system SHOW DEFAULT DATABASE YIELD name AS defaultDb \
         SHOW DATABASES YIELD name AS db, access WHERE defaultDb = db RETURN *",
        "USE system ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
        // A CYPHER 25 preamble rides along (the composable-SHOW contract
        // is a Cypher 25 feature in Neo4j).
        "CYPHER 25 USE system SHOW DATABASES",
    ] {
        conn.query(src)
            .unwrap_or_else(|e| panic!("{src} should stay accepted: {e}"));
    }
    // The rows are real, not just tolerated: the composed SHOW carries
    // the two listed namespaces, and the DEFAULT DATABASE × DATABASES
    // cross-join (the harness pin) carries the one matching row.
    let result = conn
        .query("USE system SHOW DATABASES YIELD name RETURN name")
        .unwrap();
    assert_eq!(result.rows.len(), 2);
    let result = conn
        .query(
            "USE system SHOW DEFAULT DATABASE YIELD name AS defaultDb \
             SHOW DATABASES YIELD name AS db, access WHERE defaultDb = db RETURN *",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 1);
}

/// The off-system 51N28 boundary (ADR-0590): a composed administration
/// command with no `USE` clause fails from the user namespace, as it does on
/// the server. The `USE system` forms stay accepted — that database is where
/// the command belongs, and what limits the clauses there is the
/// system-namespace whitelist (the test above).
///
/// `SHOW DATABASES` is the whole scope: `ALTER DATABASE`, the other §2
/// command, cannot be composed at all — every composed form of it is
/// rejected before this gate (the front end's stand-alone rule, or 51N27).
/// `SHOW CURRENT USER` joins the rule below; `SHOW USERS`/`ROLES`/`SERVERS`
/// and `TERMINATE TRANSACTIONS` are not covered (not shown to compose on live).
#[test]
fn composed_show_databases_is_rejected_off_system() {
    let mut conn = connection();
    for src in [
        "SHOW DATABASES YIELD name AS d1 WITH 1 AS n RETURN n",
        "SHOW DATABASES YIELD name MATCH (n) RETURN n",
        "SHOW DATABASES YIELD name UNWIND [1] AS n RETURN n",
        "SHOW FUNCTIONS YIELD name AS function SHOW DATABASES YIELD name AS database RETURN *",
        "UNWIND ['a'] AS name RETURN name AS x \
         UNION SHOW DATABASES YIELD name RETURN name AS x",
        // Mid-body behind a `USE neo4j`: not headed, so not the 42N79 rule's
        // subject either (live 2026.10.1 rejects both).
        "USE neo4j MATCH (n) SHOW DATABASES YIELD name RETURN name",
        "USE neo4j WITH 1 AS n SHOW DATABASES YIELD name RETURN name",
        // The gate is plan-based, so EXPLAIN sees the rejection too — the
        // sibling gate tests pin their own EXPLAIN shape the same way.
        "EXPLAIN SHOW DATABASES YIELD name WITH 1 AS n RETURN n",
    ] {
        assert_ce_rejection(
            &mut conn,
            src,
            &format!("SystemDatabaseRequired: {NEEDS_SYSTEM_DATABASE_SUFFIX}SHOW DATABASES"),
            "SemanticError", // 51N28 rides the nested SystemDatabaseRequired token
        );
    }
}

/// The composed `SHOW CURRENT USER` form is the same 51N28 off `system`
/// (live 2026.10.1 verified), while the standalone command keeps running on
/// the user namespace. Composition-only: the §2 vocabulary is untouched.
#[test]
fn composed_show_current_user_is_rejected_off_system() {
    let mut conn = connection();
    for src in [
        "SHOW CURRENT USER YIELD user MATCH (n) RETURN n",
        "SHOW CURRENT USER YIELD user WITH 1 AS n RETURN n",
        "EXPLAIN SHOW CURRENT USER YIELD user MATCH (n) RETURN n",
    ] {
        assert_ce_rejection(
            &mut conn,
            src,
            &format!("SystemDatabaseRequired: {NEEDS_SYSTEM_DATABASE_SUFFIX}SHOW CURRENT USER"),
            "SemanticError",
        );
    }
    for src in [
        "SHOW CURRENT USER",
        "SHOW CURRENT USER YIELD user RETURN user",
    ] {
        let result = conn
            .query(src)
            .unwrap_or_else(|e| panic!("{src} should still run: {e}"));
        assert_eq!(result.rows.len(), 1, "{src}");
    }
}

/// A command inside a nested body — an `EXISTS`/`COUNT`/`COLLECT` body, a
/// `CALL { … }` body, a `WHEN` arm, at any depth — is composed wherever it
/// sits: the same 51N28 off `system` (live 2026.10.1 refuses every one).
/// Routed to `system`, the system whitelist still answers first.
#[test]
fn a_nested_administration_command_is_rejected_off_system() {
    let mut conn = connection();
    for (src, command) in [
        ("RETURN EXISTS { SHOW DATABASES } AS e", "SHOW DATABASES"),
        ("RETURN COUNT { SHOW DATABASES } AS c", "SHOW DATABASES"),
        (
            "RETURN COUNT { SHOW DEFAULT DATABASE } AS c",
            "SHOW DEFAULT DATABASE",
        ),
        (
            "RETURN COLLECT { SHOW DATABASES YIELD name RETURN name } AS c",
            "SHOW DATABASES",
        ),
        (
            "RETURN EXISTS { MATCH (n) CALL { SHOW DATABASES YIELD name RETURN name } } AS e",
            "SHOW DATABASES",
        ),
        (
            "RETURN EXISTS { MATCH (n) WHERE EXISTS { SHOW DATABASES } } AS e",
            "SHOW DATABASES",
        ),
        (
            "RETURN EXISTS { SHOW CURRENT USER } AS e",
            "SHOW CURRENT USER",
        ),
        (
            "CALL () { SHOW DATABASES YIELD name RETURN name } RETURN name",
            "SHOW DATABASES",
        ),
        (
            "WHEN true THEN { SHOW DATABASES YIELD name RETURN name }",
            "SHOW DATABASES",
        ),
    ] {
        let error = assert_ce_rejection(
            &mut conn,
            src,
            &format!("SystemDatabaseRequired: {NEEDS_SYSTEM_DATABASE_SUFFIX}{command}"),
            "SemanticError",
        );
        assert_eq!(relate::error_info(&error).gql_status, "51N28", "{src}");
    }
    // `TERMINATE TRANSACTIONS` is per-database: it runs inside a body.
    let result = conn
        .query("RETURN EXISTS { TERMINATE TRANSACTIONS 'neo4j-transaction-1' } AS e")
        .expect("TERMINATE inside EXISTS runs");
    assert_eq!(result.rows.len(), 1);
    // Routed to `system`, the whitelist answers, not 51N28.
    let error = conn
        .query("USE system RETURN EXISTS { SHOW DATABASES } AS e")
        .expect_err("RETURN is not a system clause");
    assert!(
        !error.to_string().contains("SystemDatabaseRequired"),
        "{error}"
    );
}

/// The bare §2 commands keep their ADR-0116 §2 any-namespace run from the
/// user namespace (live CE 2026.09 runs the bare `SHOW DATABASES` from
/// `neo4j` as well).
#[test]
fn bare_administration_commands_still_run_on_the_user_namespace() {
    let mut conn = connection();
    for (src, expected_rows) in [
        ("SHOW DATABASES", 2),
        ("SHOW DEFAULT DATABASE", 1),
        ("SHOW HOME DATABASE", 1),
    ] {
        let result = conn
            .query(src)
            .unwrap_or_else(|e| panic!("{src} should still run: {e}"));
        assert_eq!(result.rows.len(), expected_rows, "{src}");
    }
}

/// `SHOW DATABASES YIELD *` carries Neo4j's verbose id and polled columns
/// with the single-primary standalone constants: no lag, no tracked
/// transaction id, one primary, no secondaries, no requested topology;
/// `databaseID` is the `db.info()` id and `serverID` the `dbms.info()` id.
#[test]
fn show_databases_yield_star_carries_the_verbose_columns() {
    let result = connection()
        .query("SHOW DATABASE neo4j YIELD *")
        .expect("SHOW DATABASE neo4j YIELD *");
    let cell = |name: &str| {
        let col = result
            .header
            .columns
            .iter()
            .position(|c| c == name)
            .unwrap_or_else(|| panic!("a {name} column in {:?}", result.header.columns));
        result.rows[0][col].clone()
    };
    assert_eq!(cell("databaseID"), Value::String("neo4j".into()));
    assert_eq!(cell("serverID"), Value::String("relate".into()));
    assert_eq!(cell("lastCommittedTxn"), Value::Null);
    assert_eq!(cell("replicationLag"), Value::Int(0));
    assert_eq!(cell("currentPrimariesCount"), Value::Int(1));
    assert_eq!(cell("currentSecondariesCount"), Value::Int(0));
    assert_eq!(cell("requestedPrimariesCount"), Value::Null);
    assert_eq!(cell("requestedSecondariesCount"), Value::Null);
}

/// The verbose columns are `YIELD`-only: a bare `SHOW DATABASES` stays the
/// thirteen default columns.
#[test]
fn a_bare_show_databases_omits_the_verbose_columns() {
    let result = connection().query("SHOW DATABASES").unwrap();
    for hidden in relate_front::show_columns::NON_DEFAULT_DATABASE_COLUMNS {
        assert!(
            !result.header.columns.iter().any(|c| c == hidden),
            "{hidden} must not be a default column: {:?}",
            result.header.columns
        );
    }
    assert_eq!(result.header.columns.len(), 13);
}

/// A statically negative `SKIP`/`LIMIT` after `YIELD` is the compile-time
/// `SyntaxError`, the standalone page statement's rule.
#[test]
fn show_databases_negative_page_bounds_are_syntax_errors() {
    let mut conn = connection();
    for src in [
        "SHOW DATABASES YIELD name ORDER BY name SKIP -1",
        "SHOW DATABASES YIELD name ORDER BY name LIMIT -1",
    ] {
        assert_ce_rejection(
            &mut conn,
            src,
            "NegativeIntegerArgument: SKIP/LIMIT must be non-negative",
            "SyntaxError",
        );
    }
}

/// A non-string database-name parameter is an `ArgumentError`, not a
/// runtime type error.
#[test]
fn show_database_non_string_name_parameter_is_an_argument_error() {
    let mut conn = connection();
    assert_ce_rejection_with_params(
        &mut conn,
        "SHOW DATABASE $db",
        params(&[("db", Value::Int(7))]),
        "Expected parameter $db to have type String but was Long(7)",
        "ArgumentError",
    );
}
