//! Flag-parser tests (moved out of flags.rs, the skill_cmd/serve_cmd
//! dir-module pattern, to keep both under the repo's 1k-line file budget).

use super::lifecycle::{help_or, rider_conflict, COMMAND_WORDS};
use super::*;
use crate::help::RiderPolicy;
use crate::parse_error::Rider;

fn clone_command() -> LifecycleCommand {
    LifecycleCommand::Clone {
        cmd: crate::clone_cmd::CloneCmd {
            source: "a".into(),
            dest: "b".into(),
            options: Default::default(),
        },
    }
}

#[test]
fn clone_rejects_a_query_and_owns_its_verb() {
    let cmd = clone_command();
    // The descriptor row owns the policy (ADR-0306 §6): clone runs no
    // query engine, so its row is `RiderPolicy::Refused`.
    assert!(matches!(
        HelpTopic::Clone.spec().riders,
        RiderPolicy::Refused { .. }
    ));
    assert_eq!(cmd.name(), "clone");
}

#[test]
fn a_refusing_command_conflicts_with_a_query_or_any_access_flag() {
    // The rider-conflict evaluation (ADR-0306 §6's shared check): a
    // command that runs no query engine refuses a query — the
    // pre-existing case — and a pre-verb access flag alike. A pre-verb
    // `--read-only` before `clone`, a command that writes, is the user's
    // fence, not a suggestion to drop.
    let conflict = "clone cannot be combined with a query or an access flag (--read-only)";
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), &[Rider::Query]),
        Some(conflict.to_string())
    );
    // The refusal keys on the sighting's supplied-ness, not the
    // freshness value (ADR-0480) — the sightings fact carries no mode.
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), &[Rider::Access]),
        Some(conflict.to_string())
    );
    // A clean combination conflicts with nothing.
    assert_eq!(rider_conflict(HelpTopic::Clone.spec(), &[]), None);
    // The walk answers the store flag before the query: a storeless
    // row states the verb takes no store flag, whatever else rides the
    // line.
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), &[Rider::Query, Rider::Store]),
        Some("clone takes no --database flag".to_string())
    );
}

#[test]
fn a_storeless_verb_refuses_a_preverb_store_flag() {
    // The storeless rows home no store flag, so a pre-verb `-d`/`--database`
    // is a usage error rather than a silently dropped path (ADR-0306 §6's
    // never-silent rule, applied to the store flag).
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), &[Rider::Store]),
        Some("clone takes no --database flag".to_string())
    );
}

#[cfg(feature = "extensions")]
#[test]
fn extension_refuses_a_preverb_store_flag() {
    assert_eq!(
        rider_conflict(HelpTopic::Extension.spec(), &[Rider::Store]),
        Some("extension takes no --database flag".to_string())
    );
}

#[cfg(feature = "agent-context")]
#[test]
fn agent_context_refuses_a_preverb_store_flag() {
    assert_eq!(
        rider_conflict(HelpTopic::AgentContext.spec(), &[Rider::Store]),
        Some("agent-context takes no --database flag".to_string())
    );
}

#[cfg(feature = "info")]
#[test]
fn info_conflicts_with_a_preverb_access_flag() {
    // `--read-only info --database X`, the second new case of the
    // generalized check, at the evaluation level.
    assert_eq!(
        rider_conflict(HelpTopic::Info.spec(), &[Rider::Access]),
        Some("info cannot be combined with a query or an access flag (--read-only)".to_string())
    );
    // REL8-2959's store rider through the same row: info's own grammar
    // takes `--database` after the verb, so a pre-verb sighting
    // redirects there — it used to be silently dropped, and info then
    // demanded the flag again ("info requires --database").
    assert_eq!(
        rider_conflict(HelpTopic::Info.spec(), &[Rider::Store]),
        Some(
            "info takes --database after the verb, not before it \
             (relate info --database PATH)"
                .to_string()
        )
    );
    // The ordered walk: when the access fence rides the same line as
    // the store flag, the fence answers — info homes no access flag,
    // so its refusal fires first and the store redirect never
    // swallows it.
    assert_eq!(
        rider_conflict(HelpTopic::Info.spec(), &[Rider::Access, Rider::Store]),
        Some("info cannot be combined with a query or an access flag (--read-only)".to_string())
    );
    // A clean combination conflicts with nothing.
    assert_eq!(rider_conflict(HelpTopic::Info.spec(), &[]), None);
}

