use std::time::Instant;

use super::*;
use crate::testkit::{
    codec_child_as, codec_manifest, codec_with_script, decode, encode, install_package, load,
    names_codec_info, stub_child, FAST,
};
use relate::folder_codec::{CodecError, CodecSettings, EncodeGraph, FolderPatch, RefusalPoint};

/// [`codec_child_as`] answering the manifest's own version.
fn codec_child(name: &str, body: &str) -> String {
    codec_child_as(name, "0.3.0", body)
}

fn installed_codec(body: &str) -> (tempfile::TempDir, CodecEntry) {
    codec_with_script(&codec_child("names-codec", body))
}

fn files() -> Vec<FolderFile> {
    vec![FolderFile {
        path: "people.names".to_string(),
        bytes: b"a Ada\n".to_vec(),
    }]
}

#[test]
fn connect_learns_the_file_extensions_and_names_the_store_by_format() {
    let (_tmp, entry) = installed_codec("exit 0");
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert_eq!(bridge.info().name, "names");
    assert_eq!(bridge.info().version, "0.3.0");
    assert_eq!(bridge.file_extensions(), ["names"]);
}

#[test]
fn select_offers_the_paths_and_returns_the_codecs_choice() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"method":"select","params":{"paths":[".env","CODEOWNERS","a.names"]}'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"paths":[".env","a.names"]}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let offered = [".env", "CODEOWNERS", "a.names"].map(String::from);
    assert_eq!(bridge.select(&offered, None).unwrap(), [".env", "a.names"]);
}

#[test]
fn decode_returns_the_codec_graph() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"method":"decode"'*'"path":"people.names"'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[{"key":"a","labels":["Person"],"props":{}}],"rels":[]}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let graph = decode(&bridge, &files(), None).unwrap();
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(graph.nodes[0].key, "a");
}

/// The recorded state and the value-encoding marker ride `decode`, and
/// the state the codec answers is the one the load leaves; an answer
/// without state leaves none.
#[test]
fn decode_carries_the_state_and_the_value_encoding_both_ways() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"state":{"seen":1},"valueEncoding":2'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[],"rels":[],"state":{"seen":2}}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let mut state = CodecState::default();
    state.0.insert("seen".into(), serde_json::json!(1));
    let decoded = bridge
        .decode(DecodeInput {
            files: &files(),
            ontology: None,
            state: &state,
            value_encoding: 2,
        })
        .unwrap();
    assert_eq!(decoded.state.0.get("seen"), Some(&serde_json::json!(2)));

    let (_tmp, entry) =
        installed_codec(r#"echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[],"rels":[]}}'"#);
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let decoded = bridge
        .decode(DecodeInput {
            files: &files(),
            ontology: None,
            state: &state,
            value_encoding: 2,
        })
        .unwrap();
    assert_eq!(decoded.state, CodecState::default());
}

/// The recorded state and the vector-indexed properties ride `encode`,
/// and the state the codec answers is the one the checkpoint leaves.
#[test]
fn encode_carries_the_state_and_the_vector_properties_both_ways() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"state":{"seen":1},"vectorProperties":[["Doc","embedding"]]'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"writes":[],"deletes":[],"keys":[],"state":{"seen":2}}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let mut state = CodecState::default();
    state.0.insert("seen".into(), serde_json::json!(1));
    let pairs = std::collections::BTreeSet::from([("Doc".to_string(), "embedding".to_string())]);
    let encoded = bridge
        .encode(EncodeInput {
            files: &files(),
            graph: &EncodeGraph::default(),
            ontology: None,
            state: &state,
            vector_properties: &pairs,
        })
        .unwrap();
    assert_eq!(encoded.state.0.get("seen"), Some(&serde_json::json!(2)));
    assert_eq!(encoded.patch, FolderPatch::default());
}

#[test]
fn a_codec_refusal_fails_the_call_typed_with_its_kind() {
    let (_tmp, entry) = installed_codec(
        r#"echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32002,"message":"cannot express that"}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let err = encode(&bridge, &files(), &EncodeGraph::default(), None).unwrap_err();
    assert_eq!(
        err,
        FolderCodecError::Codec(CodecError::unsupported("cannot express that"))
    );
}

#[test]
fn a_transport_failure_is_not_a_codec_refusal() {
    let (_tmp, entry) = installed_codec(
        r#"echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"internal"}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let err = decode(&bridge, &files(), None).unwrap_err();
    assert!(
        matches!(&err, FolderCodecError::Transport(message) if message.contains("internal")),
        "{err:?}"
    );
}

fn serving_child(wants_ontology: bool) -> String {
    let info = CodecInfo {
        wants_ontology,
        ..names_codec_info()
    };
    stub_child(
        &info,
        r#"n=0
while read -r line; do
  n=$((n + 1))
  id=$((n + 1))
  case "$line" in *'"ontology"'*) o=yes ;; *) o=no ;; esac
  printf '{"jsonrpc":"2.0","id":%s,"result":{"nodes":[{"key":"%s-%s","labels":[],"props":{}}],"rels":[]}}\n' "$id" "$n" "$o"
done"#,
    )
}

