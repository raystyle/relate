//! The row cap for agent-driven runs (ADR-0196): the default-cap policy
//! and the `RELATE_MAX_ROWS` variable — the detection vocabulary and
//! the agent-mode resolution (ADR-0407's ladder) live in `agent_vars`,
//! consumed here as one decided fact. The cut's record is the
//! formatter's one `RowCap` bundle (ADR-0403) — the machine modes render
//! it in-band; the stderr warning here is the human's channel and the
//! only one the `csv`, `cypher` and `table` modes have.

use indexmap::IndexMap;
use relate_formatter::{RowCap, RowCapBy};
use relate_model::CypherValue;

/// The cap applied when agent mode is in effect and nothing else says
/// otherwise (ADR-0196).
pub(crate) const DEFAULT_AGENT_MAX_ROWS: usize = relate_model::wire::DEFAULT_MAX_ROWS;

/// The byte budget of an agent run's rendered rows (ADR-0880): the cut
/// lands at whichever of the row cap and this budget binds first.
pub(crate) const DEFAULT_AGENT_MAX_BYTES: usize = relate_model::wire::DEFAULT_MAX_BYTES;

/// The effective row cap for a run (ADR-0196/0405): `None` is unlimited.
///
/// An explicit `--max-rows` wins, then `RELATE_MAX_ROWS`; with
/// neither, the cap is [`DEFAULT_AGENT_MAX_ROWS`] when the agent mode
/// (already resolved — detection gated on the terminal, or an explicit
/// `--agent-mode`/`RELATE_AGENT_MODE=1` override, ADR-0407) is on.
/// `0` always means unlimited.
pub(crate) fn effective_max_rows(
    flag: Option<usize>,
    env: &dyn Fn(&str) -> Option<String>,
    agent_on: bool,
) -> Result<Option<usize>, String> {
    let explicit = match flag {
        Some(n) => Some(n),
        None => env_max_rows(env)?,
    };
    Ok(match explicit {
        Some(0) => None,
        Some(n) => Some(n),
        None => agent_on.then_some(DEFAULT_AGENT_MAX_ROWS),
    })
}

/// The effective byte budget for a run (ADR-0880): `None` is unlimited.
///
/// `RELATE_MAX_OUTPUT_BYTES` wins (`0` = unlimited); with it unset the
/// budget is [`DEFAULT_AGENT_MAX_BYTES`] under the resolved agent mode, and
/// lifted by an explicit `--max-rows 0` / `RELATE_MAX_ROWS=0` — "all rows"
/// means all of them, not all within 64 KiB. Outside agent mode no budget
/// applies, as the row cap alone did before.
pub(crate) fn effective_max_bytes(
    rows_flag: Option<usize>,
    env: &dyn Fn(&str) -> Option<String>,
    agent_on: bool,
) -> Result<Option<usize>, String> {
    if let Some(raw) = env("RELATE_MAX_OUTPUT_BYTES").filter(|v| !v.trim().is_empty()) {
        return match parse_max_rows(raw.trim())
            .map_err(|e| format!("invalid RELATE_MAX_OUTPUT_BYTES: {e}"))?
        {
            0 => Ok(None),
            n => Ok(Some(n)),
        };
    }
    let rows_lifted = match rows_flag {
        Some(n) => n == 0,
        None => env_max_rows(env)? == Some(0),
    };
    Ok((agent_on && !rows_lifted).then_some(DEFAULT_AGENT_MAX_BYTES))
}

/// [`effective_max_bytes`] against the real environment.
pub(crate) fn effective_max_bytes_from_env(
    rows_flag: Option<usize>,
    agent_on: bool,
) -> Result<Option<usize>, String> {
    effective_max_bytes(rows_flag, &crate::env::real_env, agent_on)
}

