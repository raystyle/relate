//! Sidecar-layer tests (ADR-0406 §4/§5): the engine-directory probe,
//! the walk's failure order, the stat-first guard, and the codec-state
//! admission beside the host's keys — the layer every
//! folder codec shares, pinned here over the built-in markdown codec's
//! file class.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{Node, PropertyMap, Value};
use relate_executor::Graph;

use relate_model::folder_codec::{
    CheckAnswer, CodecGraph, CodecInfo, CodecOntology, CodecState, DecodeInput, Decoded,
    EncodeInput, Encoded, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    RefusalPoint,
};

use super::*;
use crate::codec::folder::{FolderFiles, FolderOpen};
use crate::codec::SnapshotCodecKind;
use crate::vfs::NativeVfs;

/// A one-node graph a markdown checkpoint renders to `Person/Ada.md`.
fn ada_graph() -> Graph {
    let graph = Graph::default();
    graph
        .load_checkpoint_node(Node::new(
            1,
            Arc::new(vec!["Person".to_string()]),
            PropertyMap::share(BTreeMap::from([(
                "name".to_string(),
                Value::String(Arc::from("Ada")),
            )])),
        ))
        .unwrap();
    graph.set_next_node_id(2);
    graph.set_next_rel_id(1);
    graph.set_commit_ts(1);
    graph
}

/// The sidecar probe fails closed when the engine directory cannot be
/// stat'ed: a denied stat is an error naming the engine directory, never
/// `ManifestProbe::Absent` (which would let the open proceed as fresh).
#[cfg(unix)]
#[test]
fn probe_sidecar_fails_closed_on_a_denied_stat() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let engine = dir.path().join(LEGACY_ENGINE_DIR);
    std::fs::create_dir(&engine).unwrap();
    std::fs::write(engine.join("manifest.json"), b"{}").unwrap();
    let vfs = NativeVfs::new(dir.path());
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o000)).unwrap();
    let denied = std::fs::metadata(engine.join("manifest.json")).is_err();
    let probed = probe_sidecar(&vfs, SidecarSpelling::Legacy);
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
    if denied {
        let err = probed.expect_err("denied stat must be an error");
        assert!(err.to_string().contains(LEGACY_ENGINE_DIR), "{err}");
    }
}

#[cfg(unix)]
#[test]
fn the_concurrent_walk_reports_the_serial_passs_first_failure() {
    // The rust-review corner: sorted-children DFS visits `a/`'s whole
    // subtree before the sibling `a-b`, even though `a-b` sorts first
    // bytewise ('-' is 0x2D, below '/' 0x2F). A failure in the
    // SUBDIRECTORY `a/z` is therefore the serial pass's first failure,
    // while a plain bytewise minimum over the failing directory paths
    // would pick the sibling `a-b` — the concurrent walk must report
    // the serial one. The failures are FIFOs (refused by the walk's
    // own is_other check, so both platform arms refuse them).
    let dir = tempfile::tempdir().unwrap();
    let az = dir.path().join("a/z");
    let sibling = dir.path().join("a-b");
    std::fs::create_dir_all(&az).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::write(
        dir.path().join("a/ok.md"),
        "---\ntype: Person\ntitle: ok\n---\n",
    )
    .unwrap();
    let mkfifo = |path: &std::path::Path| {
        let mut cmd = std::process::Command::new("mkfifo");
        cmd.arg(path);
        let mut child = cmd.spawn().expect("mkfifo spawns the fixture FIFO");
        child.wait().expect("mkfifo completes");
    };
    mkfifo(&az.join("bad.md"));
    mkfifo(&sibling.join("bad.md"));
    let vfs = NativeVfs::new(dir.path());
    let open = crate::codec::markdown::builtin(None);
    let class = FolderFiles::candidates(&open, &[]);
    let refused = match VaultWalk::new(&vfs, &class).paths() {
        Ok(_) => panic!("the FIFOs must refuse the walk"),
        Err(err) => err.to_string(),
    };
    assert!(
        refused.contains("a/z/bad.md") && !refused.contains("a-b/bad.md"),
        "the DFS-visit order wins over the bytewise one, got {refused}"
    );
}