fn serving_codec(wants_ontology: bool) -> (tempfile::TempDir, CodecEntry) {
    codec_with_script(&serving_child(wants_ontology))
}

fn decoded_key(bridge: &CodecBridge, ontology: Option<&CodecOntology>) -> String {
    decode(bridge, &files(), ontology).unwrap().nodes[0]
        .key
        .clone()
}

#[test]
fn one_child_serves_every_call_of_the_store() {
    let (_tmp, entry) = serving_codec(false);
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(!bridge.info().wants_ontology);
    assert_eq!(decoded_key(&bridge, None), "1-no");
    assert_eq!(decoded_key(&bridge, None), "2-no");
    assert_eq!(decoded_key(&bridge, None), "3-no");
}

#[test]
fn an_opted_in_codec_receives_the_ontology_on_the_wire() {
    let (_tmp, entry) = serving_codec(true);
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(bridge.info().wants_ontology);
    let ontology = CodecOntology(serde_json::json!({"nodes": {}}));
    assert_eq!(decoded_key(&bridge, Some(&ontology)), "1-yes");
    assert_eq!(decoded_key(&bridge, None), "2-no");
}

/// Wait for the store's session child to exit after its one call.
fn wait_until_child_exits(bridge: &CodecBridge) {
    crate::testkit::wait_until(
        || !bridge.session_usable(),
        "the child exits after one call",
    );
}

#[test]
fn a_child_that_exits_between_calls_is_respawned() {
    let (_tmp, entry) =
        installed_codec(r#"echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[],"rels":[]}}'"#);
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    decode(&bridge, &files(), None).unwrap();
    wait_until_child_exits(&bridge);
    decode(&bridge, &files(), None).unwrap();
}

#[test]
fn a_respawned_child_declaring_other_facts_is_refused() {
    let (_tmp, entry) = codec_with_script(
        r#"read -r line
here=$(dirname "$0")
if [ -e "$here/spawned" ]; then ext=txt; else ext=names; touch "$here/spawned"; fi
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"relate-codec/1","codec":{"name":"names-codec","version":"0.3.0","fileExtensions":["'"$ext"'"]}}}'
read -r line || exit 0
echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[],"rels":[]}}'
"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    decode(&bridge, &files(), None).unwrap();
    wait_until_child_exits(&bridge);
    let err = decode(&bridge, &files(), None).unwrap_err().to_string();
    assert!(
        err.contains(
            "the restarted codec declared file extensions ['txt'], no ontology, refusing at \
             commit, but the store opened with file extensions ['names'], no ontology, \
             refusing at commit"
        ),
        "{err}"
    );
    assert_eq!(
        bridge.file_extensions(),
        ["names"],
        "the store keeps its facts"
    );
}

#[test]
fn the_bridge_checks_on_the_wire_and_keeps_the_declared_refusal_point() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"method":"check"'*'"paths":[]'*) ;; *) exit 4 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"answer":"need","paths":["people.names"]}}'
read -r line || exit 0
case "$line" in *'"paths":["people.names"]'*) ;; *) exit 5 ;; esac
echo '{"jsonrpc":"2.0","id":3,"error":{"code":-32002,"message":"two people share a key"}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert_eq!(bridge.info().refusal_point, RefusalPoint::Commit);
    let delta = GraphDelta::default();
    assert_eq!(
        bridge.check(&[], &[], &delta, None).unwrap(),
        CheckAnswer::Need(vec!["people.names".to_string()])
    );
    let asked = ["people.names".to_string()];
    match bridge.check(&asked, &files(), &delta, None).unwrap_err() {
        FolderCodecError::Codec(refusal) => {
            assert_eq!(refusal, CodecError::unsupported("two people share a key"))
        }
        other @ FolderCodecError::Transport(_) => panic!("a typed refusal, got {other}"),
    }

    let (_tmp, entry) = codec_with_script(
        r#"read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"relate-codec/1","codec":{"name":"names-codec","version":"0.3.0","fileExtensions":["names"],"refusalPoint":"total"}}}'
"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert_eq!(bridge.info().refusal_point, RefusalPoint::Total);
}

