//! `cargo xtask check-guards`: every repository guard, one table, one verb.
//!
//! Each guard is already a subcommand with its own help, exit table and
//! tests. This module owns the roster and the runner: [`GUARDS`] names every
//! guard once, with what it checks and what it needs from the checkout (files only, git, or history), and `check-guards` runs each row as a child of this same binary
//! (the guard's own code path, byte for byte, so nothing is reimplemented
//! or weakened). A failing guard never stops the run; the summary lists every
//! guard's outcome and the exit status is the worst of them.

use std::io::Write;
use std::process::{Command, ExitCode};

use crate::{ratchet, usage_error, Outcome};

/// One repository guard: its subcommand, what it checks, what it needs.
pub(crate) struct Guard {
    /// The `cargo xtask` subcommand, and the name `--only` takes.
    pub(crate) name: &'static str,
    /// One line: what the guard checks.
    pub(crate) checks: &'static str,
    /// What the guard reads beyond the files themselves.
    pub(crate) needs: Needs,
    /// What to do when it fails: why it is a rule, how to fix it, and who
    /// to ask when the fix is not the author's call. Printed under the
    /// summary for every failed guard (a failure must say what to do, not
    /// only what it found).
    pub(crate) fix: Fix,
}

/// A failed guard's remediation block.
pub(crate) struct Fix {
    /// The rule behind the guard: an ADR number.
    pub(crate) rule: &'static str,
    /// How to make the guard pass.
    pub(crate) how: &'static str,
    /// Where the change is not the author's to make; `None` for a guard
    /// with no escalation path, and for the advisory ones that cannot fail.
    pub(crate) escalate: Option<&'static str>,
}

/// What a guard needs from the checkout it runs in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Needs {
    /// Only the files: runs in a plain tree export.
    Tree,
    /// A git work tree (`git ls-files`), no history.
    Git,
    /// The merge base and the commits between `--base` and `HEAD` (a
    /// full-depth checkout); the guard is passed `--base`.
    History,
}

impl Needs {
    fn label(self) -> &'static str {
        match self {
            Needs::Tree => "tree only",
            Needs::Git => "needs git",
            Needs::History => "needs history",
        }
    }
}

/// Every guard the Lint stage runs, in run order. A guard that is advisory
/// by its own contract (`gate-change`, `dup`) is a row like any other: it
/// reports and exits 0, so it cannot fail the run, and no row is special-cased.
pub(crate) const GUARDS: &[Guard] = &[
    Guard {
        name: "check-boundaries",
        checks: "dependency edges (ADR-0103 R1-R5, R7-R9), executor Vec<Row>, fixture copy, wasm package, publish closure",
        needs: Needs::Tree,
        fix: Fix {
            rule: "ADR-0103",
            how: "Move the dependency or the code to the layer the message names (engine crates never depend on surfaces, extensions or testing; a heavy new dependency in `relate/*` needs its own ADR); do not add an exception to the check.",
            escalate: Some("a layering exception or a new heavy engine dependency is an architecture decision: write the ADR first and ask the human driver."),
        },
    },
    Guard {
        name: "shape",
        checks: "code shape: file-length ratchet, double public path (ADR-0958)",
        needs: Needs::History,
        fix: Fix {
            rule: "ADR-0958",
            how: "Split the file that crossed 1000 lines, or remove the second public path (`pub mod` plus a re-export of its items); a file already over the limit may only shrink.",
            escalate: Some("never add an allowlist entry to pass; an entry for a file you did not grow is escalated to the human driver."),
        },
    },
    Guard {
        name: "check-unsafe",
        checks: "unsafe-code policy: forbid(unsafe_code) on unsafe-free crates, workspace lint seam",
        needs: Needs::Tree,
        fix: Fix {
            rule: "ADR-0959",
            how: "Remove the `unsafe`, or add `#![forbid(unsafe_code)]` to the crate the message names; unsafe is allowed only in the crates the policy lists.",
            escalate: Some("new unsafe in a crate the policy forbids it in needs an ADR and the human driver."),
        },
    },
    Guard {
        name: "check-invariants",
        checks: "switchable-invariant use rules (ADR-0983)",
        needs: Needs::Git,
        fix: Fix {
            rule: "ADR-0983",
            how: "Use the switchable-invariant macros the way the message says (checked sites carry a proof marker; never switch off a security, capacity or limit check).",
            escalate: Some("a check that must stay on in release builds is not switchable: ask the human driver."),
        },
    },
    Guard {
        name: "gate-change",
        checks: "gate-weakening lines in the diff (advisory, never fails)",
        needs: Needs::History,
        fix: Fix {
            rule: "ADR-0977",
            how: "Advisory only: it lists lines that weaken a gate. Read each line; keep the gate or justify the change in the PR body.",
            escalate: None,
        },
    },
    Guard {
        name: "dup",
        checks: "clones the change introduced (advisory, never fails, ADR-0965)",
        needs: Needs::History,
        fix: Fix {
            rule: "ADR-0965",
            how: "Advisory only: it lists clones the change introduced. Reuse the existing helper or state the reason for the copy in the PR body.",
            escalate: None,
        },
    },
    Guard {
        name: "check-vocabulary",
        checks: "benchmark vocabulary never appears as a literal in engine code (allowlist only shrinks)",
        needs: Needs::Tree,
        fix: Fix {
            rule: "ADR-1010",
            how: "Remove the benchmark literal (dataset, query-id or benchmark name) from engine code; engine behaviour must not be keyed on a benchmark. The allowlist only shrinks.",
            escalate: Some("never add an allowlist entry to pass; an entry that needs an ADR goes to the human driver."),
        },
    },
    Guard {
        name: "lint-baseline",
        checks: "lint-waiver gate: the #[expect] count only shrinks (ADR-0963)",
        needs: Needs::History,
        fix: Fix {
            rule: "ADR-0963",
            how: "Remove the `#[expect]` you added by fixing the lint, or delete one elsewhere; the per-crate waiver counts only shrink.",
            escalate: Some("never raise the baseline to pass; a lint that cannot be fixed is escalated to the human driver."),
        },
    },
];

