//! A folder store that names its codec in `relate.yaml` (`folder.codec`):
//! no flag opens it with the installed codec, under the store's pin; a
//! named codec no installed package declares keeps the exit-2 refusal, and
//! a broken extension of another kind never blocks the open.

#![cfg(feature = "extensions")]

use crate::support;

use relate_test_support::fs_snapshot::snapshot_tree;
use support::codecs::{installed_xdg, read, relate, run_ok, write};
use support::extensions::{extensions_dir, xdg_root};
use support::{run_cli, tempdir, CliRunOptions as Opts};

const LINES: &str = "version: 1\nfolder:\n  codec: lines\n";

#[test]
fn a_declared_codec_opens_the_folder_with_no_flag() {
    let xdg = installed_xdg();
    let dir = tempdir();
    write(dir.path(), "relate.yaml", LINES);
    write(dir.path(), "a.txt", "alpha\n");
    run_ok(
        xdg,
        dir.path(),
        &["MATCH (l:Line) SET l.text = 'ALPHA' RETURN l.text AS text"],
    );
    assert_eq!(read(dir.path(), "a.txt"), "ALPHA\n");
    assert_eq!(
        run_ok(xdg, dir.path(), &["MATCH (l:Line) RETURN l.text AS text"]),
        serde_json::json!([{"text": "ALPHA"}])
    );
}

#[test]
fn a_declared_codec_that_is_not_installed_is_a_usage_refusal() {
    let (_bare, bare_xdg) = xdg_root();
    let dir = tempdir();
    write(dir.path(), "relate.yaml", LINES);
    let (status, _, stderr) = relate(&bare_xdg, dir.path(), &["RETURN 1"]);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("names folder codec 'lines' in its relate.yaml")
            && stderr.contains("no installed codec"),
        "{stderr}"
    );
}

#[test]
fn a_pin_the_installed_codec_misses_refuses_the_open() {
    let xdg = installed_xdg();
    for pin in [
        "{name: lines, version: ^9}",
        "{name: lines, sha256: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'}",
    ] {
        let dir = tempdir();
        write(
            dir.path(),
            "relate.yaml",
            &format!("version: 1\nfolder:\n  codec: {pin}\n"),
        );
        write(dir.path(), "a.txt", "alpha\n");
        let (status, _, stderr) = relate(xdg, dir.path(), &["RETURN 1"]);
        assert_eq!(status.code(), Some(1), "{pin}: {stderr}");
        assert!(
            stderr.contains("folder codec 'lines' does not match the store's pin"),
            "{pin}: {stderr}"
        );
        assert!(
            !dir.path().join(".relate").exists(),
            "{pin}: nothing written"
        );
    }
}

#[test]
fn a_requested_builtin_format_never_bypasses_the_declared_codec() {
    let xdg = installed_xdg();
    let dir = tempdir();
    write(dir.path(), "relate.yaml", LINES);
    write(dir.path(), "a.txt", "alpha\n");
    let before = snapshot_tree(dir.path());
    let (status, _, stderr) = relate(
        xdg,
        dir.path(),
        &["--snapshot-format", "markdown", "CREATE (:Note)"],
    );
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("the store names folder codec 'lines', but the open uses codec 'markdown'"),
        "{stderr}"
    );
    assert_eq!(snapshot_tree(dir.path()), before);
}

#[test]
fn a_builtin_format_the_environment_requests_never_bypasses_the_declared_codec() {
    let xdg = installed_xdg();
    let dir = tempdir();
    write(dir.path(), "relate.yaml", LINES);
    write(dir.path(), "a.txt", "alpha\n");
    let before = snapshot_tree(dir.path());
    for format in ["markdown", "json"] {
        let (status, _, stderr) = run_cli(
            Opts::new(&["-d", relate_test_support::uri(dir.path()), "CREATE (:Note)"])
                .with_envs(&[("XDG_CONFIG_HOME", xdg), ("RELATE_SNAPSHOT_FORMAT", format)]),
        );
        assert_eq!(status.code(), Some(1), "{format}: {stderr}");
        assert!(
            stderr.contains(&format!(
                "the store names folder codec 'lines', but the open uses codec '{format}'"
            )),
            "{format}: {stderr}"
        );
        assert_eq!(snapshot_tree(dir.path()), before, "{format}");
    }
}

#[test]
fn a_broken_extension_of_another_kind_never_blocks_the_open() {
    let (_root, xdg) = xdg_root();
    let installed = extensions_dir(std::path::Path::new(installed_xdg())).join("lines-codec");
    let extensions = extensions_dir(std::path::Path::new(&xdg));
    let package = extensions.join("lines-codec");
    std::fs::create_dir_all(&package).unwrap();
    for entry in std::fs::read_dir(&installed).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), package.join(entry.file_name())).unwrap();
    }
    std::fs::create_dir_all(extensions.join("broken")).unwrap();
    std::fs::write(extensions.join("broken").join("extension.json"), "{").unwrap();

    let dir = tempdir();
    write(dir.path(), "relate.yaml", LINES);
    write(dir.path(), "a.txt", "alpha\n");
    assert_eq!(
        run_ok(&xdg, dir.path(), &["MATCH (l:Line) RETURN l.text AS text"]),
        serde_json::json!([{"text": "alpha"}])
    );
}
