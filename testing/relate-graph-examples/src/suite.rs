//! One dataset's differential run (ADR-0144): load the dump into the
//! reference, pull the whole database into a fresh `relate::Database`
//! through the real CLI, then run every plain adoc statement on both
//! engines and compare.

use std::path::Path;

use relate::value_to_cypher;

use crate::adoc::{
    classify, classify_block, cypher_blocks, strip_limit_skip, Classified, ClassifiedKind,
    ComparisonMode,
};
use crate::diff::{compare_rows, rows_subset, Relation, StatementOrder};
use crate::docker::DatasetTest;
use crate::manifest::Dataset;
use crate::record::{ExecutedOutcome, QueryResult, SkipReason, StatementOutcome, StatementSource};
use crate::reference;
use crate::setup;

/// The reference's rows for one query: Query API v2 JSON values.
type ReferenceRows = Vec<serde_json::Value>;
/// The engine's rows for one query: one flattened list value per row.
type EngineRows = Vec<relate_model::CypherValue>;

/// Options for one dataset run (F-1-13): named fields, so the two flags
/// can never be swapped silently at a call site the way adjacent bare
/// bools can.
#[derive(Debug, Clone, Copy)]
pub struct RunOptions {
    /// Allow network downloads (dumps, adocs, docker image); the caller
    /// decides cold-cache policy.
    pub fetch: bool,
    /// The on-demand apoc flag (ADR-0144): with it, apoc statements also
    /// run; without it they are skipped with the reason.
    pub apoc_enabled: bool,
    /// An experimental property-store attach hook (ADR-0665), run once on
    /// the pulled database before it is connected — the same seam
    /// `relate-query-latency` carries. `None` runs the default store.
    pub attach: Option<relate_test_support::AttachHook>,
}

/// Run one dataset end-to-end. Requires the reference booted with this
/// dataset's dump already loaded (see [`crate::docker::start_with_dumps`]).
///
/// The body is the phase list; each phase is a named helper: phases 1, 3
/// and 4 (artifacts, CLI pull into a fresh directory, opening the pulled
/// copy) live in [`crate::setup`], phase 2 (database registration) is the
/// one `ensure_database` call below, and phases 5–6 (pull verification,
/// the classify/dispatch loop) below.
pub fn run_dataset(
    reference: &DatasetTest,
    dataset: &Dataset,
    workdir: &Path,
    options: RunOptions,
) -> Result<Vec<QueryResult>, String> {
    let adoc = setup::fetch_artifacts(dataset, options.fetch)?;
    // Phase 2 — register the pre-loaded store as a database (the reference
    // volume was loaded before the server booted, so there is no quarantine).
    reference.ensure_database(dataset.name)?;
    let destination = setup::pull_fresh_copy(reference, dataset, workdir)?;
    // Phase 4 — open the pulled copy, then apply the caller's store hook
    // (ADR-0665) while it is quiescent, before anything connects.
    let db = setup::open_pulled_copy(&destination)?;
    if let Some(attach) = options.attach {
        attach(&db).map_err(|e| format!("attaching the property store to pulled copy: {e}"))?;
    }
    let mut conn = db
        .connect()
        .map_err(|e| format!("connecting to pulled {}: {e}", destination.display()))?;
    let mut results = verify_pull(reference, dataset, &mut conn);
    results.extend(run_statements(
        reference,
        dataset,
        &mut conn,
        &adoc,
        options.apoc_enabled,
    )?);
    // Extras run after every adoc statement: the writes among them (the
    // `apoc.periodic.iterate` rewrite) must not shift any adoc comparison.
    results.extend(
        crate::extras::for_dataset(dataset)
            .into_iter()
            .map(|extra| {
                let classified = classify(extra.line, extra.statement, options.apoc_enabled);
                run_classified(reference, dataset, &mut conn, classified)
            }),
    );
    Ok(results)
}

/// Phase 5 — verify the pull copied the whole database: node and
/// relationship counts must match the reference (ADR-0144 ingest
/// verification).
fn verify_pull(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
) -> Vec<QueryResult> {
    [
        "MATCH (n) RETURN count(n) AS c",
        "MATCH ()-[r]->() RETURN count(r) AS c",
    ]
    .into_iter()
    .map(|count_query| {
        verify_count(reference, dataset, conn, count_query).into_record(
            dataset.name,
            StatementSource::PullVerification,
            format!("pull verification: {count_query}"),
            false,
        )
    })
    .collect()
}

