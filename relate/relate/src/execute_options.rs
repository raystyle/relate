//! The per-call options of one wire-envelope statement run (ADR-0816): the
//! JSON options object a binding hands beside the statement and its
//! parameters. One key today — `readOnly` — arms the connection's
//! [`AccessMode::Read`] (ADR-0742) for that call alone.

use crate::{execute_wire, execute_wire_text, AccessMode, Connection};

/// The accepted keys. Unknown keys are refused (`deny_unknown_fields`) so a
/// misspelt key never silently leaves the writable default in force.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExecuteOptions {
    /// `true` runs the statement under [`AccessMode::Read`]; `false` or
    /// absent leaves the connection's mode as it is.
    #[serde(default)]
    read_only: bool,
}

impl ExecuteOptions {
    /// Decode options JSON text; `None` or blank means none.
    fn from_json(text: Option<&str>) -> Result<Self, serde_json::Value> {
        match crate::binding::non_blank(text) {
            None => Ok(Self::default()),
            Some(text) => serde_json::from_str(text)
                .map_err(|e| crate::error_envelope(&format!("invalid execute options: {e}"))),
        }
    }
}

/// [`execute_wire`] with per-call options: `options_json` is a JSON object
/// (`None` or blank means none) with the key `readOnly` (boolean). With
/// `readOnly: true` the statement runs under [`AccessMode::Read`]: a
/// statement that would change the graph or the catalog is refused by the
/// engine's plan gate before any work is done, as an `error` in the
/// envelope with no stats, and the connection's previous access mode is
/// back afterwards whatever the outcome. Options that do not decode
/// (unknown key, wrong type, not an object) are an error envelope and the
/// statement does not run. The WASM `execute` is this function.
///
/// ```
/// use relate::{execute_wire_with_options, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// let refused = execute_wire_with_options(&mut conn, "CREATE (:N)", None, Some(r#"{"readOnly": true}"#));
/// assert!(refused["error"].as_str().unwrap().contains("read access mode"));
/// // The same connection writes again on the next call.
/// let wrote = execute_wire_with_options(&mut conn, "CREATE (:N)", None, None);
/// assert!(wrote["error"].is_null());
/// # Ok::<(), relate::Error>(())
/// ```
pub fn execute_wire_with_options(
    conn: &mut Connection,
    query: &str,
    params_json: Option<&str>,
    options_json: Option<&str>,
) -> serde_json::Value {
    with_options(conn, options_json, |c| execute_wire(c, query, params_json))
        .unwrap_or_else(|refusal| refusal)
}

/// The per-call options' orchestration, shared by the value and text forms:
/// decode `options_json` (options that do not decode are the refusal
/// envelope, as `Err`, and nothing runs), then run the statement under the
/// access mode the options arm, restored afterwards whatever the outcome.
fn with_options<T>(
    conn: &mut Connection,
    options_json: Option<&str>,
    run: impl FnOnce(&mut Connection) -> T,
) -> Result<T, serde_json::Value> {
    let options = ExecuteOptions::from_json(options_json)?;
    Ok(conn.with_access_mode(options.read_only.then_some(AccessMode::Read), run))
}

