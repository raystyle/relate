use relate_core::PreviewFeature;

use super::*;
use crate::{Error, OpenOptions};

#[test]
fn non_utf8_preview_setting_fails_open_naming_the_variable() {
    // The payload is never inspected: the resolver's contract keys on
    // the `VarError` variant, and `OsString::from_vec` (the realistic
    // invalid-bytes construction) does not exist on Windows. This
    // variant is exactly what `std::env::var` returns for a variable
    // whose bytes are not UTF-8.
    let err = preview_features_from_setting(Err(std::env::VarError::NotUnicode(
        std::ffi::OsString::from("not utf-8"),
    )))
    .unwrap_err();
    assert!(matches!(err, Error::Semantic(_)), "{err}");
    let display = err.to_string();
    assert!(display.contains("RELATE_PREVIEW"), "{display}");
    assert!(display.contains("not valid UTF-8"), "{display}");
}

#[test]
fn preview_setting_keeps_unset_empty_and_unknown_contract() {
    let unset = preview_features_from_setting(Err(std::env::VarError::NotPresent)).unwrap();
    assert_eq!(unset.features(), PreviewFeatures::none());
    assert!(unset.warnings().is_empty());

    let empty = preview_features_from_setting(Ok(String::new())).unwrap();
    assert_eq!(empty.features(), PreviewFeatures::none());
    assert!(empty.warnings().is_empty());

    let blank = preview_features_from_setting(Ok("   ".to_string())).unwrap();
    assert_eq!(blank.features(), PreviewFeatures::none());
    assert!(blank.warnings().is_empty());

    let enabled = preview_features_from_setting(Ok("ontology".to_string())).unwrap();
    assert!(enabled.features().enabled(PreviewFeature::Ontology));
    assert!(enabled.warnings().is_empty());

    let mixed = preview_features_from_setting(Ok("ontology,bogus".to_string())).unwrap();
    assert!(mixed.features().enabled(PreviewFeature::Ontology));
    assert_eq!(mixed.warnings().len(), 1);
    let rendered = mixed.warnings()[0].to_string();
    assert!(
        rendered.contains("unknown preview feature 'bogus'"),
        "{rendered}"
    );
    assert!(rendered.contains("RELATE_PREVIEW"), "{rendered}");
}

