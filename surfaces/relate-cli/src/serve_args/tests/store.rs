//! The `serve` store and engine knobs: the processing controls and
//! transaction limits, the memory limits, durability, the snapshot
//! format, the open mode, the access and safety flags, and the preview
//! opt-in — each flag's value grammar and once-only fold.

use crate::args;
use crate::serve_args::*;

#[cfg(feature = "surface")]
#[test]
fn parse_processing_controls() {
    let surface = any_surface_flag();
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--max-connections",
        "4",
        "--concurrent-logical-workspace-limit",
        "2mib",
    ]))
    .unwrap();
    assert_eq!(cmd.max_connections, Some(4));
    assert_eq!(
        cmd.concurrent_logical_workspace_limit,
        Some(2 * 1024 * 1024)
    );
    assert!(parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--max-active-queries",
        "2",
    ]))
    .is_err());
    assert!(parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--not-a-serve-flag",
        "1mib",
    ]))
    .is_err());
}

#[cfg(feature = "http")]
#[test]
fn parse_tx_lifecycle_limits() {
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        "--http",
        "7474",
        "--tx-idle-timeout-secs",
        "30",
        "--max-open-transactions",
        "64",
    ]))
    .unwrap();
    assert_eq!(cmd.tx_idle_timeout_secs, Some(30));
    assert_eq!(cmd.max_open_transactions, Some(64));
    let plain = parse_serve_args(&args(&["--database", "db", "--http", "7474"])).unwrap();
    assert_eq!(plain.tx_idle_timeout_secs, None);
    assert_eq!(plain.max_open_transactions, None);
    for rest in [
        &[
            "--database",
            "db",
            "--http",
            "7474",
            "--tx-idle-timeout-secs",
            "30",
            "--tx-idle-timeout-secs",
            "60",
        ][..],
        &[
            "--database",
            "db",
            "--http",
            "7474",
            "--max-open-transactions",
            "64",
            "--max-open-transactions",
            "128",
        ][..],
        &[
            "--database",
            "db",
            "--http",
            "7474",
            "--tx-idle-timeout-secs",
            "soon",
        ][..],
        &[
            "--database",
            "db",
            "--http",
            "7474",
            "--max-open-transactions",
            "-1",
        ][..],
    ] {
        assert!(parse_serve_args(&args(rest)).is_err(), "{rest:?}");
    }
}

#[cfg(feature = "surface")]
#[test]
fn parse_expression_memory_limit_takes_the_size_grammar_and_none() {
    let surface = any_surface_flag();
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--expression-memory-limit",
        "256mib",
    ]))
    .unwrap();
    assert_eq!(cmd.expression_memory_limit, Some(256 << 20));
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--expression-memory-limit",
        "none",
    ]))
    .unwrap();
    assert_eq!(cmd.expression_memory_limit, Some(0));
    assert!(parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--expression-memory-limit",
        "1tb",
    ]))
    .is_err());
}

#[cfg(any(feature = "http", feature = "mcp", feature = "bolt"))]
#[test]
fn parse_logical_graph_size_limit_takes_the_query_paths_value_grammar() {
    let surface = any_surface_flag();
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--logical-graph-size-limit",
        "2mib",
    ]))
    .unwrap();
    assert_eq!(cmd.logical_graph_size_limit, Some(2 * 1024 * 1024));
    // A bare byte count parses too.
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--logical-graph-size-limit",
        "1048576",
    ]))
    .unwrap();
    assert_eq!(cmd.logical_graph_size_limit, Some(1024 * 1024));
    // A bad size is a usage error, not a silent ignore.
    let err = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--logical-graph-size-limit",
        "wat",
    ]))
    .unwrap_err()
    .to_string();
    assert!(err.contains("--logical-graph-size-limit"), "{err}");
    // Once-only, like every value-taking serve flag.
    let err = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "1",
        "--logical-graph-size-limit",
        "1mib",
        "--logical-graph-size-limit",
        "2mib",
    ]))
    .unwrap_err()
    .to_string();
    assert!(err.contains("only once"), "{err}");
}

