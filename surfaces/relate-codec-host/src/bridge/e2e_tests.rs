use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use relate::folder_codec::{CodecSettings, FolderCodec};
use relate::{Database, OpenOptions, Value};

use super::CodecBridge;
use crate::registry::CodecEntry;
use crate::testkit::{install_package, load, set_mode, sh_fixture, FAST};

fn build_codec_bin(package: &str, bin: &str) -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = std::process::Command::new(cargo)
        .args([
            "build",
            "--package",
            package,
            "--bin",
            bin,
            "--message-format=json",
        ])
        .output()
        .unwrap_or_else(|err| panic!("build {bin}: {err}"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout)
        .unwrap_or_else(|err| panic!("cargo --message-format=json emitted non-UTF-8: {err}"));
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|err| panic!("malformed cargo JSON line ({err}): {line}"))
        })
        .find_map(|msg| {
            (msg.get("reason").and_then(|v| v.as_str()) == Some("compiler-artifact")
                && msg.pointer("/target/name").and_then(|v| v.as_str()) == Some(bin))
            .then(|| {
                msg.get("executable")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
            })
            .flatten()
        })
        .unwrap_or_else(|| panic!("executable artifact for {bin}"))
}

const CSV_ONTOLOGY: &str = concat!(
    "schema: https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json\n",
    "version: \"1\"\n",
    "id: csv-cache-e2e\n",
    "nodes:\n",
    "  person:\n",
    "    labels: {identifier: Person}\n",
    "    properties:\n",
    "      id: {type: INTEGER}\n",
    "      name: {type: STRING}\n",
    "  company:\n",
    "    labels: {identifier: Company}\n",
    "    properties:\n",
    "      id: {type: STRING}\n",
    "      name: {type: STRING}\n",
    "extensions:\n",
    "  data_source_tables:\n",
    "    people.csv:\n",
    "      source: local\n",
    "      columns: [{name: person_id}, {name: name}]\n",
    "    companies.csv:\n",
    "      source: local\n",
    "      columns: [{name: company_id}, {name: name}]\n",
    "  data_source_mappings:\n",
    "    main:\n",
    "      - type: NODE\n",
    "        node: person\n",
    "        table: people.csv\n",
    "        identifying_columns: [person_id]\n",
    "        properties:\n",
    "          id: {column: person_id}\n",
    "          name: {column: name}\n",
    "      - type: NODE\n",
    "        node: company\n",
    "        table: companies.csv\n",
    "        identifying_columns: [company_id]\n",
    "        properties:\n",
    "          id: {column: company_id}\n",
    "          name: {column: name}\n",
);

fn install_recording_structured_codec() -> (tempfile::TempDir, CodecEntry, PathBuf) {
    let built_bin = build_codec_bin(
        "relate-storage-codec-structured",
        "storage-codec-structured",
    );
    let pkg_tmp = tempfile::tempdir().unwrap();
    let wire_log = pkg_tmp.path().join("wire.jsonl");
    let manifest = r#"{"kind":"codec","name":"storage-codec-structured","version":"0.1.0","protocol":"relate-codec/1","format":"structured","executable":"codec.sh"}"#;
    let pkg_dir = install_package(&pkg_tmp, "storage-codec-structured", manifest);
    let copied_bin = pkg_dir.join("storage-codec-structured-bin");
    std::fs::copy(&built_bin, &copied_bin).unwrap();
    set_mode(&copied_bin, 0o755);
    let wrapper = format!(
        "here=$(cd \"$(dirname \"$0\")\" && pwd)\ntee -a '{}' | exec \"$here/storage-codec-structured-bin\"\n",
        wire_log.display()
    );
    sh_fixture(&pkg_dir, "codec.sh", &wrapper);
    let entry = load(&pkg_tmp).codec("structured").unwrap().clone();
    (pkg_tmp, entry, wire_log)
}

