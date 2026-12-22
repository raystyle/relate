//! The installed codecs as the process's provider, end to end: the `lines`
//! fixture codec (`testing/relate-codec-fixture`) installed under a temp
//! `$XDG_CONFIG_HOME`, and folder stores that name it in `relate.yaml`
//! opened with no codec argument. Its own test binary: the provider and
//! the environment are process-wide.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use relate::folder_codec::CodecResolveError;
use relate::{Database, Error, OpenOptions, Value};
use sha2::Digest;

/// The temp config base holding the installed `lines` codec, and its
/// executable's SHA-256.
static INSTALLED: LazyLock<(tempfile::TempDir, String)> = LazyLock::new(|| {
    let xdg = tempfile::tempdir().unwrap();
    let package = xdg
        .path()
        .join("relate")
        .join("extensions")
        .join("lines-codec");
    std::fs::create_dir_all(&package).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&package, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        package.join("extension.json"),
        include_str!("../../../testing/relate-codec-fixture/package/extension.json"),
    )
    .unwrap();
    let executable = package.join("lines-codec");
    std::fs::copy(built_lines_codec(), &executable).unwrap();
    let broken = xdg.path().join("relate").join("extensions").join("broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("extension.json"), "{").unwrap();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    relate_codec_host::register(|_| None);
    let digest = sha2::Sha256::digest(std::fs::read(&executable).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (xdg, digest)
});

/// The `lines-codec` binary, built through cargo.
fn built_lines_codec() -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = std::process::Command::new(cargo)
        .args([
            "build",
            "--package",
            "relate-codec-fixture",
            "--bin",
            "lines-codec",
            "--message-format=json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "lines-codec"
        })
        .and_then(|message| message["executable"].as_str().map(PathBuf::from))
        .expect("cargo reports the lines-codec executable")
}

fn store(codec: &str) -> tempfile::TempDir {
    LazyLock::force(&INSTALLED);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        format!("version: 1\nfolder:\n  codec: {codec}\n"),
    )
    .unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha\nbeta\n").unwrap();
    dir
}

fn open(dir: &Path) -> relate::Result<Database> {
    Database::open_with(dir.to_str().unwrap(), OpenOptions::default())
}

fn unresolved(dir: &Path) -> CodecResolveError {
    match open(dir).err() {
        Some(Error::CodecUnresolved(error)) => error,
        Some(other) => panic!("another error: {other}"),
        None => panic!("the open succeeded"),
    }
}

#[test]
fn a_store_naming_an_installed_codec_under_its_pin_opens_with_no_codec_argument() {
    let digest = &INSTALLED.1;
    let dir = store(&format!(
        "{{name: lines, version: '^0.1', sha256: '{digest}'}}"
    ));
    let db = open(dir.path()).unwrap();
    let rows = db
        .connect()
        .unwrap()
        .query("MATCH (l:Line) RETURN l.text AS text ORDER BY text")
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![Value::String("alpha".into())],
            vec![Value::String("beta".into())]
        ]
    );
}

#[test]
fn a_digest_the_installed_executable_misses_refuses_the_open() {
    let dir = store(&format!("{{name: lines, sha256: '{}'}}", "a".repeat(64)));
    assert!(
        matches!(unresolved(dir.path()), CodecResolveError::PinMismatch { name, .. } if name == "lines")
    );
}

#[test]
fn a_codec_no_installed_package_declares_is_unavailable() {
    let dir = store("nowhere");
    assert_eq!(
        unresolved(dir.path()),
        CodecResolveError::Unavailable {
            name: "nowhere".to_string()
        }
    );
}

#[test]
fn the_config_dir_is_resolved_once_at_register() {
    let dir = store("lines");
    let elsewhere = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", elsewhere.path());
    let opened = open(dir.path());
    std::env::set_var("XDG_CONFIG_HOME", INSTALLED.0.path());
    opened.expect("the provider keeps the config dir it registered with");
}