/// ADR-0470: `--durability-mode` takes the engine's mode grammar
/// (`DurabilityMode::from_str`, the query path's flag). The value-error
/// halves run in every serve build — the errors fire in the arg loop,
/// before the nothing-to-serve check — so the bare `serve` bundle pins
/// them too.
#[test]
fn parse_durability_mode_rejects_a_bad_value_in_every_serve_build() {
    let err = parse_serve_args(&args(&["--database", "db", "--durability-mode", "later"]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("--durability-mode"), "{err}");
    assert!(
        err.contains("expected full, everysecond, or snapshot"),
        "{err}"
    );
    // Once-only, like every value-taking serve flag.
    let err = parse_serve_args(&args(&[
        "--database",
        "db",
        "--durability-mode",
        "full",
        "--durability-mode",
        "snapshot",
    ]))
    .unwrap_err()
    .to_string();
    assert!(err.contains("only once"), "{err}");
}

/// ADR-0470: each mode parses into the typed value; omitted defers to the
/// environment, then the engine default — the shared resolution.
#[cfg(feature = "surface")]
#[test]
fn parse_durability_mode_takes_the_query_paths_value_grammar() {
    let surface = any_surface_flag();
    for &(value, mode) in relate_test_support::durability::DURABILITY_MODES {
        let cmd = parse_serve_args(&args(&[
            "--database",
            "db",
            surface,
            "1",
            "--durability-mode",
            value,
        ]))
        .unwrap();
        assert_eq!(cmd.durability_mode, Some(mode), "{value}");
    }
    let cmd = parse_serve_args(&args(&["--database", "db", surface, "1"])).unwrap();
    assert_eq!(cmd.durability_mode, None);
}

/// ADR-0163, ADR-0834: `--snapshot-format` is the query session's value —
/// a built-in codec name, or (with the extension system) any other name,
/// an installed codec's format resolved at setup; without it an unknown
/// name is the usage error.
#[cfg(feature = "surface")]
#[test]
fn parse_snapshot_format_takes_the_query_sessions_value() {
    use crate::flags::SnapshotFormat;
    let surface = any_surface_flag();
    let parse = |value: &str| {
        parse_serve_args(&args(&[
            "--database",
            "db",
            surface,
            "1",
            "--snapshot-format",
            value,
        ]))
    };
    assert_eq!(
        parse("json").unwrap().snapshot_format,
        Some(SnapshotFormat::Builtin(relate::SnapshotCodecKind::Json))
    );
    #[cfg(feature = "extensions")]
    assert_eq!(
        parse("lines").unwrap().snapshot_format,
        Some(SnapshotFormat::Codec("lines".to_string()))
    );
    #[cfg(not(feature = "extensions"))]
    {
        let err = parse("lines").unwrap_err().to_string();
        assert!(err.contains("unknown snapshot format 'lines'"), "{err}");
    }
}

#[cfg(feature = "surface")]
#[test]
fn parse_selects_the_open_mode_from_the_freshness_value() {
    // ADR-0480: one access flag — bare `--read-only` opens the frozen
    // snapshot (ADR-0136), `--read-only=live` tails the WAL (ADR-0137, the
    // former `--follow`), `--read-only=snapshot` names the default, and no
    // flag stays writable. The value is attached-form only (the shared
    // sighting parse's refusal is pinned in parse_error's own tests).
    let surface = any_surface_flag();
    let parse_access = |extra: &[&str]| {
        let mut rest = vec!["--database", "db", surface, "7474"];
        rest.extend_from_slice(extra);
        parse_serve_args(&args(&rest)).unwrap().access
    };
    assert_eq!(parse_access(&[]), relate::OpenMode::Writable);
    assert_eq!(parse_access(&["--read-only"]), relate::OpenMode::ReadOnly);
    assert_eq!(
        parse_access(&["--read-only=snapshot"]),
        relate::OpenMode::ReadOnly
    );
    assert_eq!(
        parse_access(&["--read-only=live"]),
        relate::OpenMode::Follow
    );
}

#[test]
fn parse_rejects_a_repeated_access_flag() {
    // The once-only policy (ADR-0480 §4, parse_error's `set_access_once`): a
    // repeat of the one flag is a usage error naming it — including a
    // conflicting second value, which is the same flag's repeat. Runs in
    // the arg loop, before the nothing-to-serve check —
    // surface-independent, so the test carries no surface flag and runs in
    // every bundle, bare `serve` included.
    for extra in [
        &["--read-only", "--read-only"][..],
        &["--read-only=live", "--read-only=snapshot"][..],
        &["--read-only=live", "--read-only=live"][..],
    ] {
        let mut rest = vec!["--database", "db"];
        rest.extend_from_slice(extra);
        let err = parse_serve_args(&args(&rest)).unwrap_err().to_string();
        assert!(err.contains("--read-only"), "{extra:?}: {err}");
        assert!(err.contains("only once"), "{extra:?}: {err}");
    }
}

/// LABS-680 (ADR-0477): `--safe`/`--no-safe` are value-less and the last one
/// wins; absent leaves `None` for the environment ladder in setup.
#[cfg(feature = "mcp")]
#[test]
fn parse_safe_and_no_safe_last_flag_wins() {
    let base = ["--database", "db", "--mcp", "stdio"];
    let parse = |extra: &[&str]| {
        let mut rest = base.to_vec();
        rest.extend_from_slice(extra);
        parse_serve_args(&args(&rest)).unwrap().safe
    };
    assert_eq!(parse(&[]), None);
    assert_eq!(parse(&["--safe"]), Some(true));
    assert_eq!(parse(&["--no-safe"]), Some(false));
    assert_eq!(parse(&["--safe", "--no-safe"]), Some(false));
    assert_eq!(parse(&["--no-safe", "--safe"]), Some(true));
}

#[test]
fn parse_rejects_a_space_separated_freshness_value() {
    // ADR-0480 §3: the value is attached-form only — `--read-only live`
    // must never let `live` silently become a path or a query; it is a
    // usage error naming the attached spelling.
    let rest = vec!["--database", "db", "--read-only", "live"];
    let err = parse_serve_args(&args(&rest)).unwrap_err().to_string();
    assert!(
        err.contains("--read-only takes its value attached: --read-only=live"),
        "{err}"
    );
}

#[cfg(feature = "surface")]
#[test]
fn a_repeated_preview_flag_accumulates() {
    // ADR-0719: `--preview` is the one serve flag whose value is a set,
    // so a repeat accumulates instead of taking the once-only refusal —
    // the query flag agrees.
    let surface = any_surface_flag();
    let cmd = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "7474",
        "--preview",
        "ontology",
        "--preview",
        "local-callables",
    ]))
    .unwrap();
    assert_eq!(
        cmd.preview.features(),
        relate::PreviewFeatures::parse("ontology,local-callables").features()
    );
    assert!(cmd.preview.warnings().is_empty());

    let with_unknown = parse_serve_args(&args(&[
        "--database",
        "db",
        surface,
        "7474",
        "--preview",
        "ontology,bogus",
        "--preview",
        "bogus",
    ]))
    .unwrap();
    assert!(with_unknown
        .preview
        .features()
        .enabled(relate::PreviewFeature::Ontology));
    assert_eq!(with_unknown.preview.warnings().len(), 1);
    let rendered = with_unknown.preview.warnings()[0].to_string();
    assert!(rendered.contains("unknown preview feature 'bogus'"));
    assert!(rendered.contains("--preview"));
}

