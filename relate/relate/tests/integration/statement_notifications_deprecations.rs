//! The deprecated-name notification family (ADR-0363 decision 5): the
//! deprecated built-in function and procedure call sites — `id()` and its
//! SEARCH-filter-consumed twins, the deprecated vector procedure, and the
//! deprecated aggregate aliases (ADR-0918) — each reporting one `01N01`
//! per call site.

use crate::common;

use common::fixtures::connection;
use common::rows::{has_notification, kinds, run};
use relate_model::wire::NotificationKind;

/// Acceptance 4: `id()` is deprecated, read from the executor's function
/// catalog (`deprecated`/`deprecated_by`, the `SHOW FUNCTIONS` facts), and
/// the remedy names the catalog's `elementId` replacement.
#[test]
fn deprecated_function_reads_the_function_catalog() {
    let mut conn = connection();
    let explained = conn.query("EXPLAIN MATCH (n) RETURN id(n)").unwrap();
    assert_eq!(kinds(&explained), [NotificationKind::DeprecatedFunction]);
    let notification = &explained.notifications()[0];
    assert_eq!(
        notification.code(),
        "Neo.ClientNotification.Statement.FeatureDeprecationWarning"
    );
    assert_eq!(notification.gql_status(), "01N01");
    assert_eq!(notification.category().as_str(), "DEPRECATION");
    assert_eq!(notification.title(), "Deprecated function");
    assert!(
        notification.description().contains("id()"),
        "the description names the deprecated function: {}",
        notification.description()
    );

    let replacement = relate_executor::builtin_function_deprecation("id")
        .expect("the catalog marks id deprecated");
    assert!(
        replacement.display().contains("elementId"),
        "the catalog's display names elementId: {}",
        replacement.display()
    );
    assert_eq!(
        notification.remedy(),
        "Use `elementId` instead.",
        "the instance remedy renders the function identifier, never the catalog's prose sentence"
    );
    assert!(
        !notification.remedy().contains("consider using"),
        "the catalog's prose never reaches the remedy: {}",
        notification.remedy()
    );

    let element_id = conn.query("EXPLAIN MATCH (n) RETURN elementId(n)").unwrap();
    assert!(
        element_id.notifications().is_empty(),
        "elementId is not deprecated: {:?}",
        element_id.notifications()
    );
}

/// The SEARCH filter decomposition consumes every `id(<binding
/// variable>)` left-hand side into its `IdInSet` predicate shape, so
/// those call sites never reach the expression walk. The Match arm
/// reads the count off the source spec instead and reports one
/// deprecation per predicate — the corpus asserts one notification per
/// `id()` occurrence, two in the id-fed match filter (the collected
/// right-hand call and the filter's own left-hand side).
#[test]
fn a_search_match_filter_reports_each_id_call_site_once() {
    let mut conn = connection();
    run(&mut conn, "CREATE VECTOR INDEX v FOR (p:P) ON p.embed");
    run(&mut conn, "CREATE (:P {embed: [1.0]})");
    let explained = conn
        .query(
            "EXPLAIN MATCH (n:P) WITH collect(id(n)) AS ids \
             MATCH (m:P) SEARCH m IN (VECTOR INDEX v FOR [1.0] WHERE id(m) IN ids LIMIT 1) \
             RETURN m",
        )
        .unwrap();
    assert_eq!(
        kinds(&explained),
        [
            NotificationKind::DeprecatedFunction,
            NotificationKind::DeprecatedFunction,
        ],
        "one 01N01 per id() call site — the RHS expression walk's, plus \
         the decomposed IdInSet left-hand side's: {:?}",
        explained.notifications()
    );

    // The bare entity-set form has no id() call site: no deprecation.
    let entity = conn
        .query(
            "EXPLAIN MATCH (n:P) WITH collect(n) AS cands \
             MATCH (m:P) SEARCH m IN (VECTOR INDEX v FOR [1.0] WHERE m IN cands LIMIT 1) \
             RETURN m",
        )
        .unwrap();
    assert!(
        !has_notification(&entity, NotificationKind::DeprecatedFunction),
        "the entity-set match filter carries no id() call: {:?}",
        entity.notifications()
    );
}