#[test]
fn a_byte_identical_rewrite_with_a_fresh_mtime_is_not_a_change() {
    // The stat-first guard's mtime is advisory, never a verdict: a
    // rewritten-but-byte-identical file carries a fresh mtime with
    // unchanged content, and "changed" keeps the one content-based
    // definition (length + crc) the re-baseline trigger uses.
    let dir = tempfile::tempdir().unwrap();
    let store = crate::parse_uri_with_options(
        dir.path().to_str().unwrap(),
        None,
        Some(SnapshotCodecKind::Markdown),
    )
    .unwrap();
    crate::checkpoint(&store, &ada_graph(), None).unwrap();
    // Rewrite Ada with identical bytes, then force a distinct mtime —
    // a plain rewrite can land inside the filesystem's timestamp
    // granularity.
    let ada = dir.path().join("Person/Ada.md");
    let bytes = std::fs::read(&ada).unwrap();
    std::fs::write(&ada, &bytes).unwrap();
    let file = std::fs::File::options().write(true).open(&ada).unwrap();
    file.set_times(
        std::fs::FileTimes::new().set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(9_999),
        ),
    )
    .unwrap();
    assert!(
        drift_since_checkpoint(&store, &FolderFiles::of_store(&store))
            .unwrap()
            .is_empty(),
        "a fresh mtime over identical bytes is not a change"
    );
    // A real content change still is.
    std::fs::write(&ada, b"changed").unwrap();
    let drift = drift_since_checkpoint(&store, &FolderFiles::of_store(&store)).unwrap();
    assert_eq!(drift.modified.paths, ["Person/Ada.md"]);
    assert!(drift.added.is_empty() && drift.deleted.is_empty());
}

/// The pre-lease host-path probe never follows or blocks on a sidecar
/// that is not a regular file: a symlink to `/dev/zero` (an unbounded
/// read) and a FIFO (an open that blocks for a writer) both classify
/// as not-regular without a byte read — and the open refuses the store.
#[cfg(unix)]
#[test]
fn the_host_path_probe_refuses_a_sidecar_that_is_not_a_regular_file() {
    refuses_a_planted_sidecar("symlink to /dev/zero", |path| {
        std::os::unix::fs::symlink("/dev/zero", path).unwrap()
    });
    refuses_a_planted_sidecar("FIFO", |path| {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo spawns the fixture FIFO");
        assert!(status.success());
    });
}

/// Plant `what` as the adopted sidecar of a fresh directory and pin
/// the probe's not-regular verdict and the open's refusal.
#[cfg(unix)]
fn refuses_a_planted_sidecar(what: &str, plant: impl Fn(&std::path::Path)) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(ENGINE_DIR)).unwrap();
    plant(&dir.path().join(MANIFEST));
    let probed = probe_manifest_at(dir.path(), SidecarSpelling::Adopted).unwrap();
    assert!(
        matches!(
            probed,
            ManifestProbe::Unparseable(manifest::Unparseable::NotRegular)
        ),
        "{what}: {probed:?}"
    );
    let opened = crate::parse_uri_with_options(dir.path().to_str().unwrap(), None, None)
        .and_then(|target| crate::open_store::<Graph>(&target).map(|_| ()));
    assert!(opened.is_err(), "{what}: the store must not open");
}

/// Every key the sidecar manifest records itself is a host key — named,
/// flattened (the codec identity, the catalog) or skipped when absent —
/// and the markdown codec's own state keys are not.
#[test]
fn the_host_keys_are_the_manifests_own() {
    for key in [
        "codec",
        "codec_name",
        "codec_version",
        "checkpoint_lsn",
        "commit_ts",
        "value_encoding",
        "next_node_id",
        "next_rel_id",
        "indexes",
        "constraints",
        "graph_type",
        "theater",
        "read_only",
        "ontology",
        "guards_store_files",
        "exclude",
        "files",
        "node_ids",
        "rel_ids",
    ] {
        assert!(SidecarManifest::is_host_key(key), "{key} is a host key");
    }
    for key in ["learned", "bodies", "embeddings", "anything_else"] {
        assert!(!SidecarManifest::is_host_key(key), "{key} is the codec's");
    }
}

