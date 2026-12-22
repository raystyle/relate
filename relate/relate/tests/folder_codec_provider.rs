//! A store names its folder codec (`relate.yaml` `folder.codec`, else its
//! sidecar's record) and an open resolves it through the process-wide
//! provider; a requested snapshot codec must be the one the declared codec
//! opens as. This file is its own test binary: the provider is set once
//! per process.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use relate::folder_codec::{
    set_codec_provider, CheckAnswer, CodecGraph, CodecInfo, CodecNode, CodecOntology, CodecPin,
    CodecProvider, CodecResolveError, CodecSettings, CodecState, CypherValue, DecodeInput, Decoded,
    EncodeInput, Encoded, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    NodeKey,
};
use relate::{Database, Error, OpenOptions, SnapshotCodecKind, Value};

/// `<key> <name>` lines in `*.plines` files, as `(:Line {name})` nodes.
#[derive(Debug)]
struct Plines(CodecInfo);

impl FolderCodec for Plines {
    fn info(&self) -> &CodecInfo {
        &self.0
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let mut graph = CodecGraph::default();
        for file in input.files {
            for line in String::from_utf8_lossy(&file.bytes).lines() {
                let (key, name) = line.split_once(' ').expect("a key and a name");
                graph.nodes.push(CodecNode {
                    key: key.to_string(),
                    labels: vec!["Line".to_string()],
                    props: [("name".to_string(), CypherValue::Str(name.to_string()))]
                        .into_iter()
                        .collect(),
                });
            }
        }
        Ok(Decoded {
            graph,
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        let mut keys = Vec::new();
        let mut lines = Vec::new();
        for node in &input.graph.nodes {
            let key = node.key.clone().unwrap_or_else(|| {
                let key = format!("k{}", node.id);
                keys.push(NodeKey {
                    id: node.id,
                    key: key.clone(),
                });
                key
            });
            let Some(CypherValue::Str(name)) = node.props.get("name") else {
                panic!("a line has a name");
            };
            lines.push(format!("{key} {name}\n"));
        }
        lines.sort();
        Ok(Encoded {
            patch: FolderPatch {
                writes: vec![FolderFile {
                    path: "all.plines".to_string(),
                    bytes: lines.concat().into_bytes(),
                }],
                deletes: Vec::new(),
                keys,
            },
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        _: &[String],
        _: &[FolderFile],
        _: &GraphDelta,
        _: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        Ok(CheckAnswer::Admit)
    }
}

fn plines(name: &str) -> Arc<dyn FolderCodec> {
    Arc::new(Plines(CodecInfo {
        file_extensions: vec!["plines".to_string()],
        ..CodecInfo::new(name, "1.4.0")
    }))
}

/// Resolves `plines`, and `liar` to a codec of another name.
#[derive(Debug)]
struct TestProvider;

impl CodecProvider for TestProvider {
    fn resolve(
        &self,
        name: &str,
        _: &CodecPin,
        _: &CodecSettings,
    ) -> Result<Arc<dyn FolderCodec>, CodecResolveError> {
        match name {
            "plines" => Ok(plines("plines")),
            "liar" => Ok(plines("other")),
            _ => Err(CodecResolveError::Unavailable {
                name: name.to_string(),
            }),
        }
    }
}

static INSTALLED: LazyLock<()> = LazyLock::new(|| {
    set_codec_provider(Arc::new(TestProvider)).expect("the first provider installs");
});

fn store(config: &str) -> tempfile::TempDir {
    LazyLock::force(&INSTALLED);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("relate.yaml"), config).unwrap();
    std::fs::write(dir.path().join("all.plines"), "a Ada\ng Grace\n").unwrap();
    dir
}

fn opts() -> OpenOptions {
    OpenOptions {
        checkpoint_interval: Some(std::time::Duration::ZERO),
        ..OpenOptions::default()
    }
}

fn names(db: &Database) -> Vec<Value> {
    let rows = db
        .connect()
        .unwrap()
        .query("MATCH (n:Line) RETURN n.name AS name ORDER BY name")
        .unwrap();
    rows.rows.into_iter().map(|mut row| row.remove(0)).collect()
}

fn unresolved(dir: &Path, opts: OpenOptions) -> CodecResolveError {
    match Database::open_with(relate_test_support::uri(dir), opts).err() {
        Some(Error::CodecUnresolved(error)) => error,
        Some(other) => panic!("another error: {other}"),
        None => panic!("the open succeeded"),
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut entries: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    entries
}

#[test]
fn a_store_declaring_its_codec_opens_without_a_codec_argument() {
    let dir = store("version: 1\nfolder:\n  codec: {name: plines, version: ^1.2}\n");
    let uri = relate_test_support::uri(dir.path());
    {
        let db = Database::open_with(uri, opts()).unwrap();
        assert_eq!(
            names(&db),
            vec![Value::String("Ada".into()), Value::String("Grace".into())]
        );
        db.connect()
            .unwrap()
            .query("CREATE (:Line {name: 'Mary'})")
            .unwrap();
        db.checkpoint().unwrap();
    }
    let text = std::fs::read_to_string(dir.path().join("all.plines")).unwrap();
    assert!(text.starts_with("a Ada\ng Grace\nk"), "{text}");
    let db = Database::open_with(uri, opts()).unwrap();
    assert_eq!(names(&db).len(), 3);
}

#[test]
fn a_store_without_a_declaration_resolves_the_codec_its_sidecar_records() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let uri = relate_test_support::uri(dir.path());
    Database::open_with(uri, opts())
        .unwrap()
        .checkpoint()
        .unwrap();
    std::fs::remove_file(dir.path().join("relate.yaml")).unwrap();
    let db = Database::open_with(uri, opts()).unwrap();
    assert_eq!(names(&db).len(), 2);
}

#[test]
fn a_vfs_store_declaring_its_codec_opens_without_a_codec_argument() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let vfs = Arc::new(relate_storage::NativeVfs::new(dir.path()));
    let db = Database::open_vfs(vfs, opts()).unwrap();
    assert_eq!(names(&db).len(), 2);
}

#[test]
fn an_uninstalled_codec_refuses_naming_it_and_leaves_the_folder_untouched() {
    let dir = store("version: 1\nfolder:\n  codec: nowhere\n");
    let before = entries(dir.path());
    assert_eq!(
        unresolved(dir.path(), opts()),
        CodecResolveError::Unavailable {
            name: "nowhere".into()
        }
    );
    assert_eq!(entries(dir.path()), before);
}

#[test]
fn a_codec_outside_the_pin_refuses_naming_it() {
    let dir = store("version: 1\nfolder:\n  codec: {name: plines, version: ^2}\n");
    match unresolved(dir.path(), opts()) {
        CodecResolveError::PinMismatch { name, detail } => {
            assert_eq!(name, "plines");
            assert!(detail.contains("1.4.0 does not meet ^2"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    assert!(!dir.path().join(".relate").exists());
}

#[test]
fn a_provider_answering_another_codec_refuses() {
    let dir = store("version: 1\nfolder:\n  codec: liar\n");
    assert_eq!(
        unresolved(dir.path(), opts()),
        CodecResolveError::Mismatch {
            name: "liar".into(),
            supplied: "other".into()
        }
    );
}

#[test]
fn a_supplied_codec_wins_but_must_carry_the_declared_name() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let supplied = |name: &str| OpenOptions {
        folder_codec: Some(plines(name)),
        ..opts()
    };
    assert_eq!(
        unresolved(dir.path(), supplied("names")),
        CodecResolveError::Mismatch {
            name: "plines".into(),
            supplied: "names".into()
        }
    );
    let db = Database::open_with(relate_test_support::uri(dir.path()), supplied("plines")).unwrap();
    assert_eq!(names(&db).len(), 2);
}

#[test]
fn a_declaration_the_sidecar_contradicts_refuses_naming_both() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let uri = relate_test_support::uri(dir.path());
    Database::open_with(uri, opts())
        .unwrap()
        .checkpoint()
        .unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        "version: 1\nfolder:\n  codec: markdown\n",
    )
    .unwrap();
    assert_eq!(
        unresolved(dir.path(), opts()),
        CodecResolveError::RecordedMismatch {
            name: "markdown".into(),
            recorded: "plines".into()
        }
    );
}

fn requesting(kind: SnapshotCodecKind) -> OpenOptions {
    OpenOptions {
        snapshot_codec: Some(kind),
        ..opts()
    }
}

fn requested_mismatch(name: &str, kind: SnapshotCodecKind) -> CodecResolveError {
    CodecResolveError::Mismatch {
        name: name.into(),
        supplied: kind.as_str().into(),
    }
}

#[test]
fn a_requested_builtin_codec_never_bypasses_the_declared_codec() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let before = entries(dir.path());
    for kind in [SnapshotCodecKind::Markdown, SnapshotCodecKind::Json] {
        assert_eq!(
            unresolved(dir.path(), requesting(kind)),
            requested_mismatch("plines", kind)
        );
    }
    assert_eq!(entries(dir.path()), before);
    let db = Database::open_with(
        relate_test_support::uri(dir.path()),
        requesting(SnapshotCodecKind::Folder),
    )
    .unwrap();
    assert_eq!(names(&db).len(), 2);
}

#[test]
fn a_store_declaring_markdown_refuses_another_requested_codec() {
    LazyLock::force(&INSTALLED);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        "version: 1\nfolder:\n  codec: markdown\n",
    )
    .unwrap();
    for kind in [SnapshotCodecKind::Json, SnapshotCodecKind::Folder] {
        assert_eq!(
            unresolved(dir.path(), requesting(kind)),
            requested_mismatch("markdown", kind)
        );
    }
    assert_eq!(entries(dir.path()), ["relate.yaml"]);
    Database::open_with(
        relate_test_support::uri(dir.path()),
        requesting(SnapshotCodecKind::Markdown),
    )
    .unwrap();
}

const ENV_CHILD_DIR: &str = "RELATE_TEST_DECLARED_CODEC_DIR";

#[test]
fn a_snapshot_format_variable_never_bypasses_the_declared_codec() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let before = entries(dir.path());
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "the_snapshot_format_variable_child",
            "--nocapture",
        ])
        .env(ENV_CHILD_DIR, dir.path())
        .env("RELATE_SNAPSHOT_FORMAT", "markdown")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "the child ran"
    );
    assert_eq!(entries(dir.path()), before);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("all.plines")).unwrap(),
        "a Ada\ng Grace\n"
    );
}

