//! The unsafe-code policy gate (`cargo xtask check-unsafe`): no `unsafe`
//! outside the crates that need it, and the workspace lint seam present.
//!
//! Three structural rules, each a violation line `<subject>: <reason>`:
//!
//! 1. The root manifest's `[workspace.lints.rust]` table sets
//!    `unsafe_op_in_unsafe_fn = "deny"`.
//! 2. Every workspace member opts into that table with `[lints]` +
//!    `workspace = true`.
//! 3. A crate none of whose sources contain `unsafe` carries
//!    `#![forbid(unsafe_code)]` in every crate-target root (lib, bin,
//!    test, bench, example, build script), so a first `unsafe` in it is a
//!    compile error instead of a review find.
//!
//! "Contains `unsafe`" is the word `unsafe` outside comments and string
//! and char literals, in any `.rs` file under the crate directory — the
//! one conservative reading: a crate with `unsafe` anywhere is exempt from
//! rule 3 and nowhere else. The compiler is the backstop for the other
//! direction: a forbid on a crate that does use `unsafe` fails to build.

use std::fs;
use std::path::Path;

use crate::source_mask::mask;
use crate::walk_files;
use crate::workspace::Package;

/// A crate directory the gate deliberately does not cover, with the
/// reason and the condition under which it re-enters (ADR-0959).
pub(crate) struct Exclusion {
    pub(crate) dir: &'static str,
    pub(crate) reason: &'static str,
}

/// The exclusions. An entry is never a silent skip: the check names it in
/// its report line, fails it as stale when its directory no longer exists,
/// and fails it when the excluded crate has become a workspace member (the
/// signal to drop the entry and bring the crate under the gate).
pub(crate) const EXCLUDED: &[Exclusion] = &[Exclusion {
    dir: "testing/relate-vortex-lab",
    reason: "experimental Vortex code, outside the workspace until reworked; re-enters when the Vortex integration is reworked and rejoins the workspace",
}];

const LINT_KEY: &str = "unsafe_op_in_unsafe_fn";
const FORBID: &str = "#![forbid(unsafe_code)]";

/// One workspace crate as the gate sees it: its workspace-relative
/// directory and its target roots, relative to the workspace root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CrateSpec {
    pub(crate) dir: String,
    pub(crate) roots: Vec<String>,
}

/// The gate's one-line description of its exclusions, for the report.
pub(crate) fn exclusion_note() -> String {
    EXCLUDED
        .iter()
        .map(|e| format!("excluded {} ({})", e.dir, e.reason))
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn check(root: &Path, packages: &[Package]) -> Result<Vec<String>, String> {
    let specs: Vec<CrateSpec> = packages
        .iter()
        .map(|package| CrateSpec {
            dir: package.dir.clone(),
            roots: package.roots.clone(),
        })
        .collect();
    check_crates(root, &specs)
}

/// The pure half of [`check`]: every rule over `specs` under `root`.
pub(crate) fn check_crates(root: &Path, specs: &[CrateSpec]) -> Result<Vec<String>, String> {
    let mut violations = Vec::new();
    for excluded in EXCLUDED {
        if !root.join(excluded.dir).is_dir() {
            violations.push(format!(
                "{}: stale exclusion, the directory no longer exists",
                excluded.dir
            ));
        }
    }
    let root_manifest = read(&root.join("Cargo.toml"))?;
    if !workspace_denies_unsafe_op(&root_manifest) {
        violations.push(format!(
            "Cargo.toml: `[workspace.lints.rust]` must set `{LINT_KEY} = \"deny\"`"
        ));
    }
    for spec in specs {
        if is_excluded(&spec.dir) {
            violations.push(format!(
                "{}: an excluded crate is now a workspace member; drop its exclusion and bring it under the gate (ADR-0959 re-entry)",
                spec.dir
            ));
            continue;
        }
        violations.extend(crate_violations(root, spec)?);
    }
    Ok(violations)
}

/// Rules 2 and 3 for one crate: the lint-table opt-in, and the forbid on
/// every target root of a crate with no `unsafe`.
fn crate_violations(root: &Path, spec: &CrateSpec) -> Result<Vec<String>, String> {
    let mut violations = Vec::new();
    let manifest = read(&root.join(&spec.dir).join("Cargo.toml"))?;
    if !inherits_workspace_lints(&manifest) {
        violations.push(format!(
            "{}/Cargo.toml: missing `[lints]` with `workspace = true`",
            spec.dir
        ));
    }
    if !contains_unsafe(&root.join(&spec.dir))? {
        for target in &spec.roots {
            if !has_forbid(&read(&root.join(target))?) {
                violations.push(format!(
                    "{target}: crate {} has no `unsafe`, so its root must carry `{FORBID}`",
                    spec.dir
                ));
            }
        }
    }
    Ok(violations)
}

fn is_excluded(dir: &str) -> bool {
    EXCLUDED.iter().any(|excluded| excluded.dir == dir)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// `[workspace.lints.rust]` sets the key to `"deny"`.
fn workspace_denies_unsafe_op(manifest: &str) -> bool {
    table_holds(
        manifest,
        "[workspace.lints.rust]",
        &format!("{LINT_KEY}=\"deny\""),
    )
}

/// The manifest has a `[lints]` table holding `workspace = true`.
fn inherits_workspace_lints(manifest: &str) -> bool {
    table_holds(manifest, "[lints]", "workspace=true")
}

/// Some line of the table under `header` is, compacted, exactly `line`.
fn table_holds(manifest: &str, header: &str, line: &str) -> bool {
    table_lines(manifest, header)
        .iter()
        .any(|candidate| compact(candidate) == line)
}

fn strip_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A manifest line without its comment or whitespace. Supported manifest
/// forms are the canonical ones cargo documents: a `[lints]` header with
/// `workspace = true` beneath it, and the same shape for the workspace
/// table; dotted-key spellings are not recognised and read as missing.
fn compact(line: &str) -> String {
    strip_whitespace(line.split_once('#').map_or(line, |(code, _)| code))
}

/// The lines of the table whose header is `header`, up to the next header.
fn table_lines<'a>(manifest: &'a str, header: &str) -> Vec<&'a str> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == header;
        } else if inside {
            out.push(line);
        }
    }
    out
}