#[test]
fn a_request_the_wire_cannot_carry_keeps_the_session() {
    let (_tmp, entry) = serving_codec(false);
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let graph = EncodeGraph {
        nodes: vec![relate::folder_codec::EncodeNode {
            id: 0,
            key: None,
            labels: Vec::new(),
            props: [(
                "x".to_string(),
                relate::folder_codec::CypherValue::Float(f64::NAN),
            )]
            .into_iter()
            .collect(),
        }],
        rels: Vec::new(),
    };
    let err = encode(&bridge, &files(), &graph, None).unwrap_err();
    assert!(
        matches!(&err, FolderCodecError::Transport(message) if message.contains("'encode' request")),
        "{err}"
    );
    assert_eq!(decoded_key(&bridge, None), "1-no", "the same child answers");
}

#[test]
fn a_child_that_dies_mid_call_keeps_its_stderr_out_of_the_error() {
    let (_tmp, entry) = installed_codec("echo 'out of cheese' >&2\nexit 3");
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let err = decode(&bridge, &files(), None).unwrap_err().to_string();
    assert!(err.contains("ended before answering 'decode'"), "{err}");
    assert!(!err.contains("out of cheese"), "{err}");
}

#[test]
fn a_silent_child_fails_at_the_deadline_and_is_reaped() {
    // The one deadline bounds the child's `initialize` answer as well as the
    // silent call under test, so it must outlast a loaded host's process
    // start (a 500 ms one let `connect` itself time out under load) while the
    // silence it asserts still ends the call well before the child's sleep.
    const DEADLINE: Duration = Duration::from_secs(3);
    let (_tmp, entry) = installed_codec("sleep 30");
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), DEADLINE).unwrap();
    let started = Instant::now();
    let err = decode(&bridge, &files(), None).unwrap_err().to_string();
    assert!(err.contains("did not answer 'decode' within 3s"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_child_answering_another_name_or_version_is_refused() {
    for (name, version, answered) in [
        ("impostor", "0.3.0", "impostor 0.3.0"),
        ("names-codec", "9.9.9", "names-codec 9.9.9"),
    ] {
        let (_tmp, entry) = codec_with_script(&codec_child_as(name, version, "exit 0"));
        let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "the codec answered initialize as '{answered}', but its manifest names \
                 'names-codec 0.3.0'"
            )
        );
    }
}

#[test]
fn a_dying_childs_stderr_reaches_the_host_sanitized() {
    let report = stderr_report("codec package 'x' 1", "bad\u{1b}[31m exit").unwrap();
    assert!(report.starts_with("relate: codec package 'x' 1 wrote on stderr: bad"));
    assert!(!report.contains('\u{1b}'), "{report:?}");
    assert_eq!(stderr_report("codec package 'x' 1", ""), None);
}

#[test]
fn a_missing_executable_fails_the_connect() {
    let tmp = tempfile::tempdir().unwrap();
    install_package(&tmp, "names-codec", &codec_manifest("names-codec", "names"));
    let entry = load(&tmp).codec("names").unwrap().clone();
    let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("codec package 'names-codec' 0.3.0: cannot resolve its executable"),
        "{err}"
    );
    assert!(!err.contains(&*tmp.path().to_string_lossy()), "{err}");
}

/// The settings the bridge opens with ride the `initialize` handshake.
#[test]
fn initialize_carries_the_bridges_settings() {
    let (_tmp, entry) = codec_with_script(
        r#"read -r line
case "$line" in *'"settings":{"bodies":["summary"]}'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"relate-codec/1","codec":{"name":"names-codec","version":"0.3.0","fileExtensions":["names"]}}}'
read -r line || exit 0
"#,
    );
    let settings = CodecSettings(serde_json::Map::from_iter([(
        "bodies".to_string(),
        serde_json::json!(["summary"]),
    )]));
    CodecBridge::connect(&entry, None, settings, FAST).unwrap();
    let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("the codec ended before answering 'initialize'"),
        "{err}"
    );
}