#[test]
fn the_snapshot_format_variable_child() {
    let Some(dir) = std::env::var_os(ENV_CHILD_DIR) else {
        return;
    };
    LazyLock::force(&INSTALLED);
    assert_eq!(
        unresolved(Path::new(&dir), opts()),
        requested_mismatch("plines", SnapshotCodecKind::Markdown)
    );
}

#[test]
fn a_store_declaring_markdown_opens_as_a_markdown_vault() {
    LazyLock::force(&INSTALLED);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        "version: 1\nfolder:\n  codec: markdown\n",
    )
    .unwrap();
    let uri = relate_test_support::uri(dir.path());
    let db = Database::open_with(uri, opts()).unwrap();
    db.connect()
        .unwrap()
        .query("CREATE (:Note {name: 'ada'})")
        .unwrap();
    db.checkpoint().unwrap();
    drop(db);
    let files = walk(dir.path());
    assert!(files.iter().any(|path| path.ends_with(".md")), "{files:?}");
}

/// ADR-0935: the export keeps the source's codec, the clone's rule. A
/// folder codec resolved through the provider is not a codec a `.rl`
/// publish can encode (a clone into a folder destination refuses the same
/// way), so the export refuses instead of planting the carried
/// `relate.yaml` over a checkpoint of another codec.
#[test]
fn a_provider_folder_store_refuses_an_export_rather_than_mismatching_its_config() {
    let dir = store("version: 1\nfolder:\n  codec: plines\n");
    let db = Database::open_with(relate_test_support::uri(dir.path()), opts()).unwrap();
    let err = db.export_bundle().unwrap_err();
    assert!(err.to_string().contains("folder codec"), "{err}");
}

fn walk(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path.to_string_lossy().into_owned());
        }
    }
    found
}