#[cfg(feature = "serve")]
#[test]
fn serve_rejects_a_preverb_access_flag_naming_the_postverb_spelling() {
    // ADR-0306 §6: a pre-verb `--read-only` (either freshness) may not
    // reach a writable serve; the evaluation's serve row answers it with
    // the post-verb spelling — structurally first, even when a query
    // rides the same line.
    let redirect = "serve takes --read-only after the verb, not before it \
             (relate serve --read-only …)"
        .to_string();
    // The precedence is structural, not call order: a query beside the
    // pre-verb flag still gets serve's own message (and a no-flag serve
    // with a query falls through to the shared conflict, pinned below).
    for riders in [&[Rider::Access][..], &[Rider::Access, Rider::Query][..]] {
        assert_eq!(
            rider_conflict(HelpTopic::Serve.spec(), riders),
            Some(redirect.clone()),
            "{riders:?}"
        );
    }
    // REL8-2959's store rider, the same redirect shape: a pre-verb
    // `-d`/`--database` sighting gets serve's own message naming the
    // post-verb spelling — never a silently-dropped store (the access
    // redirect keeps precedence when both ride the same line).
    let store_redirect = "serve takes --database after the verb, not before it \
              (relate serve --database PATH)"
        .to_string();
    assert_eq!(
        rider_conflict(HelpTopic::Serve.spec(), &[Rider::Store]),
        Some(store_redirect)
    );
    assert_eq!(
        rider_conflict(HelpTopic::Serve.spec(), &[Rider::Access, Rider::Store]),
        Some(redirect.clone()),
        "the access redirect outranks the store redirect structurally"
    );
    assert_eq!(
        rider_conflict(HelpTopic::Serve.spec(), &[Rider::Query]),
        Some("serve cannot be combined with a query or an access flag (--read-only)".to_string())
    );
    // A clean serve conflicts with nothing; every other command's
    // pre-verb access flags stay the shared conflict's business (pinned
    // above, for clone and info).
    assert_eq!(rider_conflict(HelpTopic::Serve.spec(), &[]), None);
}

fn parse_session(args: &[String]) -> SessionFlags {
    match parse(args).invocation {
        Invocation::Session(flags) => *flags,
        Invocation::Help => panic!("expected session invocation, got Help for {args:?}"),
        Invocation::Version { .. } => {
            panic!("expected session invocation, got Version for {args:?}")
        }
        Invocation::Lifecycle(command) => {
            panic!("expected session invocation, got Lifecycle({command:?}) for {args:?}")
        }
    }
}

#[test]
fn a_pending_version_exit_wins_over_the_rider_conflict() {
    let parsed = parse(&argv(&["--version", "-d", "x", "clone", "a", "b"]));
    assert!(
        matches!(parsed.invocation, Invocation::Version { mode: None }),
        "the version exit must win without triggering the rider conflict"
    );
}

#[test]
fn an_explicit_memory_target_is_a_given_store_sighting() {
    let flags = parse_session(&argv(&["-d", ":memory:", "RETURN 1"]));
    assert_eq!(flags.db_path.as_deref(), Some(":memory:"));
    assert_eq!(flags.db_target(), ":memory:");
    assert_eq!(parse_session(&argv(&[])).db_target(), DEFAULT_DB_TARGET);
}

fn argv(args: &[&str]) -> Vec<String> {
    std::iter::once("relate".to_string())
        .chain(args.iter().map(|s| (*s).to_string()))
        .collect()
}

#[test]
fn query_parses_statement_and_database_in_either_order() {
    for args in [
        argv(&["query", "RETURN 2", "--database", "/tmp/triha/my-db"]),
        argv(&["query", "--database", "/tmp/triha/my-db", "RETURN 2"]),
    ] {
        let flags = parse_session(&args);
        assert_eq!(flags.db_path.as_deref(), Some("/tmp/triha/my-db"));
        assert_eq!(flags.query(), Some("RETURN 2"));
    }
}