/// The misspelled legacy standard-deviation aliases are deprecated onto
/// the graduated spellings: each `stdev_pop`/`stdev_samp` call site —
/// any casing, any clause position, nested bodies included — raises one
/// 01N01 naming the authored spelling and its `stdDev_*` replacement,
/// while every other spelling of the four, and every other alias, stays
/// silent.
#[test]
fn deprecated_aggregate_aliases_report_once_per_call_site() {
    let mut conn = connection();
    let explained = conn
        .query("EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stdev_pop(x)")
        .unwrap();
    assert_eq!(kinds(&explained), [NotificationKind::DeprecatedFunction]);
    let notification = &explained.notifications()[0];
    assert_eq!(notification.gql_status(), "01N01");
    assert_eq!(
        notification.description(),
        "The function `stdev_pop()` is deprecated."
    );
    assert_eq!(notification.remedy(), "Use `stdDev_pop` instead.");
    let samp = conn
        .query("EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stdev_samp(x)")
        .unwrap();
    assert_eq!(kinds(&samp), [NotificationKind::DeprecatedFunction]);
    assert_eq!(
        samp.notifications()[0].description(),
        "The function `stdev_samp()` is deprecated."
    );
    assert_eq!(
        samp.notifications()[0].remedy(),
        "Use `stdDev_samp` instead."
    );

    // The authored casing is preserved: the description names the call
    // exactly as written.
    let upper = conn
        .query("EXPLAIN UNWIND [1.0, 2.0] AS x RETURN STDEV_POP(x)")
        .unwrap();
    assert_eq!(
        upper.notifications()[0].description(),
        "The function `STDEV_POP()` is deprecated."
    );

    // One notification per call site, occurrence-scoped like `id()`'s:
    // a WITH item, a differently-cased sibling and a subquery body all
    // report.
    let sites = conn
        .query(
            "EXPLAIN UNWIND [1.0, 2.0] AS x \
             WITH stdev_pop(x) AS a, STDEV_SAMP(x) AS b \
             CALL () { RETURN stdev_pop(1) AS i } \
             RETURN a, b, i",
        )
        .unwrap();
    assert_eq!(
        kinds(&sites),
        [
            NotificationKind::DeprecatedFunction,
            NotificationKind::DeprecatedFunction,
            NotificationKind::DeprecatedFunction,
        ],
        "one 01N01 per call site: {:?}",
        sites.notifications()
    );

    // The canonical names, the graduated spellings and the other aliases
    // are not deprecated: no notification.
    for silent in [
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stDev(x)",
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stDevP(x)",
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stddev_pop(x)",
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN stddev_samp(x)",
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN collect_list(x)",
        "EXPLAIN UNWIND [1.0, 2.0] AS x RETURN percentile_cont(x, 0.5)",
    ] {
        let silent_result = conn.query(silent).unwrap();
        assert!(
            silent_result.notifications().is_empty(),
            "{silent}: {:?}",
            silent_result.notifications()
        );
    }
}

/// The deprecated aliases still execute identically to the aggregates
/// they alias, keep their authored column names, a repeated (cached)
/// run answers identically and never silences a later `EXPLAIN`, and
/// `PROFILE` carries the notification beside the rows.
#[test]
fn deprecated_aggregate_aliases_execute_identically_and_keep_notifying() {
    let mut conn = connection();
    let statement = "UNWIND [2.0, 4.0, 4.0, 5.0] AS x \
                     RETURN stdev_pop(x) AS pop, stDevP(x) AS canonical_pop, \
                     stdev_samp(x) AS samp, stDev(x) AS canonical_samp";
    let first = conn.query(statement).unwrap();
    assert_eq!(
        first.header.columns,
        ["pop", "canonical_pop", "samp", "canonical_samp"]
    );
    let [row] = first.rows.as_slice() else {
        panic!("one aggregate row expected, got {:?}", first.rows);
    };
    assert_eq!(row[0], row[1], "stdev_pop executes as stDevP");
    assert_eq!(row[2], row[3], "stdev_samp executes as stDev");

    let unaliased = conn.query("UNWIND [2.0] AS x RETURN stdev_pop(x)").unwrap();
    assert_eq!(unaliased.header.columns, ["stdev_pop(x)"]);

    // The second run of the same statement — served from the plan cache —
    // answers identically, and a later EXPLAIN still notifies.
    let second = conn.query(statement).unwrap();
    assert_eq!(second.rows, first.rows);
    let explained = conn
        .query("EXPLAIN UNWIND [2.0, 4.0, 4.0, 5.0] AS x RETURN stdev_pop(x) AS pop")
        .unwrap();
    assert_eq!(kinds(&explained), [NotificationKind::DeprecatedFunction]);

    let profiled = conn
        .query("PROFILE UNWIND [2.0] AS x RETURN stdev_pop(x)")
        .unwrap();
    assert_eq!(kinds(&profiled), [NotificationKind::DeprecatedFunction]);
    assert_eq!(profiled.rows.len(), 1);
}

/// Acceptance 5: the registry's deprecated `db.index.vector.queryNodes`
/// signature produces the procedure deprecation naming `SEARCH`.
#[test]
fn deprecated_procedure_reads_the_procedure_registry() {
    let mut conn = connection();
    let statement = "CALL db.index.vector.queryNodes('vidx', 5, [1.0, 0.0]) YIELD node RETURN node";
    let explained = conn.query(&format!("EXPLAIN {statement}")).unwrap();
    assert_eq!(kinds(&explained), [NotificationKind::DeprecatedProcedure]);
    let notification = &explained.notifications()[0];
    assert_eq!(
        notification.code(),
        "Neo.ClientNotification.Statement.FeatureDeprecationWarning"
    );
    assert_eq!(notification.gql_status(), "01N01");
    assert_eq!(notification.title(), "Deprecated procedure");
    assert!(notification
        .description()
        .contains("db.index.vector.queryNodes"));

    let signature = relate_executor::builtin_procedure_signature("db.index.vector.queryNodes")
        .expect("the registry lists the procedure");
    let replacement = signature
        .deprecated_by
        .expect("a deprecated registry entry names its replacement");
    assert_eq!(replacement.display(), "SEARCH");
    assert_eq!(
        notification.remedy(),
        "Use the `SEARCH` clause instead.",
        "SEARCH is a clause, so the remedy names it as one"
    );
}
