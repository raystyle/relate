//! Folder codec extensions end to end (ADR-0834): the test-only `lines`
//! codec child (`testing/relate-codec-fixture`) built and installed with
//! `extension install --from` (the commit-time gate and the committed
//! ontology live in `e2e_folder_codec_gate`), a folder of its files
//! opened with `--snapshot-format lines`, edited, checkpointed, and
//! reopened by the format the store's sidecar records.

#![cfg(feature = "extensions")]

use serde_json::Value;

use crate::support;

use support::codecs::{installed_xdg, lines_source, read, relate, run_ok, write};
use support::extensions::run_in_xdg;
use support::{run_cli, tempdir, CliRunOptions as Opts};

#[test]
fn a_text_folder_round_trips_line_edits_and_reopens_by_its_sidecar() {
    let xdg = installed_xdg();
    let dir = tempdir();
    write(dir.path(), "a.txt", "alpha\nbeta\n");

    let set = run_ok(
        xdg,
        dir.path(),
        &[
            "--snapshot-format",
            "lines",
            "MATCH (:File {path: 'a.txt'})-[:HAS_LINE {order: 2}]->(l:Line) \
             SET l.text = 'BETA' RETURN l.text AS text",
        ],
    );
    assert_eq!(set, serde_json::json!([{"text": "BETA"}]));
    assert_eq!(read(dir.path(), "a.txt"), "alpha\nBETA\n");

    // No flag: the sidecar's recorded codec reopens the folder.
    run_ok(
        xdg,
        dir.path(),
        &["MATCH (:File)-[:HAS_LINE {order: 1}]->(l:Line) DETACH DELETE l"],
    );
    run_ok(
        xdg,
        dir.path(),
        &["MATCH (f:File {path: 'a.txt'}) \
           CREATE (f)-[:HAS_LINE {order: 3}]->(:Line {text: 'gamma'})"],
    );
    assert_eq!(read(dir.path(), "a.txt"), "\nBETA\ngamma\n");

    let lines = run_ok(
        xdg,
        dir.path(),
        &[
            "MATCH (:File)-[r:HAS_LINE]->(l:Line) RETURN r.order AS order, l.text AS text \
           ORDER BY order",
        ],
    );
    assert_eq!(
        lines,
        serde_json::json!([{"order": 2, "text": "BETA"}, {"order": 3, "text": "gamma"}])
    );
    assert_eq!(
        read(dir.path(), "a.txt"),
        "\nBETA\ngamma\n",
        "a read writes nothing"
    );

    let (_bare, bare_xdg) = support::extensions::xdg_root();
    let (status, _, stderr) = relate(&bare_xdg, dir.path(), &["RETURN 1"]);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("written by codec 'lines'") && stderr.contains("no installed codec"),
        "{stderr}"
    );
}

#[test]
fn a_checkpoint_writes_only_the_file_that_changed() {
    let xdg = installed_xdg();
    let dir = tempdir();
    // Blank lines and no final newline: bytes the codec would not render,
    // so an untouched file is provably left alone, not re-rendered.
    let untouched = dir.path().join("b.txt");
    let untouched_text = "one\n\n\ntwo";
    write(dir.path(), "a.txt", "alpha\n");
    write(dir.path(), "b.txt", untouched_text);
    let untouched_mtime = std::fs::metadata(&untouched).unwrap().modified().unwrap();

    run_ok(
        xdg,
        dir.path(),
        &[
            "--snapshot-format",
            "lines",
            "MATCH (:File {path: 'a.txt'})-[:HAS_LINE]->(l:Line) SET l.text = 'ALPHA'",
        ],
    );
    assert_eq!(read(dir.path(), "a.txt"), "ALPHA\n");
    assert_eq!(read(dir.path(), "b.txt"), untouched_text);
    assert_eq!(
        std::fs::metadata(&untouched).unwrap().modified().unwrap(),
        untouched_mtime,
        "an unchanged file is never rewritten"
    );

    assert_eq!(
        run_ok(
            xdg,
            dir.path(),
            &["MATCH (f:File) RETURN f.path AS path ORDER BY path"],
        ),
        serde_json::json!([{"path": "a.txt"}, {"path": "b.txt"}])
    );
}