fn verify_count(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    count_query: &str,
) -> StatementOutcome {
    let (reference_rows, engine_rows, engine_ms) =
        match query_both_engines(reference, dataset, conn, count_query) {
            Ok(rows) => rows,
            Err(outcome) => return outcome,
        };
    let outcome = match compare_rows(&reference_rows, &engine_rows, StatementOrder::Ordered) {
        Relation::Exact => ExecutedOutcome::Pass,
        Relation::UpToListOrder(why) | Relation::Different(why) => ExecutedOutcome::SetupFailed(
            format!("pull-verification count mismatch (ADR-0176 kind 3): {why}"),
        ),
    };
    StatementOutcome::executed(engine_ms, outcome)
}

/// Phase 6 — run every classified statement on both engines. A dataset
/// whose adoc yields no runnable statements is a failure, not a vacuous
/// pass: a truncated or upstream-changed adoc would otherwise drop the
/// whole dataset's coverage silently. The `Err` is ADR-0176 infrastructure
/// failure kind 4; `fold_outcomes` in the suite test turns it into the
/// run-failing setup-failed outcome.
fn run_statements(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    adoc: &str,
    apoc_enabled: bool,
) -> Result<Vec<QueryResult>, String> {
    let blocks = cypher_blocks(adoc);
    let classified: Vec<Classified> = blocks
        .iter()
        .flat_map(|b| classify_block(b, apoc_enabled))
        .collect();
    let runnable = classified.iter().filter(|c| c.is_runnable()).count();
    if runnable == 0 {
        return Err(format!(
            "{}: adoc produced no runnable statements ({} blocks) — vacuous pass refused",
            dataset.name,
            blocks.len()
        ));
    }
    Ok(classified
        .into_iter()
        .map(|c| run_classified(reference, dataset, conn, c))
        .collect())
}

/// Run one classified statement and build its result record. apoc-ness was
/// decided at classification time (F-1-10): the `ClassifiedKind::Apoc` kind
/// (or a `ClassifiedKind::Skipped` with `SkipReason::Apoc`) is the marker the
/// apoc capture consumes — every apoc-classified statement is marked, whether
/// it ran under the flag or was skipped.
fn run_classified(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    classified: Classified,
) -> QueryResult {
    let apoc = classified.is_apoc();
    // `is_runnable` is the single enumeration of the runnable kind set
    // (F-8-5): it guards the vacuous-pass count in run_statements. The
    // dispatch below is one concern — run the runnable kind — and stays
    // a total match, so a new kind fails to compile here instead of
    // reaching a runtime unreachable!. A skipped statement never reaches
    // the engines; its reason is the outcome.
    let outcome = match &classified.kind {
        ClassifiedKind::Plain(mode) | ClassifiedKind::Apoc(mode) => {
            run_both(reference, dataset, conn, &classified.statement, *mode)
        }
        ClassifiedKind::LimitedSelection => {
            run_both_limited_selection(reference, dataset, conn, &classified.statement)
        }
        ClassifiedKind::Skipped(reason) => StatementOutcome::Skipped(reason.clone()),
    };
    let Classified {
        line, statement, ..
    } = classified;
    outcome.into_record(
        dataset.name,
        StatementSource::AdocLine(line),
        statement,
        apoc,
    )
}

const SYNTAX_ERROR_CODE: &str = "Neo.ClientError.Statement.SyntaxError";

fn reference_run_outcome(context: &str, e: &reference::ReferenceError) -> StatementOutcome {
    match e {
        reference::ReferenceError::TimedOut(why) => {
            StatementOutcome::InconclusiveTimebox(why.clone())
        }
        _ if e.code() == Some(SYNTAX_ERROR_CODE) => StatementOutcome::Skipped(SkipReason::Dialect(
            "the reference rejects this statement's syntax (adoc predates it)",
        )),
        _ => StatementOutcome::ReferenceFailed(format!("{context}: {e}")),
    }
}

fn reference_rows(
    reference: &DatasetTest,
    dataset: &Dataset,
    statement: &str,
    context: &str,
) -> Result<ReferenceRows, StatementOutcome> {
    reference::query(&reference.uri(), dataset.name, statement)
        .map_err(|e| reference_run_outcome(context, &e))
}