#[test]
fn markdown_bodies_setting_parses_unset_and_fails_open() {
    // The env contract of the sibling resolvers: unset/blank is None
    // (the sidecar governs), a good spec parses with the flag
    // grammar, a bad spec is its parse error, and non-UTF-8 fails
    // open naming the variable.
    assert_eq!(
        markdown_bodies_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    assert_eq!(
        markdown_bodies_from_setting(Ok(String::new())).unwrap(),
        None
    );
    assert_eq!(
        markdown_bodies_from_setting(Ok("   ".to_string())).unwrap(),
        None
    );
    let config = markdown_bodies_from_setting(Ok("summary,notes".to_string()))
        .unwrap()
        .expect("a good spec parses");
    assert_eq!(config.default, vec!["summary", "notes"]);
    let bad = markdown_bodies_from_setting(Ok("summary,,notes".to_string())).unwrap_err();
    assert!(
        bad.to_string().contains("an entry names no property"),
        "{bad}"
    );
    let utf8 = markdown_bodies_from_setting(Err(std::env::VarError::NotUnicode(
        std::ffi::OsString::from("not utf-8"),
    )))
    .unwrap_err();
    assert!(
        utf8.to_string()
            .contains("RELATE_MARKDOWN_BODY_PROPERTIES: value is not valid UTF-8"),
        "{utf8}"
    );
}

#[test]
fn bad_bulk_batch_setting_fails_open() {
    let err = positive_u64_setting("RELATE_BULK_BATCH_THRESHOLD", Some("1tb"), 7).unwrap_err();
    assert!(
        err.to_string().contains("RELATE_BULK_BATCH_THRESHOLD"),
        "{err}"
    );
    let err = positive_u64_setting("RELATE_BULK_BATCH_BUDGET", Some("0"), 7).unwrap_err();
    assert!(
        err.to_string().contains("RELATE_BULK_BATCH_BUDGET"),
        "{err}"
    );
    assert_eq!(positive_u64_setting("X", None, 7).unwrap(), 7);
    assert_eq!(positive_u64_setting("X", Some("3"), 7).unwrap(), 3);
}

#[test]
fn bad_memory_limit_setting_is_the_parse_error() {
    // The pub seam's flow (triage, parse, the invalid_named wrap): the bad
    // size names the variable, unset is None (unlimited).
    let err = logical_graph_size_limit_from_setting(Ok("1tb".to_string())).unwrap_err();
    assert_eq!(
        err,
        Error::semantic(
            "invalid RELATE_LOGICAL_GRAPH_SIZE_LIMIT: invalid memory limit unit 'tb'; use bytes, mb, mib, gb, or gib"
        )
    );
    assert_eq!(
        logical_graph_size_limit_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    let ignored = renamed_env_error(
        "RELATE_MEMORY_LIMIT",
        "RELATE_LOGICAL_GRAPH_SIZE_LIMIT",
        Ok("1mib".into()),
    )
    .unwrap_err();
    assert!(
        ignored
            .to_string()
            .contains("RELATE_MEMORY_LIMIT is set but ignored"),
        "{ignored}"
    );
    assert!(renamed_env_error(
        "RELATE_MEMORY_LIMIT",
        "RELATE_LOGICAL_GRAPH_SIZE_LIMIT",
        Err(std::env::VarError::NotPresent),
    )
    .is_ok());
    assert_eq!(
        logical_graph_size_limit_from_setting(Ok("2mb".to_string())).unwrap(),
        Some(2_000_000)
    );
    // An explicit OpenOptions value wins; the env string is not consulted.
    let opts = OpenOptions {
        logical_graph_size_limit: Some(1),
        ..Default::default()
    };
    assert_eq!(resolve_memory_limit(&opts).unwrap(), 1);
}

#[test]
fn expression_limit_resolution_has_a_generous_default_and_an_opt_out() {
    // Unset (or blank) leaves the engine default to the resolver.
    assert_eq!(
        expression_limit_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    assert_eq!(
        expression_limit_from_setting(Ok(String::new())).unwrap(),
        None
    );
    // The default is the measured 256 MiB.
    assert_eq!(relate_executor::EXPRESSION_BUDGET_BYTES, 256 << 20);
    // Explicit values: a raise, and the spelled/zero opt-out.
    assert_eq!(
        expression_limit_from_setting(Ok("512mib".into())).unwrap(),
        Some(512 << 20)
    );
    assert_eq!(
        expression_limit_from_setting(Ok("none".into())).unwrap(),
        Some(0)
    );
    assert_eq!(
        expression_limit_from_setting(Ok("NONE".into())).unwrap(),
        Some(0)
    );
    assert_eq!(
        expression_limit_from_setting(Ok("0".into())).unwrap(),
        Some(0)
    );
    // A bad value is the shared parse error; a non-UTF-8 value fails
    // open rather than silently reading as unset.
    let err = expression_limit_from_setting(Ok("1tb".into())).unwrap_err();
    assert!(
        err.to_string()
            .contains("invalid RELATE_EXPRESSION_MEMORY_LIMIT:"),
        "{err}"
    );
    assert!(
        expression_limit_from_setting(Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::from("x")
        )))
        .is_err()
    );
    // An explicit OpenOptions value wins over the env/default.
    let opts = OpenOptions {
        expression_memory_limit: Some(42),
        ..Default::default()
    };
    assert_eq!(resolve_expression_memory_limit(&opts).unwrap(), Some(42));
    let opts = OpenOptions {
        expression_memory_limit: Some(0),
        ..Default::default()
    };
    assert_eq!(resolve_expression_memory_limit(&opts).unwrap(), None);
}

#[test]
fn load_csv_max_bytes_setting_parses_unset_and_fails_open() {
    // Unset, blank, and whitespace leave the 8 MiB default to the policy.
    assert_eq!(
        load_csv_max_bytes_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    for blank in ["", "   "] {
        assert_eq!(
            load_csv_max_bytes_from_setting(Ok(blank.to_string())).unwrap(),
            None,
            "{blank:?}"
        );
    }
    // The SIZE grammar of the CLI flag, whole range accepted.
    assert_eq!(
        load_csv_max_bytes_from_setting(Ok("16mib".into())).unwrap(),
        Some(16 << 20)
    );
    assert_eq!(
        load_csv_max_bytes_from_setting(Ok("64mib".into())).unwrap(),
        Some(relate_executor::LOAD_CSV_MAX_BYTES_CEILING)
    );
    assert_eq!(
        load_csv_max_bytes_from_setting(Ok("1".into())).unwrap(),
        Some(1)
    );
    // A bad SIZE, zero, an over-ceiling value, and a non-UTF-8 value all
    // fail open naming the variable — never a silent fall-back to the
    // default.
    for bad in ["1tb", "0", "128mib", "abc"] {
        let err = load_csv_max_bytes_from_setting(Ok(bad.into())).unwrap_err();
        assert!(
            err.to_string()
                .contains("invalid RELATE_LOAD_CSV_MAX_BYTES:"),
            "{bad}: {err}"
        );
    }
    assert!(
        load_csv_max_bytes_from_setting(Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::from("x")
        )))
        .is_err()
    );

    // The typed option wins and is range-checked naming the field — the
    // sibling knobs' shape at this seam; the environment is never read
    // when it is set.
    let opts = OpenOptions {
        load_csv_max_bytes: Some(16 << 20),
        ..Default::default()
    };
    assert_eq!(resolve_load_csv_max_bytes(&opts).unwrap(), Some(16 << 20));
    for bad in [0, 67_108_865] {
        let opts = OpenOptions {
            load_csv_max_bytes: Some(bad),
            ..Default::default()
        };
        let err = resolve_load_csv_max_bytes(&opts).unwrap_err();
        assert!(
            err.to_string()
                .contains("invalid load_csv_max_bytes: must be between 1 and 67108864 bytes"),
            "{bad}: {err}"
        );
    }
}