/// The optional methods answer the codec's own over the wire.
#[test]
fn the_optional_methods_ride_the_wire() {
    let (_tmp, entry) = installed_codec(
        r#"case "$line" in *'"method":"implicitKeys","params":{"state":{"seen":1}}'*) ;; *) exit 7 ;; esac
echo '{"jsonrpc":"2.0","id":2,"result":{"keys":{"Person":"name"}}}'
read -r line || exit 0
case "$line" in *'"method":"legacyRelIdentities"'*'"type":"KNOWS"'*) ;; *) exit 8 ;; esac
echo '{"jsonrpc":"2.0","id":3,"result":{"identities":["old"]}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let mut state = CodecState::default();
    state.0.insert("seen".into(), serde_json::json!(1));
    assert_eq!(
        bridge.implicit_keys(&state).unwrap(),
        BTreeMap::from([("Person".to_string(), "name".to_string())])
    );
    let rel = CodecRel {
        rel_type: "KNOWS".into(),
        start: "a".into(),
        end: "b".into(),
        props: Default::default(),
    };
    assert_eq!(
        bridge.legacy_rel_identities(&[rel]).unwrap(),
        [Some("old".to_string())]
    );
}

/// A child that does not serve an optional method answers `-32601`: the
/// bridge reads the method's empty answer and keeps the session.
#[test]
fn an_unserved_optional_method_is_its_empty_answer_and_keeps_the_session() {
    let (_tmp, entry) = installed_codec(
        r#"echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"unknown codec method"}}'
read -r line || exit 0
echo '{"jsonrpc":"2.0","id":3,"error":{"code":-32601,"message":"unknown codec method"}}'
read -r line || exit 0
echo '{"jsonrpc":"2.0","id":4,"result":{"nodes":[],"rels":[]}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(bridge
        .implicit_keys(&CodecState::default())
        .unwrap()
        .is_empty());
    let rel = CodecRel {
        rel_type: "KNOWS".into(),
        start: "a".into(),
        end: "b".into(),
        props: Default::default(),
    };
    assert_eq!(
        bridge.legacy_rel_identities(&[rel.clone(), rel]).unwrap(),
        [None, None]
    );
    assert!(bridge.session_usable(), "the session is kept");
    assert!(decode(&bridge, &files(), None).unwrap().nodes.is_empty());
}

/// `-32601` on a required method is the transport's failure.
#[test]
fn an_unserved_required_method_breaks_the_session() {
    let (_tmp, entry) = installed_codec(
        r#"echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"unknown codec method"}}'"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(matches!(
        decode(&bridge, &files(), None),
        Err(FolderCodecError::Transport(message)) if message.contains("-32601")
    ));
}

fn sha256_of(path: &Path) -> String {
    file_sha256(path).unwrap()
}

#[test]
fn a_pinned_digest_admits_its_executable_and_refuses_another() {
    let (_tmp, entry) = installed_codec("exit 0");
    let digest = sha256_of(&entry.executable_path());
    CodecBridge::connect(
        &entry,
        Some(&digest.to_ascii_uppercase()),
        CodecSettings::default(),
        FAST,
    )
    .expect("the pinned executable starts");

    let other = "0".repeat(64);
    match CodecBridge::connect(&entry, Some(&other), CodecSettings::default(), FAST) {
        Err(ConnectError::Digest(detail)) => {
            assert!(
                detail.contains(&digest) && detail.contains(&other),
                "{detail}"
            )
        }
        other => panic!("expected a digest refusal, got {other:?}"),
    }
}

#[test]
fn a_respawn_of_a_changed_executable_is_refused_by_its_pin() {
    let (_tmp, entry) = installed_codec("exit 0");
    let digest = sha256_of(&entry.executable_path());
    let bridge =
        CodecBridge::connect(&entry, Some(&digest), CodecSettings::default(), FAST).unwrap();
    let replacement = crate::testkit::sh_fixture(
        &entry.package_dir,
        "codec.next",
        &codec_child("names-codec", "exit 1"),
    );
    std::fs::rename(replacement, entry.executable_path()).unwrap();
    let first = decode(&bridge, &files(), None).unwrap_err().to_string();
    assert!(first.contains("ended before answering 'decode'"), "{first}");
    let err = decode(&bridge, &files(), None).unwrap_err().to_string();
    assert!(err.contains("not the pinned"), "{err}");
}

fn declaring(info: &CodecInfo) -> String {
    stub_child(info, "read -r line || exit 0")
}