/// [`execute_wire_with_options`] as the envelope's JSON text
/// ([`crate::execute_wire_text`]'s streamed, charged form, with the same
/// bytes): the WASM `execute` is this function.
///
/// ```
/// use relate::{execute_wire_with_options_text, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// let refused = execute_wire_with_options_text(&mut conn, "CREATE (:N)", None, Some(r#"{"readOnly": true}"#));
/// assert!(refused.contains("read access mode"));
/// # Ok::<(), relate::Error>(())
/// ```
pub fn execute_wire_with_options_text(
    conn: &mut Connection,
    query: &str,
    params_json: Option<&str>,
    options_json: Option<&str>,
) -> String {
    with_options(conn, options_json, |c| {
        execute_wire_text(c, query, params_json)
    })
    .unwrap_or_else(|refusal| refusal.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Database;

    fn run(conn: &mut Connection, q: &str, opts: Option<&str>) -> serde_json::Value {
        execute_wire_with_options(conn, q, None, opts)
    }

    const RO: Option<&str> = Some(r#"{"readOnly":true}"#);

    #[test]
    fn a_write_is_refused_with_no_stats_and_leaves_the_data() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        let refused = run(&mut conn, "CREATE (:N {id: 1})", RO);
        assert!(refused["error"]
            .as_str()
            .unwrap()
            .contains("Writing in read access mode not allowed"));
        assert_eq!(refused["stats"], json!({}));
        assert_eq!(refused["rows"], json!([]));
        let count = run(&mut conn, "MATCH (n:N) RETURN count(n) AS c", None);
        assert_eq!(count["rows"][0]["c"], 0);
    }

    #[test]
    fn reads_run_including_a_read_only_call_subquery() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        run(&mut conn, "CREATE (:N {id: 1})", None);
        for q in [
            "RETURN 1 AS n",
            "MATCH (n:N) RETURN n.id AS id",
            "CALL () { MATCH (n:N) RETURN n.id AS id } RETURN id",
        ] {
            let ok = run(&mut conn, q, RO);
            assert!(ok["error"].is_null(), "{q}: {ok}");
        }
    }

    #[test]
    fn the_mode_is_restored_after_a_refusal_a_read_and_a_bad_statement() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        for q in ["CREATE (:N)", "RETURN 1 AS n", "MATCH (n RETURN n"] {
            run(&mut conn, q, RO);
            assert_eq!(conn.access_mode, AccessMode::Write, "{q}");
        }
        assert!(run(&mut conn, "CREATE (:N)", None)["error"].is_null());
    }

    #[test]
    fn the_mode_is_restored_when_the_armed_call_unwinds() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            conn.with_access_mode(Some(AccessMode::Read), |_| panic!("armed call fails"));
        }));
        assert!(unwound.is_err());
        assert_eq!(conn.access_mode, AccessMode::Write);
        assert!(run(&mut conn, "CREATE (:N)", None)["error"].is_null());
    }

    #[test]
    fn a_connection_already_read_stays_read_after_the_call() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        conn.set_access_mode(AccessMode::Read);
        run(&mut conn, "RETURN 1", RO);
        assert_eq!(conn.access_mode, AccessMode::Read);
        // `readOnly: false` never widens a connection that is read.
        assert!(run(&mut conn, "CREATE (:N)", Some(r#"{"readOnly":false}"#))["error"].is_string());
    }

    #[test]
    fn a_refusal_inside_an_explicit_transaction_fails_it_like_any_statement_error() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        conn.begin().unwrap();
        assert!(run(&mut conn, "CREATE (:N)", RO)["error"].is_string());
        // The engine's rule (ADR-0028): a statement error fails the
        // transaction, a gate refusal included; the caller rolls back.
        let next = run(&mut conn, "RETURN 1 AS n", None);
        assert!(
            next["error"]
                .as_str()
                .unwrap()
                .contains("rollback required"),
            "{next}"
        );
        conn.rollback().unwrap();
        assert_eq!(conn.access_mode, AccessMode::Write);
        assert_eq!(
            run(&mut conn, "MATCH (n:N) RETURN count(n) AS c", None)["rows"][0]["c"],
            0
        );
    }

    #[test]
    fn parameterised_and_procedure_writes_are_refused() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        let by_param = execute_wire_with_options(
            &mut conn,
            "UNWIND $xs AS x CREATE (:N {id: x})",
            Some(r#"{"xs":[1,2]}"#),
            RO,
        );
        assert!(by_param["error"]
            .as_str()
            .unwrap()
            .contains("read access mode"));
        let proc_write = run(&mut conn, "CALL db.createLabel('L')", RO);
        assert!(proc_write["error"]
            .as_str()
            .unwrap()
            .contains("read access mode"));
    }

    #[test]
    fn bad_options_are_an_error_envelope_and_the_statement_does_not_run() {
        let db = Database::open(":memory:").unwrap();
        let mut conn = db.connect().unwrap();
        for bad in [r#"{"readonly":true}"#, r#"{"readOnly":"yes"}"#, "[1]", "{"] {
            let e = run(&mut conn, "CREATE (:N)", Some(bad));
            assert!(
                e["error"]
                    .as_str()
                    .unwrap()
                    .contains("invalid execute options"),
                "{bad}"
            );
        }
        assert_eq!(
            run(&mut conn, "MATCH (n:N) RETURN count(n) AS c", None)["rows"][0]["c"],
            0
        );
        // Blank and absent mean none.
        assert!(run(&mut conn, "CREATE (:N)", Some("  "))["error"].is_null());
    }
}