#[test]
fn workspace_limit_setting_enables_only_when_positive() {
    assert_eq!(
        workspace_limit_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    assert_eq!(
        workspace_limit_from_setting(Ok(String::new())).unwrap(),
        None
    );
    assert_eq!(
        workspace_limit_from_setting(Ok("   ".into())).unwrap(),
        None
    );
    assert_eq!(
        workspace_limit_from_setting(Ok("4096".into())).unwrap(),
        Some(4096)
    );
    assert_eq!(
        workspace_limit_from_setting(Ok("2mib".into())).unwrap(),
        Some(2 * 1024 * 1024)
    );
    let zero = workspace_limit_from_setting(Ok("0".into())).unwrap_err();
    assert!(
        zero.to_string()
            .contains("invalid RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT: must be positive"),
        "{zero}"
    );
    let bad = workspace_limit_from_setting(Ok("1tb".into())).unwrap_err();
    assert!(
        bad.to_string()
            .contains("invalid RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT:"),
        "{bad}"
    );
    let utf8 = workspace_limit_from_setting(Err(std::env::VarError::NotUnicode(
        std::ffi::OsString::from("not utf-8"),
    )))
    .unwrap_err();
    assert!(
        utf8.to_string().contains(
            "invalid RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT: value is not valid UTF-8"
        ),
        "{utf8}"
    );
    let ignored = renamed_env_error(
        "RELATE_TOKEN_ADMISSION",
        "RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT",
        Ok("1".into()),
    )
    .unwrap_err();
    assert!(
        ignored
            .to_string()
            .contains("RELATE_TOKEN_ADMISSION is set but ignored"),
        "{ignored}"
    );
    let on = resolve_token_limits(&OpenOptions {
        concurrent_logical_workspace_limit: Some(8192),
        ..OpenOptions::default()
    })
    .unwrap();
    assert_eq!(on.capacity, std::num::NonZeroU64::new(8192));
    let zero_option = resolve_token_limits(&OpenOptions {
        concurrent_logical_workspace_limit: Some(0),
        ..OpenOptions::default()
    })
    .unwrap_err();
    assert!(
        zero_option
            .to_string()
            .contains("invalid concurrent_logical_workspace_limit: must be positive"),
        "{zero_option}"
    );
}

/// ADR-0466 / ADR-0843: the traversal-depth knob resolves flag first, then the
/// environment, then 500; 0 and anything over the 10000 ceiling fail.
#[test]
fn traversal_depth_resolves_default_flag_and_env_contract() {
    assert_eq!(
        max_traversal_depth_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    assert_eq!(
        max_traversal_depth_from_setting(Ok("10000".to_string())).unwrap(),
        Some(10000)
    );
    // A blank value is unset; a present-but-unreadable one fails open.
    assert_eq!(
        max_traversal_depth_from_setting(Ok("  ".to_string())).unwrap(),
        None
    );
    assert!(
        max_traversal_depth_from_setting(Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::new(),
        )))
        .unwrap_err()
        .to_string()
        .contains("RELATE_MAX_TRAVERSAL_DEPTH")
    );
    for bad in ["0", "10001", "nope"] {
        let err = max_traversal_depth_from_setting(Ok(bad.to_string())).unwrap_err();
        assert!(
            err.to_string().contains("RELATE_MAX_TRAVERSAL_DEPTH"),
            "{bad}: {err}"
        );
    }
    let explicit = resolve_max_traversal_depth(&OpenOptions {
        max_traversal_depth: Some(1200),
        ..OpenOptions::default()
    })
    .unwrap();
    assert_eq!(explicit, 1200);
    let zero = resolve_max_traversal_depth(&OpenOptions {
        max_traversal_depth: Some(0),
        ..OpenOptions::default()
    })
    .unwrap_err();
    assert!(
        zero.to_string()
            .contains("invalid max_traversal_depth: must be between 1 and 10000"),
        "{zero}"
    );
}