fn query_both_engines(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    statement: &str,
) -> Result<(ReferenceRows, EngineRows, f64), StatementOutcome> {
    let reference_rows = reference_rows(reference, dataset, statement, "reference error")?;
    let (engine_ms, engine_result) = run_engine(conn, statement);
    let engine_rows = engine_result.map_err(|e| {
        StatementOutcome::executed(
            engine_ms,
            ExecutedOutcome::Fail(format!("relate error: {e}")),
        )
    })?;
    Ok((reference_rows, engine_rows, engine_ms))
}

struct LimitedSelectionRows {
    limited: ReferenceRows,
    full: ReferenceRows,
    engine: EngineRows,
    engine_ms: f64,
}

fn limited_selection_rows(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    statement: &str,
) -> Result<LimitedSelectionRows, StatementOutcome> {
    let full_statement = strip_limit_skip(statement);
    let full = reference_rows(
        reference,
        dataset,
        &full_statement,
        &format!("reference full-set query error ({full_statement})"),
    )?;
    let (limited, engine, engine_ms) = query_both_engines(reference, dataset, conn, statement)?;
    Ok(LimitedSelectionRows {
        limited,
        full,
        engine,
        engine_ms,
    })
}

fn run_both(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    statement: &str,
    mode: ComparisonMode,
) -> StatementOutcome {
    let (reference_rows, engine_rows, engine_ms) =
        match query_both_engines(reference, dataset, conn, statement) {
            Ok(rows) => rows,
            Err(outcome) => return outcome,
        };
    let relation = match mode {
        ComparisonMode::SchemaVisualization => {
            crate::diff::compare_rows_schema_viz(&reference_rows, &engine_rows)
        }
        ComparisonMode::Rows(order) => compare_rows(&reference_rows, &engine_rows, order),
    };
    let outcome = match relation {
        Relation::Exact => ExecutedOutcome::Pass,
        Relation::UpToListOrder(strict_why) => ExecutedOutcome::PassWithOrderNote(format!(
            "row or list order differs (collect() order and ORDER BY ties are unspecified): \
             {strict_why}"
        )),
        Relation::Different(strict_why) => ExecutedOutcome::Fail(strict_why),
    };
    StatementOutcome::executed(engine_ms, outcome)
}

fn run_both_limited_selection(
    reference: &DatasetTest,
    dataset: &Dataset,
    conn: &mut relate::Connection,
    statement: &str,
) -> StatementOutcome {
    let rows = match limited_selection_rows(reference, dataset, conn, statement) {
        Ok(rows) => rows,
        Err(outcome) => return outcome,
    };
    if rows.engine.len() != rows.limited.len() {
        return StatementOutcome::executed(
            rows.engine_ms,
            ExecutedOutcome::Fail(format!(
                "row count differs: neo4j {} vs relate {} (LIMIT without ORDER BY)",
                rows.limited.len(),
                rows.engine.len()
            )),
        );
    }
    let outcome = match rows_subset(&rows.full, &rows.engine) {
        Ok(()) => ExecutedOutcome::PassWithOrderNote(format!(
            "LIMIT/SKIP without ORDER BY: {} rows, all present in the reference's full result set",
            rows.engine.len()
        )),
        Err(why) => ExecutedOutcome::Fail(why),
    };
    StatementOutcome::executed(rows.engine_ms, outcome)
}