/// Commands that are not guards, each with the reason: the drift test
/// requires every command to be a row of [`GUARDS`] or to be listed here.
#[cfg(test)]
const NOT_GUARDS: &[(&str, &str)] = &[
    (
        "check-guards",
        "this verb: it runs the guards, it is not one",
    ),
    (
        "check-package",
        "packages the facade and builds it (release dry run), not a repository guard",
    ),
    (
        "corpus",
        "bug-corpus tooling (ADR-0995): lint is checked by its own tests; materialize and verify build a throwaway tree and run suites, a monthly lane, not a tree guard",
    ),
];

pub(crate) const CHECK_GUARDS_HELP: &str = "\
Run every repository guard from one table, none stopping the others.

Usage: cargo xtask check-guards [OPTIONS]

Options:
  --only NAME      Run only this guard (repeatable); names come from --list
  --list           Print each guard, what it needs (tree only, git, history), what it checks
  --base REF       The ref the history guards compare with (default origin/main)
  --tree-only      Run only the guards that need nothing but the files (a tree
                   export has no git); the summary lists what was skipped
  -h, --help       Print help

Each guard prints under its own header (a `::group::` fold on GitHub Actions)
and the run ends with a summary of PASS or FAIL per guard.

Exit status:
  0  every guard that ran passed
  1  at least one guard reported findings
  2  usage error, or at least one guard could not run
";

struct Options {
    only: Vec<String>,
    list: bool,
    base: String,
    tree_only: bool,
}

fn parse(args: &[String]) -> Result<Options, ExitCode> {
    let mut options = Options {
        only: Vec::new(),
        list: false,
        base: ratchet::DEFAULT_BASE.to_string(),
        tree_only: false,
    };
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{CHECK_GUARDS_HELP}");
                return Err(ExitCode::SUCCESS);
            }
            "--list" => options.list = true,
            "--tree-only" => options.tree_only = true,
            "--only" => match rest.next() {
                Some(name) => options.only.push(name.clone()),
                None => return Err(usage_error("--only needs a guard name")),
            },
            "--base" => match rest.next() {
                Some(base) => options.base = base.clone(),
                None => return Err(usage_error("--base needs a ref")),
            },
            other => return Err(usage_error(&format!("unexpected argument '{other}'"))),
        }
    }
    for name in &options.only {
        if !GUARDS.iter().any(|g| g.name == name) {
            return Err(usage_error(&format!("unknown guard '{name}' (see --list)")));
        }
    }
    if options.tree_only {
        if let Some(guard) = GUARDS
            .iter()
            .find(|g| g.needs != Needs::Tree && options.only.iter().any(|n| n == g.name))
        {
            return Err(usage_error(&format!(
                "--only {} cannot run with --tree-only: it needs {}",
                guard.name,
                guard.needs.label()
            )));
        }
    }
    Ok(options)
}

