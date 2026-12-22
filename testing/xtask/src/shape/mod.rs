//! `cargo xtask shape`: the deterministic code-shape gate (ADR-0958).
//! Two checks over the tracked `.rs` files — the file-length ratchet
//! ([`file_length`]) and the double public path ([`double_path`]) — each
//! excepted only through the committed [`ALLOWLIST`], which a ratchet
//! against the merge base lets shrink and never grow.

mod allowlist;
pub(crate) mod double_path;
mod file_length;

use std::path::Path;
use std::process::ExitCode;

use crate::committed_list;
use crate::ratchet::{base_file, tracked_sources, Base};
use crate::{parse_ratchet_args, report, RatchetArgs, Verdict};
use allowlist::Allowlist;

/// Committed allowlist, relative to the workspace root.
const ALLOWLIST: &str = "testing/xtask/shape-allowlist.txt";

/// The most lines a `.rs` file may carry without an allowlist entry.
const LIMIT: usize = 1000;

/// The low edge of the near-limit band the verdict reports on.
const NEAR_FROM: usize = 990;

const HELP: &str = "\
Run the code-shape gate (ADR-0958).

Usage: cargo xtask shape [OPTIONS]

Options:
  --base <REF>  Ref whose merge base the allowlist ratchet compares
                against (default: origin/main; a ref that does not
                resolve fails the gate: fetch it, or pass --base)
  -h, --help    Print help

Checks, over every `.rs` file git tracks:
  file-length  no file over 1000 lines unless testing/xtask/shape-allowlist.txt
               records it with a reason; a recorded file may shrink but not
               grow, and one back within 1000 lines must drop its entry
  double-path  `pub mod x` whose items the same module re-exports with
               `pub use x::...` / `pub use self::x::...` (`crate::x` in a
               crate root); sites not in the allowlist fail
Ratchet: against the allowlist at the merge base, a new entry or a raised
recorded line count fails — the list only shrinks.

Exit status:
  0  clean
  1  violations, each printed as `<path>: <reason>`
  2  usage error, or git/the allowlist/a source file could not be read or parsed
";

fn verdict(root: &Path, base_ref: &str) -> Result<Verdict, String> {
    let text = committed_list::read(root, ALLOWLIST)?;
    let allow = Allowlist::parse(&text, ALLOWLIST)?;
    let sources = tracked_sources(root)?;
    let measured = file_length::measure(&sources);
    let sites = double_path::scan(&sources)?;

    let mut violations = file_length::check(&measured, &allow);
    violations.extend(double_path::check(&sites, &allow));

    let ratchet_note = match base_file(root, base_ref, ALLOWLIST)
        .map_err(|e| format!("{e} (fetch {base_ref} or pass --base <REF>)"))?
    {
        Base::Text(base) => {
            let base = Allowlist::parse(&base, "merge-base allowlist")?;
            violations.extend(allowlist::ratchet(&base, &allow));
            "ratchet against the merge base"
        }
        Base::Seeding => "merge base has no allowlist: seeding, ratchet skipped",
    };

    Ok(Verdict {
        opening: format!(
            "shape: {}, {} double-path sites, {ratchet_note}",
            file_length::summary(&measured),
            sites.len(),
        ),
        violations,
    })
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    match parse_ratchet_args(args, HELP, false) {
        Ok(RatchetArgs { base_ref, .. }) => {
            report(verdict(&crate::workspace_root(), base_ref)).exit_code()
        }
        Err(exit) => exit,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::*;

    fn run_git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?} failed");
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn big(lines: usize) -> String {
        "//\n".repeat(lines)
    }

    /// A repo whose `main` carries one allowlisted 1001-line file.
    fn repo() -> tempfile::TempDir {
        let dir = crate::scratch_dir().unwrap();
        let p = dir.path();
        run_git(p, &["init", "-q", "-b", "main"]);
        write(p, "old.rs", &big(1001));
        write(p, ALLOWLIST, "file-length old.rs 1001 -- old\n");
        run_git(p, &["add", "."]);
        run_git(p, &["commit", "-q", "-m", "base"]);
        run_git(p, &["checkout", "-q", "-b", "topic"]);
        dir
    }

    fn violations(dir: &Path) -> Vec<String> {
        verdict(dir, "main").unwrap().violations
    }

    #[test]
    fn a_clean_branch_passes_the_gate_and_the_ratchet() {
        let dir = repo();
        assert!(violations(dir.path()).is_empty());
    }

    /// The canary through the whole gate: a new oversize file is caught,
    /// and adding an allowlist entry to excuse it is caught by the ratchet.
    #[test]
    fn canary_new_oversize_file_and_its_new_entry_both_fail() {
        let dir = repo();
        let p = dir.path();
        write(p, "new.rs", &big(1001));
        run_git(p, &["add", "new.rs"]);
        let found = violations(p);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("new.rs: 1001 lines exceeds"));

        write(
            p,
            ALLOWLIST,
            "file-length old.rs 1001 -- old\nfile-length new.rs 1001 -- excuse\n",
        );
        let found = violations(p);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("entry added"));
    }

    #[test]
    fn a_raised_recorded_count_fails_the_ratchet() {
        let dir = repo();
        let p = dir.path();
        write(p, "old.rs", &big(1100));
        write(p, ALLOWLIST, "file-length old.rs 1100 -- grew\n");
        let found = violations(p);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("raised 1001 -> 1100"));
    }

    #[test]
    fn a_double_path_is_caught_then_excused_only_by_a_new_entry() {
        let dir = repo();
        let p = dir.path();
        write(p, "k/src/lib.rs", "pub mod x;\npub use x::*;\n");
        run_git(p, &["add", "k/src/lib.rs"]);
        let found = violations(p);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("k/src/lib.rs::x:"));

        write(
            p,
            ALLOWLIST,
            "file-length old.rs 1001 -- old\ndouble-path k/src/lib.rs::x -- excuse\n",
        );
        let found = violations(p);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("entry added"));
    }

    #[test]
    fn a_merge_base_without_an_allowlist_seeds_instead_of_failing() {
        let dir = crate::scratch_dir().unwrap();
        let p = dir.path();
        run_git(p, &["init", "-q", "-b", "main"]);
        write(p, "a.rs", "fn a() {}\n");
        run_git(p, &["add", "."]);
        run_git(p, &["commit", "-q", "-m", "base"]);
        run_git(p, &["checkout", "-q", "-b", "topic"]);
        write(p, ALLOWLIST, "");
        assert!(violations(p).is_empty());
    }

    #[test]
    fn an_unresolvable_base_fails_the_gate_instead_of_skipping_the_ratchet() {
        let dir = repo();
        let err = verdict(dir.path(), "nonesuch").err().unwrap();
        assert!(err.contains("nonesuch"), "{err}");
    }
}
