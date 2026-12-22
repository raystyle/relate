//! `cargo xtask gate-change`: an advisory report of the lines a change
//! adds to or removes from the repository's gates.
//!
//! A gate is only as strong as the files that define it: an allowlist that
//! grows, a CI command that disappears, an `|| true` that swallows a
//! failure. This command diffs the gate files against the merge base and
//! lists the weakening lines. It is advisory: findings print (and go to the
//! job summary) and the exit status stays 0; only an unreadable repository
//! is an error (exit 2). Whether a finding blocks, and behind which label,
//! is a policy decision made elsewhere.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::ratchet::{git, DEFAULT_BASE};
use crate::Outcome;

pub(crate) const HELP: &str = "\
Report gate-weakening lines in the diff against the merge base. Advisory.

Usage: cargo xtask gate-change [OPTIONS]

Options:
  --base <REF>  Ref whose merge base the diff is taken against
                (default: origin/main)
  -h, --help    Print help

Reports:
  ratchet lists   lines added to shape-allowlist, row_vec_allowlist,
                  publish_closure, lint-baseline
  CI files        gate commands removed from `.sonic/ci.yml` and the
                  workflows, a changed `needs:` line, failure-swallowing
                  text (`continue-on-error`, `|| true`), an added `-A` lint
                  flag
  Rust sources    an added `#[ignore`, `allow(` or `expect(` attribute
                  (`expect` is reported apart as the sanctioned waiver;
                  `allow` is skipped once `allow_attributes` is denied in
                  the workspace manifest)
  Cargo.toml      a lint level set below deny, or a deny/forbid line removed
  clippy.toml     any changed line (a threshold)
  deny.toml       an added advisory `ignore`, ban `skip`, source or license
                  allow entry
  anywhere        any line naming EXPECTED_FAILURES
When `GITHUB_STEP_SUMMARY` is set the report is appended to it.

Exit status:
  0  report printed, with or without findings
  2  usage error, git could not be read, or the workspace Cargo.toml could not be read
";

/// Files whose added lines grow an exception list.
const LISTS: &[&str] = &[
    "testing/xtask/shape-allowlist.txt",
    "testing/xtask/row_vec_allowlist.txt",
    "testing/xtask/publish_closure.txt",
    "testing/xtask/lint-baseline.txt",
];

/// Files that define what CI runs.
fn is_ci_file(path: &str) -> bool {
    path == ".sonic/ci.yml" || (path.starts_with(".github/workflows/") && path.ends_with(".yml"))
}

/// Substrings that mark a removed workflow line as a command the job ran.
const RUN_MARKERS: &[&str] = &["run:", "cargo ", "python3 ", "bash ", "make ", "scripts/"];

/// Whether a removed line of `path` drops a command CI ran: in the sonic
/// config every removed list entry is a stage command; in a workflow, a
/// removed line that runs something.
fn removes_command(path: &str, line: &str) -> bool {
    let t = line.trim();
    if path == ".sonic/ci.yml" {
        t.starts_with("- ")
    } else {
        RUN_MARKERS.iter().any(|m| t.contains(m))
    }
}

/// Substrings of an added CI line that swallow a failure.
const SWALLOWS: &[&str] = &["continue-on-error", "|| true", "|| :"];

/// Whether an added `deny.toml` line grows an exception list: an advisory
/// `ignore`, a `bans` `skip`/`skip-tree`, a `sources` allow list, a license
/// `allow` or `exceptions` entry. The file has no other table whose entries
/// open with `{` or a quote, and a `--unified=0` diff carries no section
/// context to say more.
fn adds_deny_exception(t: &str) -> bool {
    const KEYS: &[&str] = &[
        "ignore",
        "skip",
        "skip-tree",
        "allow",
        "allow-registry",
        "allow-git",
        "exceptions",
    ];
    if t.starts_with('{') || t.starts_with('"') {
        return true;
    }
    t.split_once('=')
        .is_some_and(|(key, value)| KEYS.contains(&key.trim()) && !value.trim().starts_with("[]"))
}

/// What a Rust attribute does to the lint or test gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiver {
    Ignore,
    Allow,
    /// The sanctioned waiver form (ADR-0963).
    Expect,
}

/// Each waiver with the source token that declares it and its finding text:
/// the one table of the vocabulary.
const WAIVERS: &[(Waiver, &str, &str)] = &[
    (Waiver::Ignore, "ignore", "test ignored"),
    (Waiver::Allow, "allow(", "lint allowed"),
    (Waiver::Expect, "expect(", "new expect (sanctioned waiver)"),
];

