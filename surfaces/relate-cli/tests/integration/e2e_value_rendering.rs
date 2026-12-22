//! End-to-end value rendering contracts across CLI output modes.

use crate::support;
use relate_formatter::Mode;
use support::{run_cli, CliRunOptions as Opts};

fn mode_stdout(mode: &Mode, query: &str) -> String {
    let name = mode.name();
    let (status, stdout, stderr) = run_cli(Opts::new(&["--mode", name, query]));
    assert!(status.success(), "--mode {name} failed: {stderr}");
    stdout
}

#[test]
fn test_non_finite_floats_render_as_infinity_across_modes() {
    // ADR-0858: division by zero producing ±Infinity and NaN renders as
    // `Infinity`, `-Infinity`, and `NaN` across every CLI output mode — never
    // `Inf` or `-Inf`.
    let query = "RETURN 5.0 / 0.0 AS pos, -5.0 / 0.0 AS neg, 0.0 / 0.0 AS nan";
    let expected_row = serde_json::json!({"pos": "Infinity", "neg": "-Infinity", "nan": "NaN"});
    let expected_rows = serde_json::json!([expected_row]);

    for mode in Mode::all() {
        match mode {
            // Speedscope renders a PROFILE plan tree, not row data.
            Mode::Speedscope => continue,
            Mode::Table | Mode::Markdown => {
                let stdout = mode_stdout(&mode, query);
                assert!(
                    stdout.contains("| Infinity | -Infinity | NaN |"),
                    "{} stdout: {stdout}",
                    mode.name()
                );
            }
            Mode::Csv => {
                // CSV's formula-injection guard prefixes leading `-` with `'`.
                assert_eq!(
                    mode_stdout(&mode, query),
                    "pos,neg,nan\nInfinity,'-Infinity,NaN\n"
                );
            }
            Mode::Json => {
                let stdout = mode_stdout(&mode, query);
                assert_eq!(support::json_of(&stdout)["data"], expected_rows);
            }
            Mode::Jsonl => {
                let stdout = mode_stdout(&mode, query);
                assert_eq!(support::json_of(&stdout), expected_row);
            }
            Mode::Envelope => {
                let stdout = mode_stdout(&mode, query);
                assert_eq!(support::json_of(&stdout)["rows"], expected_rows);
            }
            Mode::Toon => {
                let stdout = mode_stdout(&mode, query);
                assert!(
                    stdout.starts_with(
                        "rows[1]{pos,neg,\"nan\"}:\n  \"Infinity\",\"-Infinity\",\"NaN\"\n"
                    ),
                    "toon stdout: {stdout}"
                );
            }
            Mode::Cypher => {
                assert_eq!(
                    mode_stdout(&mode, query),
                    "CREATE ({pos: Infinity, neg: -Infinity, `nan`: NaN})\n"
                );
            }
        }
    }
}

#[test]
fn to_string_of_non_finite_floats_matches_the_rendered_spelling() {
    let stdout = mode_stdout(
        &Mode::Json,
        "RETURN toString(5.0 / 0.0) AS pos, toString(-5.0 / 0.0) AS neg, toString(0.0 / 0.0) AS nan",
    );
    assert_eq!(
        support::json_of(&stdout)["data"],
        serde_json::json!([{"pos": "Infinity", "neg": "-Infinity", "nan": "NaN"}])
    );
}

/// A backticked identifier decodes no escape, so `.mode cypher` cannot spell
/// a name holding a control character: it writes no pair for it and says so,
/// and a replay of the dump never stores a key other than the one dumped.
#[test]
fn test_cypher_mode_dump_replays_the_same_key_or_says_it_skipped_it() {
    let dir = support::tempdir();
    let store = dir.path().join("replay");
    let store_arg = store.to_str().expect("utf-8 path");
    // (column name, whether the dump can carry it)
    let names = [
        ("odd key", true),
        ("a\nb", false),
        ("a\tb", false),
        ("a\rb", false),
        ("a\u{1b}b", false),
        ("a\u{7f}b", false),
        ("a\u{85}b", false),
    ];
    for (name, writable) in names {
        let query = format!("RETURN 1 AS `{name}`;");
        let dump = mode_stdout(&Mode::Cypher, &query);
        if writable {
            assert!(!dump.contains("NOT WRITTEN"), "{name:?}: {dump:?}");
        } else {
            assert!(
                dump.starts_with("// column ") && dump.contains("NOT WRITTEN, skipped"),
                "{name:?} skipped silently: {dump:?}"
            );
            assert!(dump.contains("CREATE ()"), "{name:?}: {dump:?}");
        }
        let (status, _, stderr) = run_cli(Opts::new(&["-d", store_arg, dump.trim_end()]));
        assert!(status.success(), "replay of {name:?}: {stderr}");
    }
    // Replayed into one store: only the writable name was stored, spelled
    // exactly as dumped — no `\u{A}`-style text key from any other.
    let key = support::query_single_row(
        dir.path(),
        &store,
        &[],
        "MATCH (n) UNWIND keys(n) AS k RETURN DISTINCT k",
    );
    assert_eq!(key, serde_json::json!({"k": "odd key"}));
}
