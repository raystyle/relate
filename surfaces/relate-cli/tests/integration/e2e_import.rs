//! `relate import` end-to-end (ADR-0724), the `docs/api/cli/examples/import.md`
//! walkthrough: build a store from CSV, reopen it through the CLI, and the
//! conflict, `--check` and failure-envelope contracts. Compiled with the
//! `import` feature (`full` and `agent`).
#[cfg(feature = "import")]
use crate::support;
#[cfg(feature = "import")]
use support::{run_cli_in_home, tempdir};

#[cfg(feature = "import")]
fn fixture(dir: &std::path::Path) -> (String, String) {
    let people = dir.join("people.csv");
    let knows = dir.join("knows.csv");
    std::fs::write(&people, "id:ID(Person),name,age:int\n1,Ada,36\n2,Bob,41\n").unwrap();
    std::fs::write(&knows, ":START_ID(Person),:END_ID(Person)\n1,2\n").unwrap();
    (
        format!("Person={}", people.display()),
        format!("KNOWS={}", knows.display()),
    )
}

#[cfg(feature = "import")]
#[test]
fn import_builds_a_store_the_cli_reopens() {
    let home = tempdir();
    let work = tempdir();
    let (nodes, rels) = fixture(work.path());
    let db = work.path().join("store");
    let db = db.to_str().unwrap();

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "import",
            "-d",
            db,
            "--nodes",
            &nodes,
            "--relationships",
            &rels,
            "--json",
        ],
        home.path(),
    );
    assert!(status.success(), "import failed: {stderr}");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON report");
    assert_eq!(report["nodes"], 2);
    assert_eq!(report["relationships"], 1);
    assert_eq!(report["indexes"][0], ":Person(id)");
    assert_eq!(report["rejected"]["total"], 0);

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "-d",
            db,
            "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name",
        ],
        home.path(),
    );
    assert!(status.success(), "query failed: {stderr}");
    assert!(
        stdout.contains("Ada") && stdout.contains("Bob"),
        "got: {stdout}"
    );
}

#[cfg(feature = "import")]
#[test]
fn graph_type_declares_the_model_and_the_store_enforces_it() {
    let home = tempdir();
    let work = tempdir();
    let (nodes, rels) = fixture(work.path());
    let db = work.path().join("typed");
    let db = db.to_str().unwrap();

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "import",
            "-d",
            db,
            "--nodes",
            &nodes,
            "--relationships",
            &rels,
            "--graph-type",
            "--json",
        ],
        home.path(),
    );
    assert!(status.success(), "import failed: {stderr}");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON report");
    let spec = report["graph_type"].as_str().expect("the installed type");
    assert!(spec.contains("`id` :: INTEGER NOT NULL IS KEY"), "{spec}");
    assert_eq!(
        report["indexes"].as_array().unwrap().len(),
        0,
        "the key's index stands in"
    );

    let (status, stdout, stderr) =
        run_cli_in_home(&["-d", db, "SHOW CURRENT GRAPH TYPE"], home.path());
    assert!(status.success(), "{stderr}");
    assert!(stdout.contains("KNOWS"), "got: {stdout}");
    for refused in [
        "CREATE (:Person {id: 1})",
        "CREATE (:Person {id: 3, age: 'x'})",
    ] {
        let (status, ..) = run_cli_in_home(&["-d", db, refused], home.path());
        assert!(!status.success(), "{refused} must be refused");
    }
}

#[cfg(feature = "import")]
#[test]
fn an_existing_target_exits_5_and_check_writes_nothing() {
    let home = tempdir();
    let work = tempdir();
    let (nodes, _) = fixture(work.path());
    let db = work.path().join("store");
    let db = db.to_str().unwrap();

    let (status, stdout, _) = run_cli_in_home(
        &["import", "-d", db, "--nodes", &nodes, "--check", "--json"],
        home.path(),
    );
    assert!(status.success());
    assert!(stdout.contains("\"check\":true"), "got: {stdout}");
    assert!(
        !std::path::Path::new(db).exists(),
        "--check must not create the store"
    );

    let (status, ..) = run_cli_in_home(
        &["import", "-d", db, "--nodes", &nodes, "--json"],
        home.path(),
    );
    assert!(status.success());
    let (status, stdout, _) = run_cli_in_home(
        &["import", "-d", db, "--nodes", &nodes, "--json"],
        home.path(),
    );
    assert_eq!(status.code(), Some(5));
    assert!(stdout.contains("\"code\":\"conflict\""), "got: {stdout}");
}

#[cfg(feature = "import")]
#[test]
fn a_bad_row_exits_6_with_file_and_line() {
    let home = tempdir();
    let work = tempdir();
    let bad = work.path().join("bad.csv");
    std::fs::write(&bad, "id:ID(P),age:int\n1,30\n2,not-a-number\n").unwrap();
    let db = work.path().join("store");
    let (status, stdout, _) = run_cli_in_home(
        &[
            "import",
            "-d",
            db.to_str().unwrap(),
            "--nodes",
            &format!("P={}", bad.display()),
            "--json",
        ],
        home.path(),
    );
    assert_eq!(status.code(), Some(6));
    assert!(
        stdout.contains("\"code\":\"validation_error\""),
        "got: {stdout}"
    );
    assert!(stdout.contains("bad.csv:3"), "got: {stdout}");
    assert!(!db.exists(), "a failed import leaves no store");
}

