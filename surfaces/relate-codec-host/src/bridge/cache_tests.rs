use super::*;
use crate::testkit::{
    codec_with_script, decode, encode, names_codec_info, stub_child, wait_until, FAST,
};
use relate::folder_codec::{CodecInfo, CodecSettings, EncodeGraph};

fn cache_caps() -> CodecInfo {
    CodecInfo {
        wants_ontology: true,
        session_cache: true,
        ..names_codec_info()
    }
}

fn sample_file(content: &[u8]) -> Vec<FolderFile> {
    vec![FolderFile {
        path: "people.names".to_string(),
        bytes: content.to_vec(),
    }]
}

fn sample_ontology(tag: &str) -> CodecOntology {
    CodecOntology(serde_json::json!({"nodes": {"Person": {"tag": tag}}}))
}

fn classifying_loop(info: &CodecInfo, init: &str, body: &str) -> String {
    stub_child(
        info,
        &format!(
            r#"id=1
{init}
while read -r line; do
  id=$((id + 1))
  case "$line" in *'"bytes":"'*) f=inline ;; *'"sha256":"'*) f=ref ;; *) f=none ;; esac
  case "$line" in *'"ontology":'*) o=inline ;; *'"ontologySha256":"'*) o=ref ;; *) o=none ;; esac
{body}
done"#
        ),
    )
}

#[test]
fn session_cache_omits_unchanged_bytes_and_ontology_and_resends_on_change() {
    let (_tmp, entry) = codec_with_script(&classifying_loop(
        &cache_caps(),
        "",
        r#"  case "$line" in
    *'"method":"select"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"paths":["%s"]}}\n' "$id" "$o"
      ;;
    *'"method":"decode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"nodes":[{"key":"%s:%s","labels":[],"props":{}}],"rels":[]}}\n' "$id" "$f" "$o"
      ;;
    *'"method":"check"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"answer":"admit"}}\n' "$id"
      case "$f:$o" in ref:ref) ;; *) exit 9 ;; esac
      ;;
    *'"method":"encode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"writes":[],"deletes":[],"keys":[{"id":1,"key":"%s:%s"}]}}\n' "$id" "$f" "$o"
      ;;
  esac"#,
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(bridge.info().session_cache);

    let f1 = sample_file(b"a Ada\n");
    let f2 = sample_file(b"a Grace\n");
    let o1 = sample_ontology("v1");
    let o2 = sample_ontology("v2");
    let empty = EncodeGraph::default();

    assert_eq!(
        bridge.select(&["people.names".into()], Some(&o1)).unwrap(),
        ["inline"]
    );

    let d1 = decode(&bridge, &f1, Some(&o1)).unwrap();
    assert_eq!(d1.nodes[0].key, "inline:ref");

    let c1 = bridge
        .check(
            &["people.names".into()],
            &f1,
            &GraphDelta::default(),
            Some(&o1),
        )
        .unwrap();
    assert_eq!(c1, CheckAnswer::Admit);

    let e1 = encode(&bridge, &f1, &empty, Some(&o1)).unwrap();
    assert_eq!(e1.keys[0].key, "ref:ref");

    let e2 = encode(&bridge, &f2, &empty, Some(&o1)).unwrap();
    assert_eq!(e2.keys[0].key, "inline:ref");

    let e3 = encode(&bridge, &f2, &empty, Some(&o2)).unwrap();
    assert_eq!(e3.keys[0].key, "ref:inline");

    let e4 = encode(&bridge, &f2, &empty, Some(&o2)).unwrap();
    assert_eq!(e4.keys[0].key, "ref:ref");
}

#[test]
fn cache_miss_retries_inline_on_same_session_and_repopulates_cache() {
    let (_tmp, entry) = codec_with_script(&classifying_loop(
        &cache_caps(),
        "missed=0",
        r#"  if [ "$id" -eq 3 ] && [ "$missed" -eq 0 ]; then
    case "$f:$o" in ref:ref) ;; *) exit 8 ;; esac
    missed=1
    printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32003,"message":"cache miss: evicted"}}\n' "$id"
    continue
  fi
  case "$line" in
    *'"method":"decode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"nodes":[{"key":"%s:%s:%s","labels":[],"props":{}}],"rels":[]}}\n' "$id" "$id" "$f" "$o"
      ;;
    *'"method":"encode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"writes":[],"deletes":[],"keys":[{"id":1,"key":"%s:%s:%s"}]}}\n' "$id" "$id" "$f" "$o"
      ;;
  esac"#,
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let f1 = sample_file(b"a Ada\n");
    let o1 = sample_ontology("v1");
    let empty = EncodeGraph::default();

    let d1 = decode(&bridge, &f1, Some(&o1)).unwrap();
    assert_eq!(d1.nodes[0].key, "2:inline:inline");

    let e1 = encode(&bridge, &f1, &empty, Some(&o1)).unwrap();
    assert_eq!(e1.keys[0].key, "4:inline:inline");

    let e2 = encode(&bridge, &f1, &empty, Some(&o1)).unwrap();
    assert_eq!(e2.keys[0].key, "5:ref:ref");
}