/// How one guard ended, in the one vocabulary the binary uses.
enum Ran {
    Exit(Outcome),
    Spawn(String),
    Skipped,
}

fn run_guard(guard: &Guard, base: &str) -> Ran {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return Ran::Spawn(format!("cannot locate the xtask binary: {e}")),
    };
    let mut command = Command::new(exe);
    command.arg(guard.name);
    if guard.needs == Needs::History {
        command.args(["--base", base]);
    }
    match command.status() {
        Ok(status) => Ran::Exit(match status.code() {
            Some(0) => Outcome::Clean,
            Some(1) => Outcome::Findings,
            _ => Outcome::Error,
        }),
        Err(e) => Ran::Spawn(format!("{}: {e}", guard.name)),
    }
}

fn announce(name: &str, github: bool) {
    if github {
        println!("::group::{name}");
    } else {
        println!("==== {name} ====");
    }
    let _ = std::io::stdout().flush();
}

fn close_group(github: bool) {
    if github {
        println!("::endgroup::");
    }
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let options = match parse(args) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if options.list {
        for guard in GUARDS {
            println!(
                "{:<18} {:<14} {}",
                guard.name,
                guard.needs.label(),
                guard.checks
            );
        }
        return ExitCode::SUCCESS;
    }
    let github = std::env::var_os("GITHUB_ACTIONS").is_some();
    let selected = |g: &&Guard| options.only.is_empty() || options.only.iter().any(|n| n == g.name);
    let mut summary: Vec<(&Guard, Ran)> = Vec::new();
    for guard in GUARDS.iter().filter(selected) {
        if options.tree_only && guard.needs != Needs::Tree {
            summary.push((guard, Ran::Skipped));
            continue;
        }
        announce(guard.name, github);
        let ran = run_guard(guard, &options.base);
        if let Ran::Spawn(message) = &ran {
            eprintln!("error: {message}");
        }
        close_group(github);
        summary.push((guard, ran));
    }
    println!("==== check-guards summary ====");
    let mut worst = Outcome::Clean;
    for (guard, ran) in &summary {
        let (label, outcome) = match ran {
            Ran::Exit(Outcome::Clean) => ("PASS", Outcome::Clean),
            Ran::Exit(Outcome::Findings) => ("FAIL", Outcome::Findings),
            Ran::Exit(Outcome::Error) => ("FAIL (could not run)", Outcome::Error),
            Ran::Spawn(_) => ("FAIL (could not start)", Outcome::Error),
            Ran::Skipped => ("SKIP (needs a git checkout)", Outcome::Clean),
        };
        println!("{label:<24} {}", guard.name);
        worst = worst.max(outcome);
    }
    for (guard, ran) in &summary {
        if matches!(
            ran,
            Ran::Exit(Outcome::Findings | Outcome::Error) | Ran::Spawn(_)
        ) {
            print!("{}", remediation(guard));
        }
    }
    worst.exit_code()
}