/// ADR-0470: the durability mode's setting contract — unset/blank is
/// `None`, each mode name parses (case-insensitively, the
/// `DurabilityMode::from_str` grammar), a bad value fails naming the
/// variable and the mode vocabulary, and non-UTF-8 fails open naming
/// the variable.
#[test]
fn durability_mode_setting_parses_unset_and_fails_open() {
    use crate::DurabilityMode;
    assert_eq!(
        durability_mode_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    assert_eq!(
        durability_mode_from_setting(Ok(String::new())).unwrap(),
        None
    );
    assert_eq!(
        durability_mode_from_setting(Ok("   ".to_string())).unwrap(),
        None
    );
    // The shared table names the mode through the `relate` the
    // test-support crate links — a distinct crate instance from this
    // unit-test build's — so the pin compares the derived `Debug`
    // (the variant name), independent of the Display/FromStr
    // spellings under test.
    for &(raw, mode) in relate_test_support::durability::DURABILITY_MODES {
        let parsed = durability_mode_from_setting(Ok(raw.to_string()))
            .unwrap()
            .expect("a present mode name parses");
        assert_eq!(format!("{parsed:?}"), format!("{mode:?}"), "{raw}");
    }
    // Case-insensitive, the `from_str` grammar.
    assert_eq!(
        durability_mode_from_setting(Ok("Snapshot".to_string())).unwrap(),
        Some(DurabilityMode::Snapshot)
    );
    let bad = durability_mode_from_setting(Ok("everysecnd".to_string())).unwrap_err();
    let display = bad.to_string();
    assert!(display.contains("RELATE_DURABILITY_MODE"), "{display}");
    assert!(
        display.contains("expected full, everysecond, or snapshot"),
        "{display}"
    );
    let utf8 = durability_mode_from_setting(Err(std::env::VarError::NotUnicode(
        std::ffi::OsString::from("not utf-8"),
    )))
    .unwrap_err();
    assert!(
        utf8.to_string()
            .contains("RELATE_DURABILITY_MODE: value is not valid UTF-8"),
        "{utf8}"
    );
}

/// ADR-0470: the resolution ladder — the option's `Some(mode)` wins
/// (the environment is not consulted for it), and the default option
/// resolves to the engine default when the variable is unset in this
/// process (the variable's own parse contract is pinned above, pure
/// in the raw value).
#[test]
fn durability_mode_resolves_flag_first_then_env_then_default() {
    use crate::DurabilityMode;
    for &(raw, _) in relate_test_support::durability::DURABILITY_MODES {
        let mode: DurabilityMode = raw.parse().expect("a mode name parses");
        assert_eq!(
            resolve_durability_mode(&OpenOptions {
                durability_mode: Some(mode),
                ..OpenOptions::default()
            })
            .unwrap(),
            mode
        );
    }
    assert_eq!(
        resolve_durability_mode(&OpenOptions::default()).unwrap(),
        DurabilityMode::Full
    );
}

/// ADR-0519: the diagnostic pattern-engine switch's setting contract
/// — unset/blank/`auto` is today's routing exactly, `nfa` and `walk`
/// parse, a bad value fails open naming the variable and the three
/// valid values, and non-UTF-8 fails open naming the variable.
#[test]
fn pattern_engine_setting_parses_unset_and_fails_open() {
    assert_eq!(
        pattern_engine_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        PatternEngine::Auto
    );
    assert_eq!(
        pattern_engine_from_setting(Ok(String::new())).unwrap(),
        PatternEngine::Auto
    );
    assert_eq!(
        pattern_engine_from_setting(Ok("   ".to_string())).unwrap(),
        PatternEngine::Auto
    );
    assert_eq!(
        pattern_engine_from_setting(Ok("auto".to_string())).unwrap(),
        PatternEngine::Auto
    );
    assert_eq!(
        pattern_engine_from_setting(Ok("nfa".to_string())).unwrap(),
        PatternEngine::Nfa
    );
    assert_eq!(
        pattern_engine_from_setting(Ok("walk".to_string())).unwrap(),
        PatternEngine::Walk
    );
    let bad = pattern_engine_from_setting(Ok("dfs".to_string())).unwrap_err();
    let display = bad.to_string();
    assert!(display.contains("RELATE_PATTERN_ENGINE"), "{display}");
    assert!(display.contains("expected auto, nfa, or walk"), "{display}");
    let utf8 = pattern_engine_from_setting(Err(std::env::VarError::NotUnicode(
        std::ffi::OsString::from("not utf-8"),
    )))
    .unwrap_err();
    assert!(
        utf8.to_string()
            .contains("RELATE_PATTERN_ENGINE: value is not valid UTF-8"),
        "{utf8}"
    );
}

#[test]
fn wal_payload_limit_resolves_option_zero_and_default() {
    // The option wins, in the shared SIZE grammar's plain-bytes form.
    let opts = OpenOptions {
        wal_payload_limit: Some(512 << 20),
        ..OpenOptions::default()
    };
    assert_eq!(resolve_wal_payload_limit(&opts).unwrap(), 512 << 20);
    // A zero option is refused naming the field, never silently defaulted.
    let opts = OpenOptions {
        wal_payload_limit: Some(0),
        ..OpenOptions::default()
    };
    let err = resolve_wal_payload_limit(&opts).unwrap_err();
    assert!(err.to_string().contains("wal_payload_limit"), "{err}");
    // The pure seam: unset/blank is `None` (the default follows), a SIZE
    // parses, a bad value fails naming the variable — no environment
    // branch, the crate's convention for every *_from_setting helper.
    assert_eq!(
        wal_payload_limit_from_setting(Err(std::env::VarError::NotPresent)).unwrap(),
        None
    );
    // The SIZE grammar's binary form (`mib`); the decimal `mb` is 10^6.
    assert_eq!(
        wal_payload_limit_from_setting(Ok("512mib".to_string())).unwrap(),
        Some(512 << 20)
    );
    let err = wal_payload_limit_from_setting(Ok("0".to_string())).unwrap_err();
    assert!(
        err.to_string().contains("RELATE_WAL_PAYLOAD_LIMIT"),
        "{err}"
    );
    // The frame bound (ADR-0650): each source's over-bound value is
    // refused naming that source, and unset-everywhere keeps the default.
    let err =
        resolved_wal_payload_limit(Some((1u64 << 32) + 1), Err(std::env::VarError::NotPresent))
            .unwrap_err();
    assert!(err.to_string().contains("wal_payload_limit"), "{err}");
    assert!(err.to_string().contains("32 bits"), "{err}");
    let err = resolved_wal_payload_limit(None, Ok("5gib".to_string())).unwrap_err();
    assert!(
        err.to_string().contains("RELATE_WAL_PAYLOAD_LIMIT"),
        "{err}"
    );
    assert_eq!(
        resolved_wal_payload_limit(None, Err(std::env::VarError::NotPresent)).unwrap(),
        relate_core::Error::WAL_PAYLOAD_CAP_BYTES
    );
}

#[test]
fn load_threads_resolve_option_and_reject_zero() {
    let resolve = |load_threads| {
        resolve_load_threads(&OpenOptions {
            load_threads,
            ..OpenOptions::default()
        })
    };
    assert_eq!(resolve(Some(3)).unwrap().get(), 3);
    let err = resolve(Some(0)).unwrap_err();
    assert!(matches!(err, Error::Semantic(_)), "{err}");
}

#[test]
fn load_threads_zero_fails_open_before_the_store_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let err = crate::Database::open_with(
        path.to_str().unwrap(),
        OpenOptions {
            load_threads: Some(0),
            ..OpenOptions::default()
        },
    )
    .map(|_| ())
    .unwrap_err();
    assert!(matches!(err, Error::Semantic(_)), "{err}");
    assert!(!path.exists(), "a failed open left the store behind");
}

