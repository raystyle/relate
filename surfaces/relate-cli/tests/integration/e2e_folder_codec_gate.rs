//! The folder commit gate and the committed ontology end to end (ADR-0837,
//! ADR-0863), through the test-only `lines` codec child: an edit the codec
//! cannot write back is refused at commit with nothing reaching the WAL or
//! the folder, a file it cannot read refuses the open, and the store's
//! committed ontology is found through the `relate.yaml` locator or the
//! fixed root spellings, one source only.

#![cfg(feature = "extensions")]

use std::path::Path;

use serde_json::json;

use crate::support;
use support::codecs::{installed_xdg, read, relate, run_ok, wal_bytes, write};
use support::tempdir;

const TEXT: &str = "alpha\nbeta\n";

/// A `lines` store over one `a.txt`, opened once with the format flag.
fn lines_store() -> tempfile::TempDir {
    let dir = tempdir();
    write(dir.path(), "a.txt", TEXT);
    assert_eq!(
        run_ok(
            installed_xdg(),
            dir.path(),
            &[
                "--snapshot-format",
                "lines",
                "MATCH (l:Line) RETURN count(l) AS lines"
            ]
        ),
        json!([{"lines": 2}])
    );
    dir
}

#[test]
fn an_edit_the_codec_cannot_write_back_is_refused_at_commit_and_the_store_reopens() {
    let xdg = installed_xdg();
    let store = lines_store();
    let db = store.path();
    let before = wal_bytes(db);

    for (statement, reason) in [
        (
            "MATCH (l:Line {text: 'beta'}) SET l:Other",
            "a node must be exactly :File or :Line",
        ),
        (
            "MATCH (l:Line {text: 'beta'}) SET l.owner = 'ops'",
            "a :Line carries only 'text', not 'owner'",
        ),
        (
            "MATCH (f:File) CREATE (f)-[:LINKS_TO]->(f)",
            "only :HAS_LINE relationships, not :LINKS_TO",
        ),
    ] {
        let (status, stdout, stderr) = relate(xdg, db, &[statement]);
        assert_eq!(status.code(), Some(6), "{statement}: {stdout}{stderr}");
        let out = format!("{stdout}{stderr}");
        assert!(
            out.contains("folder codec 'lines': unsupported") && out.contains(reason),
            "{out}"
        );
        assert_eq!(
            wal_bytes(db),
            before,
            "{statement}: nothing reached the WAL"
        );
        assert_eq!(read(db, "a.txt"), TEXT, "{statement}: no file changed");
    }

    // The store reopens as it was, and a write the codec can express lands.
    assert_eq!(
        run_ok(
            xdg,
            db,
            &["MATCH (l:Line) RETURN l.text AS text, labels(l) AS labels ORDER BY text"]
        ),
        json!([
            {"text": "alpha", "labels": ["Line"]},
            {"text": "beta", "labels": ["Line"]}
        ])
    );
    run_ok(
        xdg,
        db,
        &["MATCH (l:Line {text: 'beta'}) SET l.text = 'BETA'"],
    );
    assert_eq!(read(db, "a.txt"), "alpha\nBETA\n");
}

#[test]
fn a_statement_the_codec_refuses_commits_none_of_its_edits() {
    let xdg = installed_xdg();
    let store = lines_store();
    let db = store.path();
    let before = wal_bytes(db);
    let (status, stdout, stderr) = relate(
        xdg,
        db,
        &["MATCH (a:Line {text: 'alpha'}) SET a.text = 'ALPHA' \
           WITH count(*) AS edited \
           MATCH (b:Line {text: 'beta'}) SET b.extra = 1"],
    );
    assert_eq!(status.code(), Some(6), "{stdout}{stderr}");
    assert!(
        format!("{stdout}{stderr}").contains("folder codec 'lines': unsupported"),
        "{stdout}{stderr}"
    );
    assert_eq!(wal_bytes(db), before);
    assert_eq!(
        read(db, "a.txt"),
        TEXT,
        "the statement's first edit is gone too"
    );
}

/// The gate judges what the commits since the last checkpoint wrote: a
/// file path two statements of one session each take is refused at the
/// second, and a path the folder already holds is found by reading only
/// that file.
#[test]
fn a_path_taken_twice_across_statements_or_from_the_folder_is_refused() {
    let xdg = installed_xdg();
    let store = lines_store();
    let db = store.path();
    for (statement, path) in [
        (
            "CREATE (:File {path: 'x.txt'}); CREATE (:File {path: 'x.txt'})",
            "x.txt",
        ),
        ("CREATE (:File {path: 'a.txt'})", "a.txt"),
    ] {
        let (status, stdout, stderr) = relate(xdg, db, &[statement]);
        assert_eq!(status.code(), Some(6), "{statement}: {stdout}{stderr}");
        let out = format!("{stdout}{stderr}");
        assert!(
            out.contains("folder codec 'lines': unsupported")
                && out.contains(&format!("two :File nodes share path '{path}'")),
            "{out}"
        );
    }
    assert_eq!(read(db, "x.txt"), "", "the first statement landed");
    assert_eq!(read(db, "a.txt"), TEXT);
}