/// A markdown sidecar's identity is derived on read (ADR-0877): one
/// that also names the codec `markdown` — at any version — reads as the
/// markdown vault's, one naming another codec beside `codec: markdown`
/// refuses, and the markdown identity writes back as `codec: markdown`
/// alone.
#[test]
fn a_markdown_sidecar_reads_with_its_codec_name_absent_or_markdown() {
    let read = |bytes: &str| serde_json::from_str::<SidecarManifest>(bytes).map(|m| m.codec);
    for bytes in [
        r#"{"codec":"markdown"}"#,
        r#"{"codec":"markdown","codec_name":"markdown"}"#,
        r#"{"codec":"markdown","codec_name":"markdown","codec_version":"9.9.9"}"#,
        r#"{"codec":"markdown","codec_version":"9.9.9"}"#,
    ] {
        assert_eq!(read(bytes).unwrap(), SidecarCodec::Markdown, "{bytes}");
    }
    assert!(read(r#"{"codec":"markdown","codec_name":"lines"}"#).is_err());
    let written = serde_json::to_value(SidecarManifest::bootstrap(SidecarCodec::Markdown)).unwrap();
    assert_eq!(written["codec"], "markdown");
    assert!(written.get("codec_name").is_none(), "{written}");
    assert!(written.get("codec_version").is_none(), "{written}");
}

/// A folder sidecar's `codec_name` passes the one codec-name check: a
/// name a store could never declare refuses the read.
#[test]
fn a_folder_sidecar_naming_an_invalid_codec_name_refuses() {
    let read = |name: &str| {
        let bytes =
            serde_json::json!({"codec": "folder", "codec_name": name, "codec_version": "1"});
        serde_json::from_value::<SidecarManifest>(bytes).map(|m| m.codec)
    };
    assert!(read("lines").is_ok());
    for name in ["", "../lines", "li nes", "li\u{1b}nes", &"x".repeat(65)] {
        assert!(read(name).is_err(), "{name:?}");
    }
}

/// The identity a codec's declaration records: the codec named
/// `markdown` — the built-in or any other — as the markdown vault's,
/// every other with its name and version.
#[test]
fn the_sidecar_identity_derives_from_the_codec_name() {
    assert_eq!(
        SidecarCodec::of(crate::codec::markdown::builtin(None).codec().info()),
        SidecarCodec::Markdown
    );
    assert_eq!(
        SidecarCodec::of(&CodecInfo::new("markdown", "0.0.1")),
        SidecarCodec::Markdown
    );
    assert_eq!(
        SidecarCodec::of(&CodecInfo::new("lines", "1.2.3")),
        SidecarCodec::Folder(manifest::FolderIdentity {
            name: "lines".to_string(),
            version: "1.2.3".to_string(),
        })
    );
}

/// A folder codec whose state carries `decoded` after a decode and
/// `encoded` after an encode, over no files.
#[derive(Debug)]
struct Stateful {
    info: CodecInfo,
    decoded: &'static str,
    encoded: &'static str,
}

impl Stateful {
    fn new(decoded: &'static str, encoded: &'static str) -> Self {
        Self {
            info: CodecInfo {
                refusal_point: RefusalPoint::Checkpoint,
                ..CodecInfo::new("stateful", "1.0.0")
            },
            decoded,
            encoded,
        }
    }
}

fn state_of(key: &str) -> CodecState {
    CodecState(serde_json::Map::from_iter([(
        key.to_string(),
        serde_json::json!(1),
    )]))
}

impl FolderCodec for Stateful {
    fn info(&self) -> &CodecInfo {
        &self.info
    }
    fn select(
        &self,
        _paths: &[String],
        _ontology: Option<&CodecOntology>,
    ) -> std::result::Result<Vec<String>, FolderCodecError> {
        Ok(Vec::new())
    }
    fn decode(&self, _input: DecodeInput<'_>) -> std::result::Result<Decoded, FolderCodecError> {
        Ok(Decoded {
            graph: CodecGraph::default(),
            state: state_of(self.decoded),
        })
    }
    fn encode(&self, _input: EncodeInput<'_>) -> std::result::Result<Encoded, FolderCodecError> {
        Ok(Encoded {
            patch: FolderPatch::default(),
            state: state_of(self.encoded),
        })
    }
    fn check(
        &self,
        _paths: &[String],
        _files: &[FolderFile],
        _delta: &GraphDelta,
        _ontology: Option<&CodecOntology>,
    ) -> std::result::Result<CheckAnswer, FolderCodecError> {
        Ok(CheckAnswer::Admit)
    }
}

fn stateful_store(vfs: &Arc<dyn crate::Vfs>, codec: Stateful) -> StoreTarget {
    StoreTarget::from_vfs_with_codec_opening(
        Arc::clone(vfs),
        SnapshotCodecKind::Folder,
        crate::OpenMode::OpenOrCreate,
        Some(crate::CodecOpenConfig::Folder(FolderOpen::new(Arc::new(
            codec,
        )))),
    )
    .unwrap()
}

/// A codec answer whose state names a host key is refused where the
/// codec answers — the decode at the open, the encode at the checkpoint
/// — naming the codec and the key, before any sidecar is written; a
/// state of the codec's own keys publishes and reopens.
#[test]
fn a_codec_state_naming_a_host_key_is_refused_at_the_answer() {
    let refused = |outcome: relate_core::Result<()>| match outcome {
        Ok(()) => panic!("a colliding state must be refused"),
        Err(err) => err.to_string(),
    };
    let vfs: Arc<dyn crate::Vfs> = Arc::new(crate::MemoryVfs::new());
    let target = stateful_store(&vfs, Stateful::new("files", "learned"));
    let err = refused(crate::open_store::<Graph>(&target).map(|_| ()));
    assert!(
        err.contains("folder codec 'stateful'") && err.contains("names 'files'"),
        "{err}"
    );
    assert!(!vfs.exists(MANIFEST).unwrap(), "nothing was published");

    let target = stateful_store(&vfs, Stateful::new("learned", "checkpoint_lsn"));
    let (graph, _wal) = crate::open_store::<Graph>(&target).unwrap();
    let published = crate::vfs::read_to_vec(&*vfs, MANIFEST).unwrap();
    let err = refused(crate::checkpoint(&target, &graph, None).map(|_| ()));
    assert!(err.contains("names 'checkpoint_lsn'"), "{err}");
    assert_eq!(
        crate::vfs::read_to_vec(&*vfs, MANIFEST).unwrap(),
        published,
        "the sidecar is the open's, untouched"
    );

    let target = stateful_store(&vfs, Stateful::new("learned", "learned"));
    let (graph, _wal) = crate::open_store::<Graph>(&target).unwrap();
    crate::checkpoint(&target, &graph, None).unwrap();
    crate::open_store::<Graph>(&target).unwrap();
}

/// A VFS whose opened handles report a length the backend never holds
/// (`u64::MAX`), reading through to the real bytes underneath.
struct LyingHandles(crate::MemoryVfs);

struct LyingHandle(Box<dyn crate::VfsFile>);

impl crate::VfsFile for LyingHandle {
    fn write_all(&mut self, buf: &[u8]) -> relate_core::Result<()> {
        self.0.write_all(buf)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> relate_core::Result<()> {
        self.0.read_exact(buf)
    }
    fn seek(&mut self, pos: std::io::SeekFrom) -> relate_core::Result<u64> {
        self.0.seek(pos)
    }
    fn sync_all(&mut self) -> relate_core::Result<()> {
        self.0.sync_all()
    }
    fn set_len(&mut self, len: u64) -> relate_core::Result<()> {
        self.0.set_len(len)
    }
    fn len(&self) -> relate_core::Result<u64> {
        Ok(u64::MAX)
    }
}

impl crate::Vfs for LyingHandles {
    fn durable(&self) -> bool {
        false
    }
    fn create_dir_all(&self, path: &str) -> relate_core::Result<()> {
        self.0.create_dir_all(path)
    }
    fn list_dir(&self, path: &str) -> relate_core::Result<Vec<String>> {
        self.0.list_dir(path)
    }
    fn exists(&self, path: &str) -> relate_core::Result<bool> {
        self.0.exists(path)
    }
    fn metadata(&self, path: &str) -> relate_core::Result<crate::VfsMeta> {
        self.0.metadata(path)
    }
    fn open(
        &self,
        path: &str,
        opts: crate::VfsOpen,
    ) -> relate_core::Result<Box<dyn crate::VfsFile>> {
        Ok(Box::new(LyingHandle(self.0.open(path, opts)?)))
    }
    fn remove_file(&self, path: &str) -> relate_core::Result<()> {
        self.0.remove_file(path)
    }
    fn remove_dir_all(&self, path: &str) -> relate_core::Result<()> {
        self.0.remove_dir_all(path)
    }
    fn rename(&self, from: &str, to: &str) -> relate_core::Result<()> {
        self.0.rename(from, to)
    }
}

/// The VFS probe never sizes its buffer by what an opened handle
/// reports: a handle claiming `u64::MAX` bytes over a small sidecar
/// fails the probe on the short read — never an allocation of the
/// claimed length.
#[test]
fn the_vfs_probe_never_allocates_a_handles_reported_length() {
    let vfs = LyingHandles(crate::MemoryVfs::new());
    crate::atomic_write(&vfs.0, MANIFEST, br#"{"codec":"markdown"}"#).unwrap();
    let err = probe_sidecar(&vfs, SidecarSpelling::Adopted)
        .expect_err("the short read past the real bytes fails the probe");
    assert!(err.to_string().contains(ENGINE_DIR), "{err}");
}

mod census;
mod drift;
mod journal_apply;
mod spy;
