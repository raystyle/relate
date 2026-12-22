//! `cargo xtask corpus` (ADR-0995): the tooling of the bug corpus. The
//! corpus itself lives under `testing/bug-corpus/` as reviewed plain files;
//! nothing here compiles corpus code into a product, and the runtime module
//! is written into a throwaway tree only.

#[cfg(test)]
mod fixture_tests;
mod manifest;
mod materialize;
mod predicate;
mod runtime;
mod verify;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

pub(crate) const HELP: &str = "\
Bug-corpus tooling (ADR-0995): re-inject fixed bugs into a never-merged tree.

Usage: cargo xtask corpus <COMMAND> [OPTIONS]

Commands:
  lint                         Check every manifest and predicate; no tree needed
  materialize --main SHA --out DIR
                               Worktree at SHA with the runtime module and every
                               switch bug applied (ladder tiers 1-2); never pushed
  verify ID --tree DIR         Witness fails with the bug on, passes off; canaries fire
  all-off --tree DIR           Scoped suites with every switch off and canaries on

Options:
  --corpus DIR     Corpus directory (default: testing/bug-corpus)
  --budget SECS    Per `cargo test` budget (default: 1800); a run past it is killed
  -h, --help       Print help

Exit status: 0 ok, 1 findings, 2 usage or I/O error.
";

struct Args {
    command: String,
    positional: Option<String>,
    corpus: PathBuf,
    main_sha: Option<String>,
    out: Option<PathBuf>,
    tree: Option<PathBuf>,
    budget: Duration,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut it = args.iter();
    let command = it.next().ok_or("missing command")?.clone();
    let mut parsed = Args {
        command,
        positional: None,
        corpus: crate::workspace_root().join("testing/bug-corpus"),
        main_sha: None,
        out: None,
        tree: None,
        budget: Duration::from_secs(1800),
    };
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        match a.as_str() {
            "--corpus" => parsed.corpus = value("--corpus")?.into(),
            "--main" => parsed.main_sha = Some(value("--main")?),
            "--out" => parsed.out = Some(value("--out")?.into()),
            "--tree" => parsed.tree = Some(value("--tree")?.into()),
            "--budget" => {
                let secs: u64 = value("--budget")?
                    .parse()
                    .map_err(|_| "--budget is whole seconds")?;
                parsed.budget = Duration::from_secs(secs);
            }
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            _ if parsed.positional.is_none() => parsed.positional = Some(a.clone()),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    Ok(parsed)
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") || args.is_empty() {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match parse(args).and_then(execute) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// `Ok(true)` clean, `Ok(false)` findings.
fn execute(args: Args) -> Result<bool, String> {
    // An option a command does not read is a usage error, never ignored.
    let (main, out, tree) = (
        args.main_sha.is_some(),
        args.out.is_some(),
        args.tree.is_some(),
    );
    let unused: &[(&str, bool)] = match args.command.as_str() {
        "lint" => &[("--main", main), ("--out", out), ("--tree", tree)],
        "materialize" => &[("--tree", tree)],
        "verify" | "all-off" => &[("--main", main), ("--out", out)],
        _ => &[],
    };
    if let Some((flag, _)) = unused.iter().find(|(_, given)| *given) {
        return Err(format!(
            "{flag} does not apply to `corpus {}`",
            args.command
        ));
    }
    match args.command.as_str() {
        "lint" => lint(&args),
        "materialize" => {
            let sha = args.main_sha.as_deref().ok_or("--main SHA is required")?;
            let out = args.out.as_deref().ok_or("--out DIR is required")?;
            let results =
                materialize::materialize(&crate::workspace_root(), &args.corpus, sha, out)?;
            let mut clean = true;
            for (id, outcome) in &results {
                println!("{id}: {outcome:?}");
                clean &= !matches!(outcome, materialize::Outcome::Unplaced(_));
            }
            Ok(clean)
        }
        "verify" => {
            let id = args.positional.as_deref().ok_or("verify needs a bug id")?;
            let tree = args.tree.as_deref().ok_or("--tree DIR is required")?;
            let bug = materialize::load_bugs(&args.corpus)?
                .into_iter()
                .find(|b| b.manifest.id == id)
                .ok_or(format!("no bug {id} in {}", args.corpus.display()))?;
            let out = tempfile::tempdir().map_err(|e| e.to_string())?;
            let problems = verify::verify(tree, &bug.manifest, out.path(), args.budget)?;
            for p in &problems {
                eprintln!("{id}: {p}");
            }
            println!(
                "{id}: {}",
                if problems.is_empty() {
                    "verified"
                } else {
                    "NOT verified"
                }
            );
            Ok(problems.is_empty())
        }
        "all-off" => {
            let tree = args.tree.as_deref().ok_or("--tree DIR is required")?;
            let bugs = materialize::load_bugs(&args.corpus)?;
            let mut packages: Vec<String> = bugs
                .iter()
                .flat_map(|b| b.manifest.components.clone())
                .collect();
            packages.sort();
            packages.dedup();
            let out = tempfile::tempdir().map_err(|e| e.to_string())?;
            let mut clean = true;
            for (package, run) in verify::all_off(tree, &packages, out.path(), args.budget)? {
                println!("{package}: {} passed, {} failed", run.passed, run.failed);
                clean &= run.success;
            }
            for bug in &bugs {
                let (reach, trigger) = verify::canary_counts(out.path(), &bug.manifest.id);
                println!("{}: reach {reach}, trigger {trigger}", bug.manifest.id);
            }
            Ok(clean)
        }
        other => Err(format!("unknown corpus command `{other}`")),
    }
}

fn lint(args: &Args) -> Result<bool, String> {
    let bugs = materialize::load_bugs(&args.corpus)?;
    let mut clean = true;
    for bug in &bugs {
        if bug.manifest.kind != manifest::Kind::Switch {
            continue;
        }
        let path = bug.inject_patch();
        let patch =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        for problem in verify::lint_patch(&bug.manifest, &patch)? {
            eprintln!("{}: {problem}", bug.manifest.id);
            clean = false;
        }
    }
    println!(
        "corpus lint: {} bugs, {}",
        bugs.len(),
        if clean { "clean" } else { "findings" }
    );
    Ok(clean)
}