impl Waiver {
    fn what(self) -> &'static str {
        WAIVERS
            .iter()
            .find(|(w, ..)| *w == self)
            .map_or("lint or test waived", |(.., what)| what)
    }
}

/// The waiver a trimmed Rust line declares: `#[x`, `#![x`, or `x` inside a
/// `cfg_attr`.
fn waiver(t: &str) -> Option<Waiver> {
    let body = t.strip_prefix("#![").or_else(|| t.strip_prefix("#["))?;
    let in_cfg_attr = body.starts_with("cfg_attr(");
    WAIVERS
        .iter()
        .find(|(_, token, _)| {
            if in_cfg_attr {
                body.contains(token)
            } else {
                body.starts_with(token)
            }
        })
        .map(|(w, ..)| *w)
}

/// A lint level, ordered from weakest to strongest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Allow,
    Warn,
    Deny,
    Forbid,
}

/// The level a manifest line sets (`key = "deny"`, `{ level = "warn", .. }`).
fn level_of(t: &str) -> Option<Level> {
    const LEVELS: &[(&str, Level)] = &[
        ("\"allow\"", Level::Allow),
        ("\"warn\"", Level::Warn),
        ("\"deny\"", Level::Deny),
        ("\"forbid\"", Level::Forbid),
    ];
    if !t.contains('=') {
        return None;
    }
    LEVELS
        .iter()
        .find(|(quoted, _)| t.contains(quoted))
        .map(|(_, level)| *level)
}

/// The lint policy a diff is read against, from the workspace manifest.
#[derive(Debug, Default)]
struct LintPolicy {
    /// Clippy's `allow_attributes` is at deny or forbid, so a bare `allow`
    /// already fails the lint gate and the report would double-count it.
    allow_attributes_rejected: bool,
}

impl LintPolicy {
    fn from_manifest(manifest: &str) -> Self {
        let allow_attributes_rejected = manifest.lines().any(|l| {
            l.split_once('=')
                .is_some_and(|(key, _)| key.trim() == "allow_attributes")
                && level_of(l).is_some_and(|level| level >= Level::Deny)
        });
        Self {
            allow_attributes_rejected,
        }
    }
}

/// Whether an added CI line allows a lint on the command line (`-A name`,
/// `-Aname`).
fn allows_lint_on_command_line(t: &str) -> bool {
    t.split_whitespace().any(|w| w.starts_with("-A"))
}

/// Which kind of gate file a path is, decided once per changed line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileKind {
    RatchetList,
    RustSource,
    CargoManifest,
    ClippyConfig,
    DenyConfig,
    CiConfig,
    Other,
}

fn file_kind(path: &str) -> FileKind {
    if LISTS.contains(&path) {
        FileKind::RatchetList
    } else if path.ends_with(".rs") {
        FileKind::RustSource
    } else if path.ends_with("Cargo.toml") {
        FileKind::CargoManifest
    } else if path.ends_with("clippy.toml") {
        FileKind::ClippyConfig
    } else if path == "deny.toml" {
        FileKind::DenyConfig
    } else if is_ci_file(path) {
        FileKind::CiConfig
    } else {
        FileKind::Other
    }
}

/// Whether a diff line was added or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Added,
    Removed,
}

/// One added or removed line of a diff, with the path it belongs to.
#[derive(Debug, PartialEq, Eq)]
struct ChangedLine {
    path: String,
    change: Change,
    line: String,
}

/// One weakening line in a file.
#[derive(Debug, PartialEq, Eq)]
struct Finding {
    path: String,
    what: &'static str,
    line: String,
}

/// Where the diff reader is in a file's section: its header lines, or its
/// hunks, where a `+`/`-` line is content whatever it starts with.
enum Section {
    Header { old: String, new: String },
    Hunks { path: String },
}