#[test]
fn cache_miss_on_inline_request_fails_closed_without_looping() {
    let (_tmp, entry) = codec_with_script(&stub_child(
        &CodecInfo {
            session_cache: true,
            ..names_codec_info()
        },
        r#"read -r line || exit 0
echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32003,"message":"bogus miss on inline"}}'"#,
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let err = decode(&bridge, &sample_file(b"a Ada\n"), None).unwrap_err();
    assert!(
        matches!(&err, FolderCodecError::Transport(message) if message.contains("bogus miss on inline")),
        "{err:?}"
    );
}

#[test]
fn respawn_resets_session_cache_and_sends_full_bytes_to_fresh_child() {
    let (_tmp, entry) = codec_with_script(&stub_child(
        &cache_caps(),
        r#"read -r line || exit 0
case "$line" in *'"bytes":"'*) f=inline ;; *'"sha256":"'*) f=ref ;; *) f=none ;; esac
case "$line" in *'"ontology":'*) o=inline ;; *'"ontologySha256":"'*) o=ref ;; *) o=none ;; esac
printf '{"jsonrpc":"2.0","id":2,"result":{"nodes":[{"key":"%s:%s","labels":[],"props":{}}],"rels":[]}}\n' "$f" "$o""#,
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    let f1 = sample_file(b"a Ada\n");
    let o1 = sample_ontology("v1");

    let d1 = decode(&bridge, &f1, Some(&o1)).unwrap();
    assert_eq!(d1.nodes[0].key, "inline:inline");

    wait_until(|| !bridge.session_usable(), "child exits after first call");

    let d2 = decode(&bridge, &f1, Some(&o1)).unwrap();
    assert_eq!(d2.nodes[0].key, "inline:inline");
}

#[test]
fn respawn_changing_session_cache_capability_is_refused() {
    let (_tmp, entry) = codec_with_script(
        r#"read -r line
here=$(dirname "$0")
if [ -e "$here/spawned" ]; then
  sc=""
else
  sc=',"sessionCache":true'
  touch "$here/spawned"
fi
echo '{"jsonrpc":"2.0","id":1,"result":{"protocol":"relate-codec/1","codec":{"name":"names-codec","version":"0.3.0","fileExtensions":["names"]'"$sc"'}}}'
read -r line || exit 0
echo '{"jsonrpc":"2.0","id":2,"result":{"nodes":[],"rels":[]}}'
"#,
    );
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(bridge.info().session_cache);
    decode(&bridge, &sample_file(b"a Ada\n"), None).unwrap();
    wait_until(|| !bridge.session_usable(), "child exits after first call");
    let err = decode(&bridge, &sample_file(b"a Ada\n"), None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("session cache"), "{err}");
}

#[test]
fn legacy_child_without_session_cache_always_receives_full_bytes_and_ontology() {
    let (_tmp, entry) = codec_with_script(&classifying_loop(
        &CodecInfo {
            wants_ontology: true,
            ..names_codec_info()
        },
        "",
        r#"  case "$line" in *'"sha256"'*|*'"ontologySha256"'*) exit 9 ;; esac
  case "$line" in
    *'"method":"decode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"nodes":[{"key":"%s:%s","labels":[],"props":{}}],"rels":[]}}\n' "$id" "$f" "$o"
      ;;
    *'"method":"encode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"writes":[],"deletes":[],"keys":[{"id":1,"key":"%s:%s"}]}}\n' "$id" "$f" "$o"
      ;;
  esac"#,
    ));
    let bridge = CodecBridge::connect(&entry, None, CodecSettings::default(), FAST).unwrap();
    assert!(!bridge.info().session_cache);
    let f1 = sample_file(b"a Ada\n");
    let o1 = sample_ontology("v1");

    let d1 = decode(&bridge, &f1, Some(&o1)).unwrap();
    assert_eq!(d1.nodes[0].key, "inline:inline");

    let e1 = encode(&bridge, &f1, &EncodeGraph::default(), Some(&o1)).unwrap();
    assert_eq!(e1.keys[0].key, "inline:inline");
}