#[test]
fn query_leaves_the_database_slot_absent_and_the_statement_unset() {
    let flags = parse_session(&argv(&["query"]));
    assert_eq!(flags.input, SessionInput::ExplicitQuery);
    assert_eq!(flags.db_path, None);
    assert!(flags.query().is_none());
    assert_eq!(flags.db_target(), DEFAULT_DB_TARGET);

    let bare = parse_session(&argv(&[]));
    assert_eq!(bare.input, SessionInput::Bare);
    assert!(bare.query().is_none());
    assert_eq!(bare.db_path, None);
}

#[test]
fn query_accepts_command_flag_and_session_flags() {
    let flags = parse_session(&argv(&[
        "query",
        "-c",
        "RETURN 1",
        "--database",
        "./db",
        "--json",
    ]));
    assert_eq!(flags.db_path.as_deref(), Some("./db"));
    assert_eq!(flags.query(), Some("RETURN 1"));
    assert_eq!(flags.mode, Some(Mode::Json));
}

#[test]
fn classify_parses_only_in_the_query_verbs_scope() {
    for args in [
        argv(&["query", "--classify", "RETURN 2"]),
        argv(&["query", "RETURN 2", "--classify"]),
        argv(&["query", "--classify"]),
    ] {
        let flags = parse_session(&args);
        assert!(flags.classify, "{args:?}");
        assert_ne!(flags.input, SessionInput::Bare, "{args:?}");
    }
    let bare = parse_session(&argv(&["RETURN 2"]));
    assert!(!bare.classify);
}

#[test]
fn markdown_body_properties_flag_parses_the_one_grammar() {
    let flags = parse_session(&argv(&[
        "--database",
        "./vault",
        "--markdown-body-properties",
        "summary,notes;Book=summary,review",
        "RETURN 1",
    ]));
    let config = flags.markdown_body_properties.expect("flag must parse");
    assert_eq!(config.default, vec!["summary", "notes"]);
    assert_eq!(
        config.per_label.get("Book").unwrap(),
        &vec!["summary", "review"]
    );
}

#[test]
fn database_flag_names_a_store_even_when_the_path_is_a_command_word() {
    let dotted = parse_session(&argv(&["--database", "./query", "RETURN 1"]));
    assert_eq!(dotted.db_path.as_deref(), Some("./query"));
    assert_eq!(dotted.query(), Some("RETURN 1"));

    let word = parse_session(&argv(&["--database", "query", "RETURN 1"]));
    assert_eq!(word.db_path.as_deref(), Some("query"));
    assert_eq!(word.query(), Some("RETURN 1"));
}

#[test]
fn end_of_options_keeps_a_command_word_as_a_statement() {
    let flags = parse_session(&argv(&["--", "upgrade"]));
    assert_eq!(flags.query(), Some("upgrade"));

    let tail = parse_session(&argv(&["query", "clone"]));
    assert_eq!(tail.query(), Some("clone"));
}

#[test]
fn short_database_flag_is_the_store() {
    for args in [
        argv(&["-d", "/tmp/triha/my-db", "RETURN 2"]),
        argv(&["query", "-d", "/tmp/triha/my-db", "RETURN 2"]),
        argv(&["query", "RETURN 2", "-d", "/tmp/triha/my-db"]),
    ] {
        let flags = parse_session(&args);
        assert_eq!(flags.db_path.as_deref(), Some("/tmp/triha/my-db"));
        assert_eq!(flags.query(), Some("RETURN 2"));
    }
}

#[test]
fn format_is_an_alias_of_mode_and_toon_is_a_shortcut() {
    let flags = parse_session(&argv(&["--format", "json", "RETURN 1"]));
    assert_eq!(flags.mode, Some(Mode::Json));
    let flags = parse_session(&argv(&["query", "--format", "toon", "RETURN 1"]));
    assert_eq!(flags.mode, Some(Mode::Toon));
    let flags = parse_session(&argv(&["--toon", "RETURN 1"]));
    assert_eq!(flags.mode, Some(Mode::Toon));
    let flags = parse_session(&argv(&["--mode", "csv", "--format", "json", "RETURN 1"]));
    assert_eq!(flags.mode, Some(Mode::Json));
}