/// The added (`+`) and removed (`-`) lines of a `--unified=0` diff, per
/// file. A deleted file (`+++ /dev/null`) is attributed to its old path,
/// so its lines report as removals under the path they were removed from.
fn changed_lines(diff: &str) -> Vec<ChangedLine> {
    let mut out = Vec::new();
    let mut section = Section::Hunks {
        path: String::new(),
    };
    for raw in diff.lines() {
        if raw.starts_with("diff --git ") {
            section = Section::Header {
                old: String::new(),
                new: String::new(),
            };
            continue;
        }
        match &mut section {
            Section::Header { old, new } => {
                if let Some(p) = raw.strip_prefix("--- ") {
                    *old = p.strip_prefix("a/").unwrap_or(p).to_string();
                } else if let Some(p) = raw.strip_prefix("+++ ") {
                    *new = p.strip_prefix("b/").unwrap_or(p).to_string();
                } else if raw.starts_with("@@") {
                    let path = if new == "/dev/null" {
                        old.clone()
                    } else {
                        new.clone()
                    };
                    section = Section::Hunks { path };
                }
            }
            Section::Hunks { path } => {
                let (change, line) = if let Some(l) = raw.strip_prefix('+') {
                    (Change::Added, l)
                } else if let Some(l) = raw.strip_prefix('-') {
                    (Change::Removed, l)
                } else {
                    continue;
                };
                out.push(ChangedLine {
                    path: path.clone(),
                    change,
                    line: line.to_string(),
                });
            }
        }
    }
    out
}

fn is_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

/// What a CI-file line weakens, if anything.
fn ci_weakening(path: &str, c: &ChangedLine, t: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    match c.change {
        Change::Added => {
            if allows_lint_on_command_line(t) {
                out.push("lint allowed on a command line");
            }
            if SWALLOWS.iter().any(|s| t.contains(s)) {
                out.push("failure swallowed");
            }
        }
        Change::Removed => {
            if removes_command(path, &c.line) {
                out.push("CI command removed");
            }
            if t.starts_with("needs:") {
                out.push("needs list changed");
            }
        }
    }
    out
}

/// What the line weakens in its own kind of file: a line can weaken twice.
fn kind_weakening(c: &ChangedLine, policy: &LintPolicy) -> Vec<&'static str> {
    let t = c.line.trim();
    let kind = file_kind(&c.path);
    // A Rust attribute starts with `#`, so only the other kinds skip comments.
    if kind != FileKind::RustSource && is_comment(&c.line) {
        return Vec::new();
    }
    if kind == FileKind::CiConfig {
        return ci_weakening(&c.path, c, t);
    }
    let one = match (kind, c.change) {
        (FileKind::RatchetList, Change::Added) => Some("entry added to a ratchet list"),
        (FileKind::RustSource, Change::Added) => waiver(t)
            .filter(|w| !(*w == Waiver::Allow && policy.allow_attributes_rejected))
            .map(Waiver::what),
        (FileKind::CargoManifest, Change::Added) => level_of(t)
            .filter(|l| *l < Level::Deny)
            .map(|_| "lint level lowered"),
        (FileKind::CargoManifest, Change::Removed) => level_of(t)
            .filter(|l| *l >= Level::Deny)
            .map(|_| "lint level removed or lowered"),
        (FileKind::ClippyConfig, _) => Some("clippy threshold changed"),
        (FileKind::DenyConfig, Change::Added) => {
            adds_deny_exception(t).then_some("deny.toml exception added")
        }
        _ => None,
    };
    one.into_iter().collect()
}

/// The weakening lines among `changed`.
fn findings(changed: &[ChangedLine], policy: &LintPolicy) -> Vec<Finding> {
    let mut out = Vec::new();
    for c in changed {
        let expected = c
            .line
            .contains("EXPECTED_FAILURES")
            .then_some("EXPECTED_FAILURES touched");
        for what in expected.into_iter().chain(kind_weakening(c, policy)) {
            out.push(Finding {
                path: c.path.clone(),
                what,
                line: c.line.trim().to_string(),
            });
        }
    }
    out
}

fn render(base_ref: &str, found: &[Finding]) -> String {
    if found.is_empty() {
        return format!("gate-change: no gate-weakening line against {base_ref}\n");
    }
    let mut out = format!(
        "gate-change: {} gate-weakening line(s) against {base_ref} (advisory)\n",
        found.len()
    );
    for f in found {
        let _ = writeln!(
            out,
            "- {}: {}: `{}`",
            f.path,
            f.what,
            f.line.replace('`', "'")
        );
    }
    out
}