#[test]
fn expression_memo_budget_resolution_defaults_and_fails_loud() {
    let unset = || Err(std::env::VarError::NotPresent);
    assert_eq!(expression_memo_budget_from_setting(unset()).unwrap(), 16);
    assert_eq!(
        expression_memo_budget_from_setting(Ok("  ".into())).unwrap(),
        16
    );
    assert_eq!(
        expression_memo_budget_from_setting(Ok("0".into())).unwrap(),
        0
    );
    assert_eq!(
        expression_memo_budget_from_setting(Ok("32".into())).unwrap(),
        32
    );
    // Negative, unit-suffixed, fractional, empty-after-sign and oversized
    // values fail naming the variable; none falls back to the default.
    for bad in ["-1", "8mb", "1.5", "+", "abc", "99999999999999999999999"] {
        let err = expression_memo_budget_from_setting(Ok(bad.into())).unwrap_err();
        assert!(
            err.to_string().contains("RELATE_EXPRESSION_MEMO_BUDGET"),
            "{bad}: {err}"
        );
    }
    let too_big = (u64::MAX >> 20) + 1;
    assert!(expression_memo_budget_from_setting(Ok(too_big.to_string())).is_err());
    assert!(
        expression_memo_budget_from_setting(Err(std::env::VarError::NotUnicode(
            std::ffi::OsString::from("x")
        )))
        .is_err()
    );
    // The option wins over the environment and is range-checked by name.
    let opts = OpenOptions {
        expression_memo_budget: Some(3),
        ..Default::default()
    };
    assert_eq!(resolve_expression_memo_budget(&opts).unwrap(), 3);
    let opts = OpenOptions {
        expression_memo_budget: Some(u64::MAX),
        ..Default::default()
    };
    let err = resolve_expression_memo_budget(&opts).unwrap_err();
    assert!(err.to_string().contains("expression_memo_budget"), "{err}");
}