#[cfg(feature = "surface")]
#[test]
fn parse_load_without_database_defaults_to_memory_ephemeral() {
    let surface = any_surface_flag();
    let cmd = parse_serve_args(&args(&["--load", "source.rl", surface, "7474"])).unwrap();
    assert_eq!(cmd.database, crate::flags::DEFAULT_DB_TARGET);
    assert_eq!(cmd.load.as_deref(), Some("source.rl"));
    assert_eq!(cmd.access, relate::OpenMode::Ephemeral);
}

#[cfg(feature = "surface")]
#[test]
fn parse_load_keeps_explicit_durable_database_and_refuses_live() {
    let surface = any_surface_flag();
    let durable = parse_serve_args(&args(&[
        "--database",
        "./out",
        "--load",
        "source.rl",
        surface,
        "7474",
    ]))
    .unwrap();
    assert_eq!(durable.database, "./out");
    assert_eq!(durable.load.as_deref(), Some("source.rl"));
    assert_eq!(durable.access, relate::OpenMode::Writable);

    assert!(parse_serve_args(&args(&[
        "--load",
        "source.rl",
        "--read-only=live",
        surface,
        "7474",
    ]))
    .is_err());
}

#[cfg(feature = "mcp")]
#[test]
fn parse_load_without_database_defaults_for_mcp_stdio() {
    let mcp = parse_serve_args(&args(&["--load", "source.rl", "--mcp", "stdio"])).unwrap();
    assert_eq!(mcp.database, crate::flags::DEFAULT_DB_TARGET);
    assert_eq!(mcp.mcp, Some(McpMode::Stdio));
    assert_eq!(mcp.access, relate::OpenMode::Ephemeral);
}