/// An explicit built-in `--snapshot-format` on a folder store is that
/// codec's request, never a fall-through to the codec the sidecar records:
/// the open refuses with the engine's codec mismatch, as it does for a
/// built-in naming the wrong codec of a markdown store — and no folder
/// codec rides beside it.
#[test]
fn an_explicit_builtin_format_on_a_folder_store_is_the_codec_mismatch() {
    let xdg = installed_xdg();
    let dir = tempdir();
    write(dir.path(), "a.txt", "alpha\n");
    run_ok(
        xdg,
        dir.path(),
        &[
            "--snapshot-format",
            "lines",
            "MATCH (l:Line) RETURN count(l) AS n",
        ],
    );
    for builtin in ["json", "markdown"] {
        let (status, _, stderr) =
            relate(xdg, dir.path(), &["--snapshot-format", builtin, "RETURN 1"]);
        assert_eq!(status.code(), Some(1), "{builtin}: {stderr}");
        assert!(
            stderr.contains(&format!(
                "snapshot codec mismatch: directory is folder, requested {builtin}"
            )),
            "{builtin}: {stderr}"
        );
    }
    assert_eq!(read(dir.path(), "a.txt"), "alpha\n");
}

#[test]
fn an_unknown_format_names_the_installed_codecs() {
    let xdg = installed_xdg();
    let dir = tempdir();
    let (status, _, stderr) = relate(xdg, dir.path(), &["--snapshot-format", "toml", "RETURN 1"]);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("unknown snapshot format 'toml'")
            && stderr.contains("an installed codec format: lines, structured)"),
        "{stderr}"
    );
}

/// A codec format beside `--load` is refused before anything loads, and
/// the registry is read first: a misspelt built-in is an unknown format,
/// not a codec that cannot load.
#[test]
fn a_codec_format_beside_load_is_refused_after_the_registry_lookup() {
    let xdg = installed_xdg();
    let dir = tempdir();
    let source = dir.path().join("missing.rl");
    let source = source.to_str().unwrap();
    let load = |format: &str| {
        run_in_xdg(
            &["--load", source, "--snapshot-format", format, "RETURN 1"],
            xdg,
        )
    };
    let (status, _, stderr) = load("lines");
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains(
            "--snapshot-format lines names a codec extension; --load cannot create a folder store"
        ),
        "{stderr}"
    );
    let (status, _, stderr) = load("jsno");
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("unknown snapshot format 'jsno'"),
        "{stderr}"
    );
}

#[test]
fn list_shows_codecs_and_run_does_not_mount_them() {
    let xdg = installed_xdg();
    let (status, stdout, stderr) = run_in_xdg(&["extension", "list"], xdg);
    assert!(status.success(), "{stderr}");
    assert!(
        stdout.contains("lines-codec 0.1.0") && stdout.contains("storage-codec-structured 0.1.0"),
        "{stdout}"
    );

    let (status, _, stderr) = run_in_xdg(&["run", "lines-codec"], xdg);
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("no installed action 'lines-codec'"),
        "{stderr}"
    );
}

#[test]
fn check_runs_the_codec_handshake_and_install_refuses_a_second_codec_for_a_format() {
    let xdg = installed_xdg();
    let root = tempdir();
    let source = lines_source(root.path());
    let (status, stdout, stderr) =
        run_cli(Opts::new(&["extension", "check", source.to_str().unwrap()]));
    assert!(status.success(), "{stdout}{stderr}");
    assert!(
        stdout.contains("initialize: ok (relate-codec/1, format lines, files txt)"),
        "{stdout}"
    );

    let manifest = source.join("extension.json");
    let mut renamed: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    renamed["name"] = Value::String("other-lines".to_string());
    std::fs::write(&manifest, renamed.to_string()).unwrap();
    let (status, _, stderr) = run_in_xdg(
        &[
            "extension",
            "install",
            "other-lines",
            "--from",
            source.to_str().unwrap(),
        ],
        xdg,
    );
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(
            "codec format 'lines' collides with the already-installed extension (package \
             'lines-codec')"
        ),
        "{stderr}"
    );
}