/// The forbid among the file's leading inner attributes — the crate root's
/// own, never one inside a nested module.
fn has_forbid(source: &str) -> bool {
    let text = strip_whitespace(&mask(source));
    let mut rest = text.as_str();
    while rest.starts_with("#![") {
        let mut depth = 0usize;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { return false };
        if &rest[..end] == FORBID {
            return true;
        }
        rest = &rest[end..];
    }
    false
}

/// The word `unsafe` in code, in any `.rs` file under `dir`.
fn contains_unsafe(dir: &Path) -> Result<bool, String> {
    let mut found = false;
    walk_files(dir, &mut |path, _| {
        if !found && path.extension().is_some_and(|e| e == "rs") {
            found = has_unsafe_word(&read(path)?);
        }
        Ok(())
    })?;
    Ok(found)
}

fn has_unsafe_word(source: &str) -> bool {
    let masked = mask(source);
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    masked.match_indices("unsafe").any(|(i, word)| {
        !masked[..i].chars().next_back().is_some_and(ident)
            && !masked[i + word.len()..].chars().next().is_some_and(ident)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT_OK: &str = "[workspace]\nmembers = [\"a\"]\n\n[workspace.lints.rust]\nunsafe_op_in_unsafe_fn = \"deny\"\n";
    const MEMBER_OK: &str = "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n";

    /// A one-crate workspace: `lib_rs` is its only target root.
    fn tree(root_manifest: &str, member_manifest: &str, lib_rs: &str) -> tempfile::TempDir {
        let dir = crate::scratch_dir().expect("scratch dir");
        let put = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        };
        put("Cargo.toml", root_manifest);
        put("a/Cargo.toml", member_manifest);
        put("a/src/lib.rs", lib_rs);
        for excluded in EXCLUDED {
            fs::create_dir_all(dir.path().join(excluded.dir)).expect("mkdir excluded");
        }
        dir
    }

    fn spec() -> Vec<CrateSpec> {
        vec![CrateSpec {
            dir: "a".into(),
            roots: vec!["a/src/lib.rs".into()],
        }]
    }

    fn run(dir: &tempfile::TempDir) -> Vec<String> {
        check_crates(dir.path(), &spec()).expect("readable tree")
    }

    #[test]
    fn a_forbidding_crate_is_clean() {
        let dir = tree(
            ROOT_OK,
            MEMBER_OK,
            "#![forbid(unsafe_code)]\npub fn f() {}\n",
        );
        assert_eq!(run(&dir), Vec::<String>::new());
    }

    /// The canary: an unsafe-free crate without the forbid must fail.
    #[test]
    fn canary_unsafe_free_crate_without_forbid_fails() {
        let dir = tree(ROOT_OK, MEMBER_OK, "pub fn f() {}\n");
        let violations = run(&dir);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].starts_with("a/src/lib.rs: "),
            "{violations:?}"
        );
    }

    #[test]
    fn a_forbid_inside_a_nested_module_does_not_count() {
        let dir = tree(
            ROOT_OK,
            MEMBER_OK,
            "pub mod m {\n    #![forbid(unsafe_code)]\n}\n",
        );
        assert_eq!(run(&dir).len(), 1);
    }

    #[test]
    fn a_forbid_after_other_inner_attributes_counts() {
        let dir = tree(
            ROOT_OK,
            MEMBER_OK,
            "//! docs\n#![warn(missing_docs)]\n#![forbid(unsafe_code)]\npub fn f() {}\n",
        );
        assert_eq!(run(&dir), Vec::<String>::new());
    }

    #[test]
    fn a_forbid_in_a_comment_does_not_count() {
        let dir = tree(
            ROOT_OK,
            MEMBER_OK,
            "// #![forbid(unsafe_code)]\npub fn f() {}\n",
        );
        assert_eq!(run(&dir).len(), 1);
    }

    #[test]
    fn a_crate_using_unsafe_is_exempt_from_the_forbid() {
        let dir = tree(ROOT_OK, MEMBER_OK, "pub fn f() { unsafe { } }\n");
        assert_eq!(run(&dir), Vec::<String>::new());
    }

    #[test]
    fn unsafe_in_a_comment_or_string_is_not_unsafe() {
        let src = "// unsafe\npub const S: &str = \"unsafe\";\n";
        assert!(!has_unsafe_word(src));
        assert!(!has_unsafe_word("fn unsafe_helper() {}"));
        assert!(has_unsafe_word("unsafe impl Send for T {}"));
        assert!(has_unsafe_word("unsafe extern \"C\" {}"));
    }

    #[test]
    fn a_member_without_the_lints_table_fails() {
        let dir = tree(
            ROOT_OK,
            "[package]\nname = \"a\"\n",
            "#![forbid(unsafe_code)]\n",
        );
        let violations = run(&dir);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].starts_with("a/Cargo.toml: "));
    }

    #[test]
    fn a_member_with_workspace_false_fails() {
        let manifest = "[package]\nname = \"a\"\n[lints]\nworkspace = false\n";
        let dir = tree(ROOT_OK, manifest, "#![forbid(unsafe_code)]\n");
        assert_eq!(run(&dir).len(), 1);
    }

    #[test]
    fn a_workspace_without_the_lint_fails() {
        let root = "[workspace]\nmembers = [\"a\"]\n";
        let dir = tree(root, MEMBER_OK, "#![forbid(unsafe_code)]\n");
        let violations = run(&dir);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].starts_with("Cargo.toml: "));
    }

    #[test]
    fn a_weaker_workspace_level_fails() {
        let root = ROOT_OK.replace("deny", "warn");
        let dir = tree(&root, MEMBER_OK, "#![forbid(unsafe_code)]\n");
        assert_eq!(run(&dir).len(), 1);
    }

    #[test]
    fn the_exclusions_are_named_with_a_reason() {
        let note = exclusion_note();
        for excluded in EXCLUDED {
            assert!(!excluded.reason.is_empty());
            assert!(
                note.contains(excluded.dir) && note.contains(excluded.reason),
                "{note}"
            );
        }
    }

    #[test]
    fn an_excluded_crate_that_joins_the_workspace_fails() {
        let dir = tree(ROOT_OK, MEMBER_OK, "#![forbid(unsafe_code)]\n");
        let specs = vec![CrateSpec {
            dir: EXCLUDED[0].dir.to_string(),
            roots: Vec::new(),
        }];
        let violations = check_crates(dir.path(), &specs).expect("readable tree");
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("re-entry"), "{violations:?}");
    }

    #[test]
    fn a_stale_exclusion_fails() {
        let dir = tree(ROOT_OK, MEMBER_OK, "#![forbid(unsafe_code)]\n");
        for excluded in EXCLUDED {
            fs::remove_dir(dir.path().join(excluded.dir)).expect("rmdir excluded");
        }
        let violations = run(&dir);
        assert_eq!(violations.len(), EXCLUDED.len(), "{violations:?}");
        assert!(violations[0].contains("stale exclusion"));
    }
}