/// The byte cut (ADR-0880): the longest prefix of `rows` whose rendered
/// wire JSON fits `budget` (a comma per row counted), at least one row — a
/// budget below one row still answers with it. `total` is the rows the
/// statement produced; the returned record (`by` bytes) is `Some` when it cut.
pub(crate) fn cut_to_byte_budget(
    rows: &mut Vec<IndexMap<String, CypherValue>>,
    columns: &[String],
    budget: usize,
    total: usize,
) -> Option<RowCap> {
    let mut bytes = 0usize;
    for (index, row) in rows.iter().enumerate() {
        bytes += relate_model::wire::rendered_row_bytes(&relate_model::wire::row_to_wire_json(
            columns, row,
        ));
        if bytes > budget && index > 0 {
            rows.truncate(index);
            return Some(RowCap {
                total,
                by: RowCapBy::Bytes,
            });
        }
    }
    None
}

/// `RELATE_MAX_ROWS`, if set to something other than blanks.
fn env_max_rows(env: &dyn Fn(&str) -> Option<String>) -> Result<Option<usize>, String> {
    let Some(raw) = env("RELATE_MAX_ROWS").filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    parse_max_rows(raw.trim())
        .map(Some)
        .map_err(|e| format!("invalid RELATE_MAX_ROWS: {e}"))
}

/// [`effective_max_rows`] against the real environment, over the
/// already-resolved agent mode (ADR-0407 — one resolution, consumed).
pub(crate) fn effective_max_rows_from_env(
    flag: Option<usize>,
    agent_on: bool,
) -> Result<Option<usize>, String> {
    effective_max_rows(flag, &crate::env::real_env, agent_on)
}

/// The stderr warning for a capped result (ADR-0196): it names both counts
/// and the opt-out, so a short result is never mistaken for a complete one.
/// The machine modes carry the same fact in-band as the `rowCap` record
/// (ADR-0403 — kept is the rendered rows themselves); this warning stays
/// the human's channel and the only one the `csv`, `cypher` and `table`
/// modes have.
pub(crate) fn truncation_warning(cap: RowCap, kept: usize) -> String {
    // Each bound names the knob that lifts it (ADR-0880).
    let (by, lift) = match cap.by {
        RowCapBy::Rows => ("", "pass --max-rows 0 for all rows"),
        RowCapBy::Bytes => (
            " by the output byte budget",
            "set RELATE_MAX_OUTPUT_BYTES=0 (or pass --max-rows 0 in agent mode) for all rows",
        ),
    };
    format!(
        "warning: result truncated to {kept} rows{by} (the statement returned {}); {lift}, or page with SKIP/LIMIT",
        cap.total
    )
}

/// The cap decision (ADR-0196), one derivation: the rows to render and the
/// cut's record — `None` in the pair means no cut (the rendered rows are
/// all of them). Decided from the count alone, before any row is
/// converted, so the cap bounds the conversion work. The record is the
/// formatter's one row-cap fact (ADR-0403): the total it cannot derive;
/// the machine modes read kept off their rows.
pub(crate) fn truncation(total: usize, max_rows: Option<usize>) -> (usize, Option<RowCap>) {
    let Some(cap) = max_rows else {
        return (total, None);
    };
    (
        cap.min(total),
        (total > cap).then_some(RowCap {
            total,
            by: RowCapBy::Rows,
        }),
    )
}