#[test]
fn checkpoint_interval_setting_unset_blank_valid_and_unparseable() {
    use std::env::VarError;
    for blank in [
        Err(VarError::NotPresent),
        Ok(String::new()),
        Ok("  ".into()),
    ] {
        assert_eq!(checkpoint_interval_from_setting(blank).unwrap(), None);
    }
    assert_eq!(
        checkpoint_interval_from_setting(Ok("45".into())).unwrap(),
        Some(Duration::from_secs(45))
    );
    assert_eq!(
        checkpoint_interval_from_setting(Ok("0".into())).unwrap(),
        Some(Duration::ZERO)
    );
    for bad in ["abc", "-1", "1.5", "300s"] {
        let err = checkpoint_interval_from_setting(Ok(bad.into()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("RELATE_CHECKPOINT_INTERVAL_SECS"), "{err}");
        assert!(err.contains(bad), "{err}");
    }
    let err = checkpoint_interval_from_setting(Err(VarError::NotUnicode("\u{1}".into())))
        .unwrap_err()
        .to_string();
    assert!(err.contains("RELATE_CHECKPOINT_INTERVAL_SECS"), "{err}");
}

#[test]
fn load_csv_dir_setting_blank_is_unset_and_a_value_is_kept_as_written() {
    use std::ffi::OsString;
    assert_eq!(load_csv_dir_from_setting(None), None);
    assert_eq!(load_csv_dir_from_setting(Some(OsString::new())), None);
    assert_eq!(load_csv_dir_from_setting(Some("  ".into())), None);
    assert_eq!(
        load_csv_dir_from_setting(Some("/data/csv".into())),
        Some(std::path::PathBuf::from("/data/csv"))
    );
}