fn report(root: &Path, base_ref: &str) -> Result<String, String> {
    let merge_base = git(root, &["merge-base", "HEAD", base_ref])
        .map_err(|e| format!("{e} (fetch {base_ref} or pass --base <REF>)"))?;
    let diff = git(
        root,
        &["diff", "--unified=0", "--no-color", merge_base.trim(), "--"],
    )?;
    let manifest =
        fs::read_to_string(root.join("Cargo.toml")).map_err(|e| format!("Cargo.toml: {e}"))?;
    let policy = LintPolicy::from_manifest(&manifest);
    Ok(render(base_ref, &findings(&changed_lines(&diff), &policy)))
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let mut base_ref = DEFAULT_BASE;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Outcome::Clean.exit_code();
            }
            "--base" => match rest.next() {
                Some(r) => base_ref = r.as_str(),
                None => return crate::usage_error("--base needs a ref"),
            },
            other => return crate::usage_error(&format!("unexpected argument '{other}'")),
        }
    }
    match report(&crate::workspace_root(), base_ref) {
        Ok(text) => {
            print!("{text}");
            if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
                let summary = format!("### Gate changes\n\n{text}\n");
                if let Err(e) = fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&path)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, summary.as_bytes()))
                {
                    eprintln!("warning: job summary {}: {e}", Path::new(&path).display());
                }
            }
            Outcome::Clean.exit_code()
        }
        Err(e) => {
            eprintln!("error: {e}");
            Outcome::Error.exit_code()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `--unified=0` diff of `files`, each a path and its `(sign, line)` rows.
    fn diff(files: &[(&str, &[(char, &str)])]) -> String {
        let mut out = String::new();
        for (path, rows) in files {
            let _ = writeln!(
                out,
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@"
            );
            for (sign, line) in *rows {
                let _ = writeln!(out, "{sign}{line}");
            }
        }
        out
    }

    fn whats_under(diff: &str, policy: &LintPolicy) -> Vec<(String, &'static str)> {
        findings(&changed_lines(diff), policy)
            .into_iter()
            .map(|f| (f.path, f.what))
            .collect()
    }

    fn whats(diff: &str) -> Vec<(String, &'static str)> {
        whats_under(diff, &LintPolicy::default())
    }

    fn kinds(diff: &str) -> Vec<&'static str> {
        whats(diff).into_iter().map(|(_, w)| w).collect()
    }

    #[test]
    fn a_growing_list_a_removed_gate_and_a_swallowed_failure_are_reported() {
        let d = diff(&[
            (
                "testing/xtask/shape-allowlist.txt",
                &[
                    ('+', "# a comment"),
                    ('+', "file-length big.rs 1500 -- table"),
                ],
            ),
            (
                ".sonic/ci.yml",
                &[
                    ('-', "      - cargo xtask shape --base origin/main"),
                    ('+', "      - cargo xtask shape --base origin/main || true"),
                    ('-', "      - echo hello"),
                    ('+', "      - echo bye"),
                ],
            ),
        ]);
        assert_eq!(
            whats(&d),
            [
                (
                    "testing/xtask/shape-allowlist.txt".to_string(),
                    "entry added to a ratchet list"
                ),
                (".sonic/ci.yml".to_string(), "CI command removed"),
                (".sonic/ci.yml".to_string(), "failure swallowed"),
                (".sonic/ci.yml".to_string(), "CI command removed"),
            ]
        );
    }

    #[test]
    fn a_shrinking_list_and_comment_edits_are_quiet() {
        let d = diff(&[(
            "testing/xtask/shape-allowlist.txt",
            &[('-', "file-length a.rs 1100"), ('+', "# note")],
        )]);
        assert!(whats(&d).is_empty());
    }

    #[test]
    fn expected_failures_is_reported_anywhere() {
        let d = diff(&[("docs/x.md", &[('+', "EXPECTED_FAILURES += 3")])]);
        assert_eq!(kinds(&d), ["EXPECTED_FAILURES touched"]);
    }

    #[test]
    fn a_removed_line_starting_with_dashes_is_a_line_not_a_header() {
        let d = diff(&[(".github/workflows/x.yml", &[('-', "-- cargo test -p x")])]);
        assert_eq!(kinds(&d), ["CI command removed"]);
    }

    #[test]
    fn a_deleted_file_reports_removals_under_its_old_path() {
        let d = "diff --git a/testing/xtask/shape-allowlist.txt b/testing/xtask/shape-allowlist.txt\ndeleted file mode 100644\n--- a/testing/xtask/shape-allowlist.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-file-length a.rs 1100\n-file-length b.rs 1200\n";
        let lines = changed_lines(d);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|c| {
            c.path == "testing/xtask/shape-allowlist.txt" && c.change == Change::Removed
        }));
        assert!(whats(d).is_empty());
    }

    #[test]
    fn an_ignored_test_and_an_allowed_lint_are_reported_when_added() {
        let d = diff(&[(
            "a/src/lib.rs",
            &[
                ('+', "    #[ignore = \"slow\"]"),
                ('+', "#![allow(dead_code)]"),
                ('+', "    #[allow(clippy::too_many_arguments)]"),
                ('+', "#[cfg_attr(test, allow(unused))]"),
            ],
        )]);
        assert_eq!(
            kinds(&d),
            [
                "test ignored",
                "lint allowed",
                "lint allowed",
                "lint allowed"
            ]
        );
    }

    #[test]
    fn an_added_expect_is_reported_apart_and_enforced_allow_is_skipped() {
        let d = diff(&[(
            "a/src/lib.rs",
            &[
                ('+', "#[expect(dead_code, reason = \"x\")]"),
                ('+', "#[allow(dead_code)]"),
            ],
        )]);
        let both = ["new expect (sanctioned waiver)", "lint allowed"];
        assert_eq!(kinds(&d), both);
        let enforced =
            LintPolicy::from_manifest("[workspace.lints.clippy]\nallow_attributes = \"deny\"\n");
        let under: Vec<_> = whats_under(&d, &enforced)
            .into_iter()
            .map(|(_, w)| w)
            .collect();
        assert_eq!(under, [both[0]]);
        let lax = LintPolicy::from_manifest("[workspace.lints.clippy]\nptr_arg = \"deny\"\n");
        assert!(!lax.allow_attributes_rejected);
    }

    #[test]
    fn removing_an_ignore_or_an_allow_and_mentioning_them_in_strings_is_quiet() {
        let d = diff(&[(
            "a/src/lib.rs",
            &[
                ('-', "    #[ignore]"),
                ('-', "#[allow(dead_code)]"),
                ('+', "    let s = \"#[ignore]\";"),
                ('+', "    // #[allow(dead_code)] was here"),
            ],
        )]);
        assert!(whats(&d).is_empty());
    }

    #[test]
    fn a_lowered_or_removed_lint_level_is_reported_in_cargo_toml() {
        let d = diff(&[(
            "Cargo.toml",
            &[
                ('-', "unwrap_used = \"deny\""),
                ('+', "unwrap_used = \"warn\""),
                ('+', "dead_code = { level = \"allow\", priority = 1 }"),
                ('+', "# note = \"allow\""),
            ],
        )]);
        assert_eq!(
            kinds(&d),
            [
                "lint level removed or lowered",
                "lint level lowered",
                "lint level lowered"
            ]
        );
    }

    #[test]
    fn a_raised_lint_level_is_quiet() {
        let d = diff(&[(
            "Cargo.toml",
            &[
                ('-', "unwrap_used = \"warn\""),
                ('+', "unwrap_used = \"deny\""),
            ],
        )]);
        assert!(whats(&d).is_empty());
    }

    #[test]
    fn a_clippy_threshold_change_and_a_command_line_allow_are_reported() {
        let d = diff(&[
            (
                "clippy.toml",
                &[
                    ('-', "too-many-lines-threshold = 100"),
                    ('+', "too-many-lines-threshold = 300"),
                ],
            ),
            (
                ".sonic/ci.yml",
                &[
                    ('+', "      - cargo clippy -- -D warnings -A deprecated"),
                    ('+', "      - cargo clippy -- -Adeprecated"),
                ],
            ),
        ]);
        assert_eq!(
            kinds(&d),
            [
                "clippy threshold changed",
                "clippy threshold changed",
                "lint allowed on a command line",
                "lint allowed on a command line"
            ]
        );
    }

    #[test]
    fn deny_toml_exceptions_are_reported_and_other_edits_are_quiet() {
        let d = diff(&[(
            "deny.toml",
            &[
                ('+', "    { id = \"RUSTSEC-2099-0001\", reason = \"x\" },"),
                ('+', "skip = [{ crate = \"a@1\" }]"),
                ('+', "    \"MPL-2.0\","),
                ('+', "allow-git = []"),
                ('+', "# note"),
                ('+', "multiple-versions = \"warn\""),
            ],
        )]);
        assert_eq!(kinds(&d), ["deny.toml exception added"; 3]);
    }

    #[test]
    fn render_says_when_clean() {
        assert!(render("origin/main", &[]).contains("no gate-weakening"));
    }
}