/// Run one statement on the pulled relate copy, returning measured wall time
/// (ms) and flattened rows under the per-query timebox (ADR-0144).
fn run_engine(conn: &mut relate::Connection, statement: &str) -> (f64, Result<EngineRows, String>) {
    let budget = crate::timebox::query_timeout();
    let token = relate::CancelToken::new();
    // Probe clone: after the query returns, only a token the watcher actually
    // cancelled (the query returned the "query cancelled" error) is a timebox —
    // a genuine engine error that happens to land as the budget elapses keeps
    // its real message. The token is caller-driven and the watcher is the sole
    // code holding a clone that can cancel, so `is_cancelled()` alone is the
    // truth (F-1-12).
    let probe = token.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let watcher = {
        let token = token.clone();
        std::thread::spawn(move || {
            if done_rx.recv_timeout(budget).is_err() {
                token.cancel();
            }
        })
    };
    let started = std::time::Instant::now();
    let result = conn.query_with_params_cancellable(statement, Default::default(), token);
    let engine_ms = started.elapsed().as_secs_f64() * 1000.0;
    let _ = done_tx.send(());
    let result = result.map_err(|e| {
        if probe.is_cancelled() {
            format!("relate query exceeded the {}s timebox", budget.as_secs())
        } else {
            e.to_string()
        }
    });
    let _ = watcher.join();
    let rows = match result {
        Ok(result) => result
            .rows
            .iter()
            .map(|cells| {
                relate_model::CypherValue::List(cells.iter().map(value_to_cypher).collect())
            })
            .collect(),
        Err(e) => return (engine_ms, Err(e)),
    };
    (engine_ms, Ok(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::SkipReason;
    use crate::reference::ReferenceError;

    /// F-6-3/F-6-6/F-6-9: the reference-error policy classifies on the
    /// typed Neo4j error code parsed from the Query API v2 error body —
    /// a syntax error skips, any other code fails.
    #[test]
    fn reference_error_policy_maps_syntax_error_to_skip_and_others_to_fail() {
        // Representative Query API v2 error bodies, as the reference
        // returns them on a non-2xx reply.
        let syntax_body = r#"{"errors":[{"code":"Neo.ClientError.Statement.SyntaxError","message":"Invalid input 'WIP': expected an expression (line 1, column 8 (offset: 7))"}]}"#;
        let not_found_body = r#"{"errors":[{"code":"Neo.ClientError.Database.DatabaseNotFound","message":"Graph not found: movies"}]}"#;
        let syntax = ReferenceError::from(relate_load::LoadError::Http {
            status: 400,
            reply: syntax_body.to_string(),
        });
        match reference_run_outcome("reference error", &syntax) {
            StatementOutcome::Skipped(SkipReason::Dialect(why)) => {
                assert!(why.contains("syntax"), "{why}")
            }
            other => panic!("syntax error must skip: {other:?}"),
        }
        let not_found = ReferenceError::from(relate_load::LoadError::Http {
            status: 404,
            reply: not_found_body.to_string(),
        });
        match reference_run_outcome("reference error", &not_found) {
            StatementOutcome::ReferenceFailed(why) => {
                assert!(why.contains("reference error"), "{why}");
                assert!(why.contains("DatabaseNotFound"), "{why}");
            }
            other => panic!("non-syntax reference error must fail: {other:?}"),
        }
        let transport = ReferenceError::Other("reference query failed: connection refused".into());
        assert!(
            matches!(
                reference_run_outcome("reference error", &transport),
                StatementOutcome::ReferenceFailed(_)
            ),
            "transport error must fail"
        );
    }

    #[test]
    fn reference_timebox_maps_to_inconclusive_at_every_call_site() {
        let timed_out =
            || ReferenceError::TimedOut("reference query exceeded the 20s timebox".to_string());
        match reference_run_outcome("reference error", &timed_out()) {
            StatementOutcome::InconclusiveTimebox(why) => assert!(why.contains("timebox"), "{why}"),
            other => panic!("a reference timebox must be inconclusive: {other:?}"),
        }
        match reference_run_outcome(
            "reference full-set query error (MATCH (n) RETURN n)",
            &timed_out(),
        ) {
            StatementOutcome::InconclusiveTimebox(why) => assert!(why.contains("timebox"), "{why}"),
            other => panic!("a full-set reference timebox must be inconclusive: {other:?}"),
        }
        assert!(
            matches!(
                reference_run_outcome("reference error", &timed_out()),
                StatementOutcome::InconclusiveTimebox(_)
            ),
            "a pull-verification reference timebox must be inconclusive"
        );
    }

    #[test]
    fn coded_reference_errors_bypass_the_timebox_mapping() {
        let syntax_body = r#"{"errors":[{"code":"Neo.ClientError.Statement.SyntaxError","message":"Invalid input 'WIP'"}]}"#;
        let syntax = ReferenceError::from(relate_load::LoadError::Http {
            status: 400,
            reply: syntax_body.to_string(),
        });
        assert!(
            matches!(
                reference_run_outcome("reference error", &syntax),
                StatementOutcome::Skipped(SkipReason::Dialect(_))
            ),
            "a coded syntax error must still skip"
        );
    }
}