#[test]
fn a_view_file_name_the_store_could_lose_a_file_to_refuses_the_handshake() {
    for (name, refusal) in [
        ("", "it is empty"),
        ("sub/index.md", "it carries a path separator"),
        ("..", "it is '.' or '..'"),
        ("RELATE.yaml", "it names a store-reserved file"),
        ("ontology.json", "it names a store-reserved file"),
    ] {
        let (_tmp, entry) = codec_with_script(&declaring(&CodecInfo {
            view_file_names: vec![name.into()],
            ..names_codec_info()
        }));
        let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap_err();
        assert!(
            matches!(&err, ConnectError::Failed(message)
                if message == &format!("the codec declared the view file name '{name}': {refusal}")),
            "{name:?}: {err:?}"
        );
    }
    let (_tmp, entry) = codec_with_script(&declaring(&CodecInfo {
        view_file_names: vec!["index.names".into()],
        ..names_codec_info()
    }));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert_eq!(bridge.info().view_file_names, ["index.names"]);
}

#[test]
fn hidden_files_are_walked_only_when_the_codec_opts_in() {
    let (_tmp, entry) = installed_codec("exit 0");
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(!bridge.info().walks_hidden_files);
    let (_tmp, entry) = codec_with_script(&declaring(&CodecInfo {
        walks_hidden_files: true,
        ..names_codec_info()
    }));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(bridge.info().walks_hidden_files);
}

#[test]
fn a_codec_restarting_past_its_budget_latches_until_the_store_reopens() {
    let (_tmp, entry) = codec_with_script(&format!(
        "echo spawn >> spawns\n{}",
        codec_child("names-codec", "exit 3")
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    for _ in 0..=RESPAWN_BUDGET {
        let err = decode(&bridge, &files(), None).unwrap_err().to_string();
        assert!(err.contains("ended before answering 'decode'"), "{err}");
    }
    for _ in 0..2 {
        let err = decode(&bridge, &files(), None).unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "codec package 'names-codec' 0.3.0 restarted \
                 {RESPAWN_BUDGET} times within {RESPAWN_WINDOW:?}; it serves no more calls \
                 until the store is reopened"
            )
        );
    }
    let spawns = std::fs::read_to_string(entry.package_dir.join("spawns")).unwrap();
    assert_eq!(spawns.lines().count(), RESPAWN_BUDGET + 1);
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
        .expect("a reopen starts afresh");
}

#[test]
fn the_child_runs_in_its_package_directory_with_a_cleared_environment() {
    let dropped = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .find(|key| {
            !child::keeps_env(std::ffi::OsStr::new(key))
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
    let probe = dropped.as_deref().unwrap_or("RELATE_NO_SUCH_VARIABLE");
    let (_tmp, entry) = codec_with_script(&format!(
        "printf '%s' \"${{{probe}-unset}}\" > seen_env\nprintf '%s' \"${{PATH:+set}}\" > seen_path\npwd -P > seen_cwd\n{}",
        codec_child("names-codec", "exit 0")
    ));
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let read = |name: &str| std::fs::read_to_string(entry.package_dir.join(name)).unwrap();
    assert_eq!(read("seen_env"), "unset", "{probe} reached the child");
    assert_eq!(read("seen_path"), "set");
    assert_eq!(
        Path::new(read("seen_cwd").trim_end()),
        std::fs::canonicalize(&entry.package_dir).unwrap()
    );
}

#[test]
fn the_kept_environment_is_the_allowlist_and_the_locale() {
    for key in ["PATH", "HOME", "LANG", "TMPDIR", "LC_ALL", "LC_CTYPE"] {
        assert!(child::keeps_env(std::ffi::OsStr::new(key)), "{key}");
    }
    for key in [
        "AWS_SECRET_ACCESS_KEY",
        "RELATE_PREVIEW",
        "LD_PRELOAD",
        "LCX",
        "XDG_CONFIG_HOME",
    ] {
        assert!(!child::keeps_env(std::ffi::OsStr::new(key)), "{key}");
    }
}

#[cfg(unix)]
#[test]
fn an_executable_linked_outside_its_package_refuses() {
    let (tmp, entry) = installed_codec("exit 0");
    let outside = crate::testkit::sh_fixture(
        tmp.path(),
        "outside.sh",
        &codec_child("names-codec", "exit 0"),
    );
    std::fs::remove_file(entry.executable_path()).unwrap();
    std::os::unix::fs::symlink(&outside, entry.executable_path()).unwrap();
    let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "codec package 'names-codec' 0.3.0: its executable resolves outside the package directory"
    );

    std::fs::remove_file(entry.executable_path()).unwrap();
    std::fs::rename(&outside, entry.package_dir.join("real.sh")).unwrap();
    std::os::unix::fs::symlink("real.sh", entry.executable_path()).unwrap();
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
        .expect("a link inside the package resolves");
}

#[cfg(unix)]
#[test]
fn a_package_directory_others_can_write_refuses() {
    let (_tmp, entry) = installed_codec("exit 0");
    for mode in [0o775, 0o757] {
        crate::testkit::set_mode(&entry.package_dir, mode);
        let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            format!(
                "codec package 'names-codec' 0.3.0: its package directory is writable by group \
                 or others (mode {mode:03o}); clear the group and other write bits"
            )
        );
    }
    crate::testkit::set_mode(&entry.package_dir, 0o755);
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
}