/// Parse a `--max-rows` / `RELATE_MAX_ROWS` value: a non-negative integer.
pub(crate) fn parse_max_rows(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("'{value}' is not a non-negative integer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::env_of;

    #[test]
    fn default_cap_follows_the_resolved_agent_mode() {
        // The mode arrives decided (ADR-0407): on — from detection gated on
        // the terminal, or an explicit override — caps; off does not.
        assert_eq!(effective_max_rows(None, &env_of(&[]), true), Ok(Some(100)));
        assert_eq!(effective_max_rows(None, &env_of(&[]), false), Ok(None));
    }

    #[test]
    fn explicit_values_win_and_zero_is_unlimited() {
        assert_eq!(effective_max_rows(Some(5), &env_of(&[]), true), Ok(Some(5)));
        assert_eq!(effective_max_rows(Some(0), &env_of(&[]), true), Ok(None));
        // An explicit cap applies with the agent mode off too.
        assert_eq!(
            effective_max_rows(Some(5), &env_of(&[]), false),
            Ok(Some(5))
        );
    }

    #[test]
    fn env_var_sets_the_default_and_the_flag_overrides_it() {
        let env = env_of(&[("RELATE_MAX_ROWS", "7")]);
        assert_eq!(effective_max_rows(None, &env, true), Ok(Some(7)));
        assert_eq!(effective_max_rows(Some(3), &env, true), Ok(Some(3)));
        let zero = env_of(&[("RELATE_MAX_ROWS", "0")]);
        assert_eq!(effective_max_rows(None, &zero, true), Ok(None));
        // A blank value falls through to the resolved mode's default.
        let blank = env_of(&[("RELATE_MAX_ROWS", "  ")]);
        assert_eq!(effective_max_rows(None, &blank, true), Ok(Some(100)));
    }

    #[test]
    fn truncation_is_decided_from_the_count_alone() {
        assert!(truncation(5, None).1.is_none());
        assert!(truncation(5, Some(5)).1.is_none());
        assert!(truncation(5, Some(9)).1.is_none());
        let (kept, cut) = truncation(5, Some(2));
        assert_eq!(kept, 2);
        let cut = cut.expect("5 > 2");
        assert_eq!(cut.total, 5);
        assert_eq!(
            truncation_warning(cut, kept),
            "warning: result truncated to 2 rows (the statement returned 5); pass --max-rows 0 for all rows, or page with SKIP/LIMIT"
        );
    }

    #[test]
    fn a_bad_env_value_is_an_error_naming_the_variable() {
        let env = env_of(&[("RELATE_MAX_ROWS", "lots")]);
        let err = effective_max_rows(None, &env, false).unwrap_err();
        assert!(err.contains("RELATE_MAX_ROWS"), "{err}");
        assert!(parse_max_rows("-1").is_err());
        assert_eq!(parse_max_rows("12"), Ok(12));
    }

    #[test]
    fn byte_budget_follows_agent_mode_and_lifts_with_the_row_cap() {
        // ADR-0880: the agent run's budget is 64 KiB; outside agent mode
        // there is none; "all rows" lifts it too.
        let none = env_of(&[]);
        assert_eq!(effective_max_bytes(None, &none, true), Ok(Some(65536)));
        assert_eq!(effective_max_bytes(None, &none, false), Ok(None));
        assert_eq!(effective_max_bytes(Some(0), &none, true), Ok(None));
        assert_eq!(effective_max_bytes(Some(5), &none, true), Ok(Some(65536)));
        let lifted = env_of(&[("RELATE_MAX_ROWS", "0")]);
        assert_eq!(effective_max_bytes(None, &lifted, true), Ok(None));
    }

    #[test]
    fn output_bytes_env_overrides_and_zero_is_unlimited() {
        let env = env_of(&[("RELATE_MAX_OUTPUT_BYTES", "128")]);
        assert_eq!(effective_max_bytes(None, &env, true), Ok(Some(128)));
        assert_eq!(effective_max_bytes(None, &env, false), Ok(Some(128)));
        let zero = env_of(&[("RELATE_MAX_OUTPUT_BYTES", "0")]);
        assert_eq!(effective_max_bytes(None, &zero, true), Ok(None));
        let bad = env_of(&[("RELATE_MAX_OUTPUT_BYTES", "x")]);
        assert!(effective_max_bytes(None, &bad, true)
            .unwrap_err()
            .contains("RELATE_MAX_OUTPUT_BYTES"));
    }

    #[test]
    fn the_byte_cut_keeps_a_prefix_and_never_fewer_than_one_row() {
        let columns = vec!["i".to_string()];
        let make = |n: i64| -> Vec<IndexMap<String, CypherValue>> {
            (0..n)
                .map(|i| IndexMap::from([("i".to_string(), CypherValue::Int(i))]))
                .collect()
        };
        // `{"i":0}` is 7 bytes + 1 comma per row.
        let mut rows = make(10);
        assert!(cut_to_byte_budget(&mut rows, &columns, 24, 10).is_some());
        assert_eq!(rows.len(), 3);
        let mut rows = make(10);
        assert!(cut_to_byte_budget(&mut rows, &columns, 1000, 10).is_none());
        assert_eq!(rows.len(), 10);
        let mut rows = make(10);
        assert!(cut_to_byte_budget(&mut rows, &columns, 1, 10).is_some());
        assert_eq!(rows.len(), 1);
    }
}