#[test]
fn timeout_parses_a_duration_and_zero_disables() {
    let flags = parse_session(&argv(&["--timeout", "250ms", "RETURN 1"]));
    assert_eq!(flags.timeout, Some(std::time::Duration::from_millis(250)));
    let flags = parse_session(&argv(&["query", "--timeout", "2m", "RETURN 1"]));
    assert_eq!(flags.timeout, Some(std::time::Duration::from_secs(120)));
    let flags = parse_session(&argv(&["--timeout", "0", "RETURN 1"]));
    assert_eq!(flags.timeout, None);
    let flags = parse_session(&argv(&["RETURN 1"]));
    assert_eq!(flags.timeout, None);
}

#[test]
fn query_is_a_command_word_in_every_bundle() {
    assert!(COMMAND_WORDS.contains(&"query"));
}

#[test]
fn every_compiled_in_command_word_is_a_command_word() {
    // The descriptor table never names a word the first-positional scan
    // wouldn't recognize (COMMAND_WORDS is a superset: it also lists the
    // compiled-out words and the `update` alias).
    for spec in crate::help::commands() {
        assert!(
            COMMAND_WORDS.contains(&spec.word),
            "{} missing from COMMAND_WORDS",
            spec.word
        );
    }
}

#[test]
fn snapshot_is_no_longer_a_command_word() {
    // ADR-0282: the verb shipped in internal releases only, so it breaks
    // cleanly. `snapshot` is not a command word; as a first positional
    // it is a statement.
    assert!(!COMMAND_WORDS.contains(&"snapshot"));
}

#[test]
fn not_included_keeps_its_word_and_stays_help_shaped() {
    // A NotIncluded word has no compiled-in row, so `parse_lifecycle_command`'s
    // rider lookup finds no spec and the not-included error itself answers
    // the line (REL8-2959's check never runs for it); what this pins is the
    // word it reports and the help-shaped exemption the end-of-parse gate
    // reads.
    let cmd = LifecycleCommand::NotIncluded { command: "pull" };
    assert_eq!(cmd.name(), "pull");
    assert!(cmd.is_help_shaped());
}

#[cfg(feature = "info")]
#[test]
fn info_rejects_a_query_and_owns_its_verb() {
    let cmd = LifecycleCommand::Info {
        cmd: crate::info_cmd::InfoCmd {
            database: "a".into(),
            json: false,
        },
    };
    assert!(matches!(
        HelpTopic::Info.spec().riders,
        RiderPolicy::Refused { .. }
    ));
    assert_eq!(cmd.name(), "info");
}

#[test]
fn a_help_token_in_the_tail_wins_over_the_rider_conflict() {
    for args in [
        argv(&["-d", "x", "clone", "--help"]),
        argv(&["--read-only", "clone", "-h"]),
    ] {
        let parsed = parse(&args);
        assert!(
            matches!(
                parsed.invocation,
                Invocation::Lifecycle(command)
                    if matches!(*command, LifecycleCommand::Help { .. })
            ),
            "{args:?}: help must win over the rider conflict"
        );
    }
}

#[test]
fn help_or_prescans_the_rest_for_both_help_spellings() {
    let topic = HelpTopic::Clone;
    for rest in [
        vec!["a".to_string(), "--help".to_string()],
        vec!["--bogus".to_string(), "-h".to_string()],
        vec!["--help".to_string()],
    ] {
        match help_or(topic, &rest, || LifecycleCommand::NotIncluded {
            command: "x",
        }) {
            LifecycleCommand::Help { topic: got } => assert_eq!(got, topic),
            other => panic!("{rest:?}: expected help, got {other:?}"),
        }
    }
    match help_or(topic, &["a".to_string()], || {
        LifecycleCommand::NotIncluded { command: "x" }
    }) {
        LifecycleCommand::NotIncluded { command } => assert_eq!(command, "x"),
        other => panic!("expected the sub-parser result, got {other:?}"),
    }
}

