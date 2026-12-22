//! `corpus verify` and `corpus all-off` (ADR-0995 decision 3), run inside a
//! materialized tree. A port verifies only if the witness fails with the bug
//! on and passes with it off, and the reach and trigger canaries fire in the
//! off run. The vacuous-predicate rate (a predicate true in more than 5% of
//! an all-off suite) needs per-test records and arrives with the monthly
//! lane's nextest runner; `all-off` reports the raw canary counts meanwhile.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::manifest::{Manifest, PredicateKind};
use super::predicate;

/// One `cargo test` run: whether it exited zero, and the summed counts of
/// its `test result:` lines.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TestRun {
    pub(crate) success: bool,
    pub(crate) passed: u64,
    pub(crate) failed: u64,
}

/// Sum the `N passed` / `N failed` counts of every `test result:` line.
pub(crate) fn parse_results(output: &str) -> (u64, u64) {
    let count = |line: &str, word: &str| -> u64 {
        line.split(';')
            .find(|part| part.trim_end().ends_with(word))
            .and_then(|part| {
                part.split_whitespace()
                    .rev()
                    .nth(1)
                    .and_then(|n| n.parse().ok())
            })
            .unwrap_or(0)
    };
    output
        .lines()
        .filter(|l| l.contains("test result:"))
        .fold((0, 0), |(p, f), l| {
            (p + count(l, "passed"), f + count(l, "failed"))
        })
}

/// The last lines of a build's stderr, for an error message.
fn tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

/// Run `cargo test -p <package> [-- filter]` in `tree` under `budget`; a run
/// that outlives it is killed and is an error, never a pass.
pub(crate) fn cargo_test(
    tree: &Path,
    package: &str,
    filter: Option<&str>,
    env: &[(&str, &str)],
    budget: Duration,
) -> Result<TestRun, String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(tree)
        .args(["test", "-p", package])
        // A materialized tree builds into its own target directory: cargo
        // hashes path crates relative to the workspace root, so two trees
        // with the same layout (main and the corpus tree) would otherwise
        // share and reuse each other's artifacts.
        .env("CARGO_TARGET_DIR", tree.join("target"))
        .env_remove("RELATE_CORPUS_BUG")
        .env_remove("RELATE_CORPUS_OUT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(filter) = filter {
        cmd.args(["--", filter]);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("cargo test: {e}"))?;
    // Drain both pipes while the child runs: a suite that writes more than a
    // pipe buffer would otherwise block on a full pipe until the budget kills it.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if started.elapsed() > budget => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "cargo test -p {package}: over the {budget:?} budget, killed"
                ));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let out = std::process::Output {
        status,
        stdout: stdout.join().map_err(|_| "stdout reader panicked")?,
        stderr: stderr.join().map_err(|_| "stderr reader panicked")?,
    };
    let (passed, failed) = parse_results(&String::from_utf8_lossy(&out.stdout));
    if !status.success() && failed == 0 {
        return Err(format!(
            "cargo test -p {package}: {status} with no failed test (a build error?):\n{}",
            tail(&out.stderr)
        ));
    }
    Ok(TestRun {
        success: status.success(),
        passed,
        failed,
    })
}

/// The static checks of a bug's patch: every trigger names the bug, carries
/// a side-effect-free condition, and the switch is consulted.
pub(crate) fn lint_patch(manifest: &Manifest, patch: &str) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let on = format!("corpus_on!(\"{}\")", manifest.id);
    if !patch.contains(&on) {
        problems.push(format!("the patch never consults {on}"));
    }
    let triggers = predicate::triggers(patch);
    match (manifest.predicate_kind, triggers.is_empty()) {
        (PredicateKind::ReachOnly, _) => {
            if !patch.contains(&format!("corpus_reach!(\"{}\")", manifest.id)) {
                problems.push("a reach-only bug needs corpus_reach!".into());
            }
        }
        (_, true) => problems.push("no corpus_trigger! in the patch".into()),
        _ => {}
    }
    for (id, condition) in &triggers {
        if *id != manifest.id {
            problems.push(format!(
                "corpus_trigger! names `{id}`, not `{}`",
                manifest.id
            ));
        }
        for effect in predicate::side_effects(condition)? {
            problems.push(format!("predicate `{condition}` has {effect}"));
        }
    }
    Ok(problems)
}

/// Verify one bug in `tree`; `out` is the canary directory. The returned
/// list is empty when the port verifies.
pub(crate) fn verify(
    tree: &Path,
    manifest: &Manifest,
    out: &Path,
    budget: Duration,
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let out_str = out.to_str().ok_or("non-UTF-8 canary directory")?;
    for witness in &manifest.witness {
        let (package, filter) = witness.split_once("::").expect("manifest validated");
        let on = cargo_test(
            tree,
            package,
            Some(filter),
            &[("RELATE_CORPUS_BUG", &manifest.id)],
            budget,
        )?;
        if on.failed == 0 {
            problems.push(format!(
                "{witness}: does not fail with the bug on ({} passed)",
                on.passed
            ));
        }
        let off = cargo_test(
            tree,
            package,
            Some(filter),
            &[("RELATE_CORPUS_OUT", out_str)],
            budget,
        )?;
        if !off.success || off.passed == 0 {
            problems.push(format!(
                "{witness}: does not pass with the bug off ({} passed, {} failed)",
                off.passed, off.failed
            ));
        }
    }
    let fired = |kind: &str| out.join(format!("{}.{kind}", manifest.id)).is_file();
    if !fired("reach") {
        problems.push("the reach canary did not fire inside the witness".into());
    }
    if manifest.predicate_kind != PredicateKind::ReachOnly && !fired("trigger") {
        problems.push("the trigger predicate did not fire inside the witness".into());
    }
    Ok(problems)
}

/// Run the scoped crate suites with every switch off and canaries on.
pub(crate) fn all_off(
    tree: &Path,
    packages: &[String],
    out: &Path,
    budget: Duration,
) -> Result<Vec<(String, TestRun)>, String> {
    let out_str = out.to_str().ok_or("non-UTF-8 canary directory")?;
    packages
        .iter()
        .map(|p| {
            cargo_test(tree, p, None, &[("RELATE_CORPUS_OUT", out_str)], budget)
                .map(|run| (p.clone(), run))
        })
        .collect()
}

/// `(reach lines, trigger lines)` recorded for `id` in `out`.
pub(crate) fn canary_counts(out: &Path, id: &str) -> (usize, usize) {
    let lines = |kind: &str| {
        std::fs::read_to_string(out.join(format!("{id}.{kind}"))).map_or(0, |t| t.lines().count())
    };
    (lines("reach"), lines("trigger"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_lines_are_summed_across_binaries() {
        let out = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.00s\n\
                   test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(parse_results(out), (4, 2));
        assert_eq!(parse_results("no results here"), (0, 0));
    }
}