fn seed_csv_store(store_dir: &Path) {
    std::fs::create_dir_all(store_dir).unwrap();
    std::fs::write(store_dir.join("ontology.yaml"), CSV_ONTOLOGY).unwrap();
    std::fs::write(
        store_dir.join("people.csv"),
        "person_id,name\n1,Ada\n2,Grace\n",
    )
    .unwrap();
    std::fs::write(
        store_dir.join("companies.csv"),
        "company_id,name\nacme,Acme\n",
    )
    .unwrap();
}

fn open_store(store_dir: &Path, entry: &CodecEntry) -> Database {
    let bridge =
        Arc::new(CodecBridge::connect(entry, None, CodecSettings::default(), FAST).unwrap());
    assert!(bridge.info().session_cache);
    Database::open_with(
        store_dir.to_str().unwrap(),
        OpenOptions {
            checkpoint_interval: Some(Duration::ZERO),
            folder_codec: Some(bridge),
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn assert_wire_log_used_session_cache(wire_log: &Path) {
    let log = std::fs::read_to_string(wire_log).unwrap();
    let requests: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let check_reqs: Vec<&serde_json::Value> = requests
        .iter()
        .filter(|r| r.get("method").and_then(|v| v.as_str()) == Some("check"))
        .collect();
    let encode_reqs: Vec<&serde_json::Value> = requests
        .iter()
        .filter(|r| r.get("method").and_then(|v| v.as_str()) == Some("encode"))
        .collect();
    assert!(!check_reqs.is_empty());
    assert_eq!(encode_reqs.len(), 2);

    assert!(check_reqs
        .iter()
        .all(|r| r.pointer("/params/ontologySha256").is_some()
            && r.pointer("/params/ontology").is_none()));
    assert!(encode_reqs
        .iter()
        .all(|r| r.pointer("/params/ontologySha256").is_some()
            && r.pointer("/params/ontology").is_none()));

    let first_encode_files = encode_reqs[0]
        .pointer("/params/files")
        .and_then(|v| v.as_array())
        .unwrap();
    assert!(first_encode_files
        .iter()
        .all(|f| f.get("sha256").is_some() && f.get("bytes").is_none()));

    let second_encode_files = encode_reqs[1]
        .pointer("/params/files")
        .and_then(|v| v.as_array())
        .unwrap();
    let companies_second = second_encode_files
        .iter()
        .find(|f| f.get("path").and_then(|v| v.as_str()) == Some("companies.csv"))
        .unwrap();
    assert!(companies_second.get("sha256").is_some());
    assert!(companies_second.get("bytes").is_none());
}

#[test]
fn structured_codec_bridge_session_cache_e2e_through_database() {
    let (_pkg_tmp, entry, wire_log) = install_recording_structured_codec();
    let store_tmp = tempfile::tempdir().unwrap();
    let store_dir = store_tmp.path().join("csv-store");
    seed_csv_store(&store_dir);

    {
        let db = open_store(&store_dir, &entry);
        let mut conn = db.connect().unwrap();
        conn.query("MATCH (p:Person {id: 1}) SET p.name = 'Ada Lovelace'")
            .unwrap();
        db.checkpoint().unwrap();
        conn.query("MATCH (p:Person {id: 2}) SET p.name = 'Grace Hopper'")
            .unwrap();
        db.checkpoint().unwrap();
    }

    assert_wire_log_used_session_cache(&wire_log);

    let people_csv = std::fs::read_to_string(store_dir.join("people.csv")).unwrap();
    assert!(people_csv.contains("Ada Lovelace"));
    assert!(people_csv.contains("Grace Hopper"));

    let db2 = open_store(&store_dir, &entry);
    let mut conn2 = db2.connect().unwrap();
    let res = conn2
        .query("MATCH (p:Person) RETURN p.id AS id, p.name AS name ORDER BY id")
        .unwrap();
    assert_eq!(
        res.rows,
        vec![
            vec![Value::Int(1), Value::String("Ada Lovelace".into())],
            vec![Value::Int(2), Value::String("Grace Hopper".into())],
        ]
    );
}