#[test]
fn expression_memory_limit_flag_parses_size_and_none() {
    let flags = parse_session(&argv(&["--expression-memory-limit", "128mib", "RETURN 1"]));
    assert_eq!(flags.knobs.expression_memory_limit, Some(128 << 20));
    let flags = parse_session(&argv(&["--expression-memory-limit", "none", "RETURN 1"]));
    assert_eq!(flags.knobs.expression_memory_limit, Some(0));
    let flags = parse_session(&argv(&["--expression-memory-limit", "0", "RETURN 1"]));
    assert_eq!(flags.knobs.expression_memory_limit, Some(0));
}

#[test]
fn load_csv_max_bytes_flag_parses_size_and_the_range() {
    let flags = parse_session(&argv(&["--load-csv-max-bytes", "16mib", "RETURN 1"]));
    assert_eq!(flags.load_csv_max_bytes, Some(16 << 20));
    let flags = parse_session(&argv(&["--load-csv-max-bytes", "20mb", "RETURN 1"]));
    assert_eq!(flags.load_csv_max_bytes, Some(20_000_000));
    let flags = parse_session(&argv(&["--load-csv-max-bytes", "1", "RETURN 1"]));
    assert_eq!(flags.load_csv_max_bytes, Some(1));
    let flags = parse_session(&argv(&["--load-csv-max-bytes", "64mib", "RETURN 1"]));
    assert_eq!(
        flags.load_csv_max_bytes,
        Some(relate::LOAD_CSV_MAX_BYTES_CEILING)
    );
}

#[test]
fn the_load_flag_parses_and_implies_the_ephemeral_mode_for_the_memory_target() {
    let flags = parse_session(&argv(&[
        "--load",
        "a.rl",
        "--load",
        "https://example.com/b.rl",
        "RETURN 1",
    ]));
    assert_eq!(
        flags.load.as_deref(),
        Some("https://example.com/b.rl"),
        "last one wins"
    );
    assert_eq!(flags.db_path, None, "the target default is absence");
    assert_eq!(flags.open_mode(), relate::OpenMode::Ephemeral);

    let flags = parse_session(&argv(&[
        "--database",
        "out.rl",
        "--load",
        "a.rl",
        "RETURN 1",
    ]));
    assert_eq!(flags.open_mode(), relate::OpenMode::Writable);

    let flags = parse_session(&argv(&["RETURN 1"]));
    assert_eq!(flags.load, None);
    assert_eq!(flags.open_mode(), relate::OpenMode::Writable);
}

#[test]
fn help_and_version_win_over_the_load_conflict() {
    let parsed = parse(&argv(&["--load", "x.rl", "--read-only=live", "--help"]));
    assert_eq!(parsed.agent, None);
    assert!(matches!(parsed.invocation, Invocation::Help));
    let parsed = parse(&argv(&["--load", "x.rl", "--read-only=live", "--version"]));
    assert!(matches!(
        parsed.invocation,
        Invocation::Version { mode: None }
    ));
    let flags = parse_session(&argv(&["--load", "x.rl"]));
    assert!(flags.load.as_deref() == Some("x.rl"));
    assert!(matches!(
        parse(&argv(&[
            "--load",
            "x.rl",
            "--read-only=live",
            "serve",
            "--help",
        ]))
        .invocation,
        Invocation::Lifecycle(command) if command.is_help_shaped()
    ));
}

#[test]
fn invocation_variants_enforce_mode_precedence() {
    let parsed = parse(&argv(&["--version", "--help"]));
    assert_eq!(parsed.agent, None);
    assert!(matches!(parsed.invocation, Invocation::Help));

    let parsed = parse(&argv(&["--agent-mode", "--help"]));
    assert_eq!(parsed.agent, Some(true));
    assert!(matches!(parsed.invocation, Invocation::Help));

    assert!(matches!(
        parse(&argv(&["--version", "--json"])).invocation,
        Invocation::Version {
            mode: Some(Mode::Json)
        }
    ));
    assert!(matches!(
        parse(&argv(&["--json", "--version"])).invocation,
        Invocation::Version {
            mode: Some(Mode::Json)
        }
    ));
    let parsed = parse(&argv(&["--agent-mode", "query", "--help"]));
    assert_eq!(parsed.agent, Some(true));
    assert!(matches!(
        parsed.invocation,
        Invocation::Lifecycle(command)
            if matches!(*command, LifecycleCommand::Help { topic: HelpTopic::Query })
    ));
}