/// The block printed under the summary for a failed guard: the rule behind
/// it, how to fix it, and where to escalate when the fix is not the author's.
pub(crate) fn remediation(guard: &Guard) -> String {
    let mut text = format!(
        "\n---- {name} failed ----\nWhy it is a rule: {rule} (docs/adr).\nHow to fix: {how}\n",
        name = guard.name,
        rule = guard.fix.rule,
        how = guard.fix.how
    );
    match guard.fix.escalate {
        Some(path) => text.push_str(&format!("Escalate when: {path}\n")),
        None => text.push_str("Escalation: none; fix the finding.\n"),
    }
    text.push_str("All gates: docs/testing/verification-gates.md\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commands `cargo xtask --help` lists, read from the one help text.
    fn listed_commands() -> Vec<String> {
        let mut commands = Vec::new();
        let mut in_commands = false;
        for line in crate::HELP.lines() {
            if line == "Commands:" {
                in_commands = true;
            } else if in_commands {
                match line
                    .strip_prefix("  ")
                    .and_then(|l| l.split_whitespace().next())
                {
                    Some(name) => commands.push(name.to_string()),
                    None => break,
                }
            }
        }
        commands
    }

    #[test]
    fn every_command_is_a_guard_row_or_a_stated_exception() {
        let commands = listed_commands();
        assert!(
            commands.len() >= GUARDS.len(),
            "help parse found {commands:?}"
        );
        for command in &commands {
            let guard = GUARDS.iter().any(|g| g.name == command);
            let exempt = NOT_GUARDS.iter().any(|(name, _)| name == command);
            assert!(
                guard || exempt,
                "`{command}` is neither a row of guards::GUARDS nor listed in NOT_GUARDS with a reason"
            );
        }
    }

    #[test]
    fn every_guard_row_is_a_listed_command_and_named_once() {
        let commands = listed_commands();
        for (i, guard) in GUARDS.iter().enumerate() {
            assert!(
                commands.iter().any(|c| c == guard.name),
                "guard `{}` is not a command in `cargo xtask --help`",
                guard.name
            );
            assert!(
                GUARDS[i + 1..].iter().all(|g| g.name != guard.name),
                "guard `{}` appears twice",
                guard.name
            );
        }
    }

    /// Every file that can invoke a guard: the Sonic stages and the
    /// workflows and actions under `.github`.
    fn ci_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files = vec![root.join(".sonic/ci.yml")];
        for dir in [".github/workflows", ".github/actions"] {
            crate::walk_files(&root.join(dir), &mut |path, _| {
                if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
                    files.push(path.to_path_buf());
                }
                Ok(())
            })
            .expect("walk the CI files");
        }
        files
    }

    #[test]
    fn ci_runs_the_guards_through_the_one_verb() {
        let root = crate::workspace_root();
        let mut sonic_runs_verb = false;
        for file in ci_files(&root) {
            let text = std::fs::read_to_string(&file).expect("read a CI file");
            for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
                if file.ends_with(".sonic/ci.yml") && line.contains("cargo xtask check-guards") {
                    sonic_runs_verb = true;
                }
                for guard in GUARDS {
                    let direct = format!("cargo xtask {}", guard.name);
                    let runs_alone = line.match_indices(&direct).any(|(at, _)| {
                        line[at + direct.len()..]
                            .chars()
                            .next()
                            .is_none_or(|c| !(c.is_alphanumeric() || c == '-'))
                    });
                    assert!(
                        !runs_alone,
                        "{} runs `{}` on its own: {line}; it belongs to check-guards only",
                        file.display(),
                        guard.name
                    );
                }
            }
        }
        assert!(
            sonic_runs_verb,
            ".sonic/ci.yml's lint stage must run `cargo xtask check-guards` (a comment does not count)"
        );
    }

    #[test]
    fn every_guard_names_its_rule_and_a_fix_in_its_failure_text() {
        for guard in GUARDS {
            let text = remediation(guard);
            assert!(text.contains(guard.name), "{text}");
            assert!(
                guard.fix.rule.starts_with("ADR-"),
                "`{}` cites no ADR",
                guard.name
            );
            assert!(
                text.contains(guard.fix.rule) && text.contains("How to fix: "),
                "{text}"
            );
            assert!(
                guard.fix.how.len() > 20,
                "`{}` has no real fix text",
                guard.name
            );
            assert!(text.contains("Escalat"), "{text}");
        }
    }

    #[test]
    fn a_guard_that_can_fail_with_a_hard_rule_names_an_escalation_or_says_none() {
        let shape = GUARDS
            .iter()
            .find(|g| g.name == "shape")
            .expect("shape row");
        assert!(remediation(shape).contains("Escalate when: "));
        let dup = GUARDS.iter().find(|g| g.name == "dup").expect("dup row");
        assert!(remediation(dup).contains("Escalation: none"));
    }

    #[test]
    fn unknown_guard_name_and_missing_values_are_usage_errors() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse(&args(&["check-guards", "--only", "nope"])).is_err());
        assert!(parse(&args(&["check-guards", "--only"])).is_err());
        assert!(parse(&args(&["check-guards", "--base"])).is_err());
        assert!(parse(&args(&["check-guards", "--only", "shape", "--tree-only"])).is_err());
        assert!(parse(&args(&[
            "check-guards",
            "--only",
            "check-unsafe",
            "--tree-only"
        ]))
        .is_ok());
    }
}
