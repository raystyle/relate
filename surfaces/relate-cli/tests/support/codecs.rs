//! The folder codec e2e kit (ADR-0834, ADR-0837, ADR-0863): the test-only
//! `lines` codec child (`testing/relate-codec-fixture`) and the first-party
//! `storage-codec-structured` child built and installed through the real
//! `extension install --from` into one shared `$XDG_CONFIG_HOME`, the
//! `relate` invocation against a folder store, the structured codec's
//! example folders as stores, and the store's WAL bytes — shared by the
//! folder-codec, commit-gate, structured and served-folder suites, so each
//! policy has one copy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::OnceLock;

use relate_test_support::fs_snapshot::{snapshot_tree, EntrySnapshot};
use serde_json::Value;

use super::build::cargo_bin;
use super::extensions::{package_from_built, run_in_xdg, xdg_root};
use super::tempdir;

/// One codec child the kit installs: its package name (its bin's name
/// too), the crate that builds it, and its committed manifest.
struct Codec {
    package: &'static str,
    crate_name: &'static str,
    manifest: &'static str,
}

/// The test-only `lines` codec fixture.
const LINES: Codec = Codec {
    package: "lines-codec",
    crate_name: "relate-codec-fixture",
    manifest: include_str!("../../../../testing/relate-codec-fixture/package/extension.json"),
};

/// The first-party `structured` codec.
const STRUCTURED: Codec = Codec {
    package: "storage-codec-structured",
    crate_name: "relate-storage-codec-structured",
    manifest: include_str!(
        "../../../../extensions/relate-storage-codec-structured/package/extension.json"
    ),
};

/// One isolated `$XDG_CONFIG_HOME` with the `lines` fixture codec and the
/// `structured` codec installed through the real `extension install
/// --from`, shared by the binary.
pub fn installed_xdg() -> &'static str {
    static XDG: OnceLock<(tempfile::TempDir, String)> = OnceLock::new();
    let (_, xdg) = XDG.get_or_init(|| {
        let (home, xdg) = xdg_root();
        for codec in [LINES, STRUCTURED] {
            let source = source_package(home.path(), &codec);
            let (status, stdout, stderr) = run_in_xdg(
                &[
                    "extension",
                    "install",
                    codec.package,
                    "--from",
                    source.to_str().unwrap(),
                ],
                &xdg,
            );
            assert!(
                status.success(),
                "install {}: {stdout}{stderr}",
                codec.package
            );
        }
        (home, xdg)
    });
    xdg
}

/// A `--from` source directory of `codec` under `root`: the committed
/// manifest, its executable patched to the built child's platform file
/// name, and the child.
fn source_package(root: &Path, codec: &Codec) -> PathBuf {
    let built = cargo_bin(codec.crate_name, codec.package);
    let dir = root.join(format!("src-{}", codec.package));
    package_from_built(&dir, codec.manifest, &built);
    dir
}

/// A `--from` source directory of the `lines` fixture codec under `root`.
pub fn lines_source(root: &Path) -> PathBuf {
    source_package(root, &LINES)
}

/// `relate -d <db> --format json <extra>` under `xdg`.
pub fn relate(xdg: &str, db: &Path, extra: &[&str]) -> (ExitStatus, String, String) {
    let mut args = vec!["-d", relate_test_support::uri(db), "--format", "json"];
    args.extend_from_slice(extra);
    run_in_xdg(&args, xdg)
}

/// [`relate`] that must succeed, answering its rows.
pub fn run_ok(xdg: &str, db: &Path, extra: &[&str]) -> Value {
    let (status, stdout, stderr) = relate(xdg, db, extra);
    assert!(status.success(), "{extra:?}: {stdout}{stderr}");
    rows(&stdout)
}

/// The `data` rows of one JSON-format run.
pub fn rows(stdout: &str) -> Value {
    super::json_of(stdout)["data"].clone()
}

/// Write `text` to `path` under `root`, creating its directories.
pub fn write(root: &Path, path: &str, text: &str) {
    relate_test_support::write_file(&root.join(path), text.as_bytes());
}

/// The text of `path` under `root`.
pub fn read(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

/// The folder store's WAL tree, byte for byte.
pub fn wal_bytes(db: &Path) -> BTreeMap<String, EntrySnapshot> {
    snapshot_tree(&db.join(relate::SnapshotCodecKind::Folder.wal_dir()))
}

/// The lines `old` and `new` do not share at either end: the changed
/// middle of each.
pub fn changed_lines<'a>(old: &'a str, new: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        old[prefix..old.len() - suffix].to_vec(),
        new[prefix..new.len() - suffix].to_vec(),
    )
}

/// The file of an example folder holding the statements its `run.sh` runs.
pub const STATEMENTS: &str = "statements.txt";

/// The structured codec's example folder `name`, as committed.
fn example_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../extensions/relate-storage-codec-structured/examples")
        .join(name)
}

/// A fresh store holding example `name`'s files: every file of the folder
/// but its `run.sh`, the set the example's script opens.
pub fn example(name: &str) -> tempfile::TempDir {
    let store = tempdir();
    relate_test_support::copy_dir_all(&example_dir(name), store.path());
    for script in ["run.sh", STATEMENTS] {
        std::fs::remove_file(store.path().join(script)).unwrap();
    }
    store
}

/// The committed text of `path` in example `name`.
pub fn example_text(name: &str, path: &str) -> String {
    read(&example_dir(name), path)
}