#[test]
fn snapshot_format_parses_codecs() {
    let flags = parse_session(&argv(&["--snapshot-format", "parquet"]));
    assert_eq!(
        flags.snapshot_format,
        Some(SnapshotFormat::Builtin(relate::SnapshotCodecKind::Parquet))
    );
    #[cfg(feature = "extensions")]
    assert_eq!(
        parse_session(&argv(&["--snapshot-format", "parquet-wdie"])).snapshot_format,
        Some(SnapshotFormat::Codec("parquet-wdie".to_string()))
    );
    #[cfg(not(feature = "extensions"))]
    {
        let err = parse_session_format("parquet-wdie")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unknown snapshot format 'parquet-wdie'"),
            "{err}"
        );
    }
    let flags = parse_session(&argv(&["--snapshot-format", "JSON"]));
    assert_eq!(
        flags.snapshot_format,
        Some(SnapshotFormat::Builtin(relate::SnapshotCodecKind::Json))
    );
    #[cfg(feature = "extensions")]
    assert_eq!(
        parse_session(&argv(&["--snapshot-format", "lines"])).snapshot_format,
        Some(SnapshotFormat::Codec("lines".to_string()))
    );
    #[cfg(not(feature = "extensions"))]
    assert!(parse_session_format("lines").is_err());
}

#[test]
fn a_repeated_preview_flag_accumulates() {
    let expected = relate::PreviewFeatures::parse("ontology,local-callables").features();
    for args in [
        argv(&[
            "--preview",
            "ontology",
            "--preview",
            "local-callables",
            "RETURN 1",
        ]),
        argv(&[
            "--preview",
            "local-callables",
            "--preview",
            "ontology",
            "RETURN 1",
        ]),
        argv(&["--preview", "ontology,local-callables", "RETURN 1"]),
    ] {
        let parsed = parse_session(&args);
        assert_eq!(parsed.preview.features(), expected, "{args:?}");
        assert!(parsed.preview.warnings().is_empty(), "{args:?}");
    }
    let unknown = parse_session(&argv(&[
        "--preview",
        "ontology,bogus",
        "--preview",
        "bogus",
        "RETURN 1",
    ]));
    assert!(unknown
        .preview
        .features()
        .enabled(relate::PreviewFeature::Ontology));
    assert_eq!(unknown.preview.warnings().len(), 1);
    let rendered = unknown.preview.warnings()[0].to_string();
    assert!(rendered.contains("unknown preview feature 'bogus'"));
    assert!(rendered.contains("--preview"));
}

#[test]
fn a_preverb_snapshot_format_is_refused_or_redirected_by_the_row() {
    // REL8-1207: the statement session consumes `--snapshot-format`; a
    // refusing row must not run as if it had. A row with its own
    // post-verb spelling names it, the rest state the refusal.
    let format = &[Rider::Format];
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), format),
        Some(
            "clone does not take --snapshot-format before the verb \
             (try: relate clone --to-snapshot-format F SOURCE DEST)"
                .to_string()
        )
    );
    #[cfg(feature = "info")]
    assert_eq!(
        rider_conflict(HelpTopic::Info.spec(), format),
        Some("info does not take --snapshot-format".to_string())
    );
    // An accepted row never conflicts: the query verb consumes it, and
    // the no-store verbs take it as inert.
    assert_eq!(rider_conflict(HelpTopic::Query.spec(), format), None);
    // The ordered walk: access, then store (on a row that homes it), then
    // the format flag, then the query.
    assert_eq!(
        rider_conflict(
            HelpTopic::Clone.spec(),
            &[Rider::Access, Rider::Format, Rider::Query]
        ),
        Some("clone cannot be combined with a query or an access flag (--read-only)".to_string())
    );
    #[cfg(feature = "info")]
    assert_eq!(
        rider_conflict(HelpTopic::Info.spec(), &[Rider::Store, Rider::Format]),
        Some(
            "info takes --database after the verb, not before it \
             (relate info --database PATH)"
                .to_string()
        )
    );
    assert_eq!(
        rider_conflict(HelpTopic::Clone.spec(), &[Rider::Format, Rider::Query]),
        rider_conflict(HelpTopic::Clone.spec(), format),
        "the format flag answers before the query"
    );
}