fn refused_open(db: &Path, needles: &[&str]) {
    let (status, stdout, stderr) = relate(
        installed_xdg(),
        db,
        &[
            "--snapshot-format",
            "lines",
            "MATCH (n) RETURN count(n) AS n",
        ],
    );
    assert_eq!(status.code(), Some(1), "{stdout}{stderr}");
    let out = format!("{stdout}{stderr}");
    for needle in needles {
        assert!(out.contains(needle), "{needle}: {out}");
    }
}

#[test]
fn a_file_the_codec_cannot_read_refuses_the_open_and_stays_untouched() {
    let dir = tempdir();
    let bytes = [b'o', b'k', b'\n', 0xff, 0xfe, b'\n'];
    std::fs::write(dir.path().join("bad.txt"), bytes).unwrap();
    refused_open(
        dir.path(),
        &["folder codec 'lines': malformed", "bad.txt: not UTF-8 text"],
    );
    assert_eq!(std::fs::read(dir.path().join("bad.txt")).unwrap(), bytes);
}

/// A committed ontology for the `lines` graph; `text` is the `:Line`
/// text's declared type.
fn ontology(text: &str) -> String {
    format!(
        r#"schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: lines
version: "1"
nodes:
  file:
    label: File
    properties:
      path: {{ type: STRING }}
  line:
    label: Line
    properties:
      text: {{ type: {text} }}
relationships:
  has_line:
    type: HAS_LINE
    from: {{ node: file }}
    to: {{ node: line }}
    properties:
      order: {{ type: INTEGER }}
"#
    )
}

#[test]
fn a_relate_yaml_ontology_locator_names_the_committed_ontology() {
    let xdg = installed_xdg();
    let dir = tempdir();
    let db = dir.path();
    write(db, "a.txt", TEXT);
    write(db, "schema/model.yaml", &ontology("STRING"));
    write(
        db,
        "relate.yaml",
        "version: 1\nfolder:\n  ontology: schema/model.yaml\n",
    );

    run_ok(
        xdg,
        db,
        &[
            "--snapshot-format",
            "lines",
            "MATCH (l:Line {text: 'beta'}) SET l.text = 'BETA'",
        ],
    );
    assert_eq!(read(db, "a.txt"), "alpha\nBETA\n");
    assert_eq!(read(db, "schema/model.yaml"), ontology("STRING"));
    assert_eq!(
        run_ok(
            xdg,
            db,
            &["MATCH (n) RETURN labels(n)[0] AS label, count(*) AS n ORDER BY label"]
        ),
        json!([{"label": "File", "n": 1}, {"label": "Line", "n": 2}])
    );

    // The located document is the store's graph type: files that break it
    // refuse the open.
    let fresh = tempdir();
    let db = fresh.path();
    write(db, "a.txt", TEXT);
    write(db, "schema/model.yaml", &ontology("INTEGER"));
    write(
        db,
        "relate.yaml",
        "version: 1\nfolder:\n  ontology: schema/model.yaml\n",
    );
    refused_open(db, &["violates the store's graph type", "INTEGER"]);
}

#[test]
fn a_missing_or_ambiguous_ontology_source_refuses_the_open() {
    let ontology = ontology("STRING");
    let cases = [
        RefusedSource {
            files: &[(
                "relate.yaml",
                "version: 1\nfolder:\n  ontology: schema/model.yaml\n",
            )],
            needles: &["the ontology locator names 'schema/model.yaml', which does not exist"],
            sidecar_free: false,
        },
        RefusedSource {
            files: &[("ontology.yaml", &ontology), ("ontology.json", "{}")],
            needles: &[
                "the store's committed ontology has more than one source",
                "ontology.yaml",
                "ontology.json",
            ],
            sidecar_free: false,
        },
        RefusedSource {
            files: &[
                ("one.yaml", &ontology),
                ("two.yaml", &ontology),
                (
                    "relate.yaml",
                    "version: 1\nfolder:\n  ontology: one.yaml\nmarkdown:\n  ontology: two.yaml\n",
                ),
            ],
            needles: &["its markdown.ontology alias names"],
            sidecar_free: true,
        },
    ];
    for case in cases {
        let dir = tempdir();
        let db = dir.path();
        write(db, "a.txt", TEXT);
        for (path, text) in case.files {
            write(db, path, text);
        }
        refused_open(db, case.needles);
        if case.sidecar_free {
            assert!(
                !db.join(".relate").exists(),
                "a refused open leaves no sidecar: {:?}",
                case.needles
            );
        }
    }
}

/// One refused ontology-source case: the files written beside `a.txt`,
/// the refusal's needles, and whether the refused open is pinned to leave
/// no sidecar (the alias refusal comes before the sidecar is written).
struct RefusedSource<'a> {
    files: &'a [(&'a str, &'a str)],
    needles: &'a [&'a str],
    sidecar_free: bool,
}