#[cfg(unix)]
#[test]
fn an_extensions_directory_others_can_write_refuses() {
    let (_tmp, entry) = installed_codec("exit 0");
    let extensions = entry.package_dir.parent().unwrap().to_path_buf();
    for mode in [0o775, 0o757, 0o777] {
        crate::testkit::set_mode(&extensions, mode);
        let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            format!(
                "codec package 'names-codec' 0.3.0: its extensions directory is writable by \
                 group or others (mode {mode:03o}); clear the group and other write bits"
            )
        );
    }
    crate::testkit::set_mode(&extensions, 0o755);
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
}

/// The launch-path predicate: the owner must be the process's effective
/// user or root, and no group or other write bit may be set — ownership
/// judged first.
#[cfg(unix)]
#[test]
fn a_launch_path_is_trusted_only_when_its_owner_is_the_user_or_root() {
    assert_eq!(untrusted_by("executable", 0o755, 501, 501), None);
    assert_eq!(untrusted_by("executable", 0o700, 0, 501), None);
    assert_eq!(untrusted_by("package directory", 0o755, 0, 0), None);
    assert_eq!(
        untrusted_by("executable", 0o755, 502, 501).as_deref(),
        Some(
            "its executable is owned by another account (uid 502); it must be owned by the \
             user running relate (uid 501) or by root"
        )
    );
    assert_eq!(
        untrusted_by("package directory", 0o777, 502, 501).as_deref(),
        Some(
            "its package directory is owned by another account (uid 502); it must be owned \
             by the user running relate (uid 501) or by root"
        )
    );
    assert_eq!(
        untrusted_by("extensions directory", 0o40775, 0, 501).as_deref(),
        Some(
            "its extensions directory is writable by group or others (mode 775); clear the \
             group and other write bits"
        )
    );
}

#[cfg(unix)]
#[test]
fn an_executable_others_can_write_refuses() {
    let (_tmp, entry) = installed_codec("exit 0");
    for mode in [0o775, 0o757, 0o777] {
        crate::testkit::set_mode(&entry.executable_path(), mode);
        let err = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            format!(
                "codec package 'names-codec' 0.3.0: its executable is writable by group or \
                 others (mode {mode:03o}); clear the group and other write bits"
            )
        );
    }
    // A link inside the package is judged by the file it resolves to.
    crate::testkit::set_mode(&entry.executable_path(), 0o777);
    std::fs::rename(entry.executable_path(), entry.package_dir.join("real.sh")).unwrap();
    std::os::unix::fs::symlink("real.sh", entry.executable_path()).unwrap();
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap_err();
    crate::testkit::set_mode(&entry.package_dir.join("real.sh"), 0o755);
    CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
}

#[cfg(unix)]
#[test]
fn a_child_that_exits_between_calls_takes_what_it_started_with_it() {
    let (_tmp, entry) = installed_codec(
        "sleep 30 </dev/null >/dev/null 2>&1 &\necho $! > grandchild\necho \
         '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"paths\":[]}}'\nexit 0",
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    bridge.select(&["a.names".to_string()], None).unwrap();
    wait_until_child_exits(&bridge);
    let pid: libc::pid_t = std::fs::read_to_string(entry.package_dir.join("grandchild"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let started = Instant::now();
    // SAFETY: signal 0 only probes whether the process exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(
            started.elapsed() < FAST,
            "the grandchild {pid} outlived its exited child"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_broken_session_kills_what_its_child_started() {
    let (_tmp, entry) =
        installed_codec("sleep 30 </dev/null >/dev/null 2>&1 &\necho $! > grandchild\nexit 3");
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    decode(&bridge, &files(), None).unwrap_err();
    let pid: libc::pid_t = std::fs::read_to_string(entry.package_dir.join("grandchild"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let started = Instant::now();
    // SAFETY: signal 0 only probes whether the process exists.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(
            started.elapsed() < FAST,
            "the grandchild {pid} outlived its session"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