#[cfg(feature = "import")]
#[test]
fn an_agent_run_caps_the_listed_rejected_rows_at_100_by_default() {
    let home = tempdir();
    let work = tempdir();
    let big = work.path().join("big.csv");
    let mut body = String::from("id:ID(P),age:int\n");
    for i in 0..150 {
        body.push_str(&format!("{i},x\n"));
    }
    std::fs::write(&big, body).unwrap();
    let db = work.path().join("store");
    let tag = format!("P={}", big.display());
    let args = [
        "import",
        "-d",
        db.to_str().unwrap(),
        "--nodes",
        &tag,
        "--on-error",
        "skip",
        "--json",
    ];
    let envs = [("RELATE_AGENT_MODE", "1")];
    let (status, stdout, stderr) = support::run_cli(
        support::CliRunOptions::new(&args)
            .in_home(home.path())
            .with_envs(&envs),
    );
    assert!(status.success(), "{stderr}");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON report");
    assert_eq!(report["rejected"]["total"], 150);
    assert_eq!(report["rejected"]["rows"].as_array().unwrap().len(), 100);
    assert_eq!(report["rejected"]["truncated"], true);
}

#[cfg(feature = "import")]
#[test]
fn a_malformed_agent_mode_env_exits_2() {
    let home = tempdir();
    let work = tempdir();
    let (nodes, _) = fixture(work.path());
    let db = work.path().join("store");
    let args = ["import", "-d", db.to_str().unwrap(), "--nodes", &nodes];
    let envs = [("RELATE_AGENT_MODE", "maybe")];
    let (status, _, stderr) = support::run_cli(
        support::CliRunOptions::new(&args)
            .in_home(home.path())
            .with_envs(&envs),
    );
    assert_eq!(status.code(), Some(2));
    assert!(stderr.contains("invalid RELATE_AGENT_MODE"), "{stderr}");
    assert!(!db.exists());
}

#[cfg(feature = "import")]
#[test]
fn a_missing_path_exits_2_with_one_envelope_and_no_stderr_line() {
    let home = tempdir();
    let work = tempdir();
    let db = work.path().join("store");
    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "import",
            "-d",
            db.to_str().unwrap(),
            "--nodes",
            "P=/no/such/file.csv",
            "--json",
        ],
        home.path(),
    );
    assert_eq!(status.code(), Some(2));
    assert!(stdout.contains("\"code\":\"usage_error\""), "got: {stdout}");
    assert!(
        stderr.trim().is_empty(),
        "machine mode prints the envelope only: {stderr}"
    );
}

#[cfg(feature = "import")]
#[test]
fn a_malformed_mapping_exits_2_or_6() {
    let home = tempdir();
    let work = tempdir();
    let db = work.path().join("store");
    let db = db.to_str().unwrap();
    let csv = work.path().join("p.csv");
    std::fs::write(&csv, "id:ID(P)\n1\n").unwrap();
    let run_import = |nodes: &str| {
        run_cli_in_home(
            &["import", "-d", db, "--nodes", nodes, "--json"],
            home.path(),
        )
    };

    // an unclosed inline mapping is an argument error: the usage message, exit 2
    let (status, _, stderr) = run_import("P={pid:ID(P)=id,p.parquet");
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("closing '}'"), "{stderr}");

    // an inline mapping over a CSV data file is rejected input
    let (status, stdout, _) = run_import(&format!("P={{pid:ID(P)=id}},{}", csv.display()));
    assert_eq!(status.code(), Some(6), "{stdout}");
    assert!(stdout.contains("Parquet files only"), "{stdout}");

    // a mapping file with a third row is rejected before any data file is read
    let map = work.path().join("m.csv");
    std::fs::write(&map, "pid:ID(P)\nid\nextra\n").unwrap();
    let (status, stdout, _) = run_import(&format!("P={},nodata.parquet", map.display()));
    assert_eq!(status.code(), Some(6), "{stdout}");
    assert!(stdout.contains("exactly two rows"), "{stdout}");
    assert!(!std::path::Path::new(db).exists());
}

#[cfg(feature = "import")]
#[test]
fn a_pre_verb_access_flag_is_refused_on_import_not_dropped() {
    let home = tempdir();
    let work = tempdir();
    let (nodes, _) = fixture(work.path());
    let db = work.path().join("store");
    let (status, _, stderr) = run_cli_in_home(
        &[
            "--read-only",
            "import",
            "-d",
            db.to_str().unwrap(),
            "--nodes",
            &nodes,
        ],
        home.path(),
    );
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(!db.exists(), "a refused import must not build a store");
}
