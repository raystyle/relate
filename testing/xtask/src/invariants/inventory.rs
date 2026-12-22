//! `check-invariants --inventory`: every production assertion site of the
//! crates ADR-0983 converts from, as classification input. Reads the module
//! tree from each crate's `src/lib.rs`, follows `mod x;` and `#[path]`, and
//! never enters an item whose `cfg` holds only under `cfg(test)` — so code
//! after a file's first test item is counted, which a first-test-item cut
//! undercounts. Prints rows; never fails on a finding.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use super::scan::{self, Site};

/// The crates the conversion slices draw from, workspace-relative.
const CRATES: &[&str] = &[
    "relate/relate-core",
    "relate/relate-executor",
    "relate/relate-storage",
    "relate/relate-write-local",
    "relate/relate",
    "relate/relate-codec-markdown",
];

/// The assertion macros an inventory row can name, and the invariant
/// macros that replaced some of them.
const WATCHED: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "invariant",
    "invariant_eq",
    "debug_invariant",
    "debug_invariant_eq",
];

pub(super) fn print(root: &Path) -> ExitCode {
    match rows(root) {
        Ok(rows) => {
            for row in &rows {
                println!("{row}");
            }
            eprintln!("check-invariants --inventory: {} sites", rows.len());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// Every row, crate by crate, file by file in module order.
pub(super) fn rows(root: &Path) -> Result<Vec<String>, String> {
    rows_in(root, CRATES)
}

/// [`rows`] over a chosen crate list, so a test can feed a fixture tree.
pub(super) fn rows_in(root: &Path, crates: &[&str]) -> Result<Vec<String>, String> {
    let mut rows = Vec::new();
    for krate in crates {
        let lib = root.join(krate).join("src/lib.rs");
        let name = krate.rsplit('/').next().unwrap_or(krate);
        let dir = lib.parent().expect("lib.rs has a parent").to_path_buf();
        visit_file(root, name, &lib, &dir, &mut rows)?;
    }
    Ok(rows)
}

/// One row: crate, `file:line`, macro, release or debug, enclosing fn,
/// whether `unsafe` is nearby.
fn row(krate: &str, file: &str, site: &Site) -> String {
    let phase = if site.name.starts_with("debug_") {
        "debug"
    } else {
        "release"
    };
    format!(
        "{krate} {file}:{} {} {phase} {} {}",
        site.line,
        site.name,
        site.context.fn_name.as_deref().unwrap_or("-"),
        if site.context.unsafe_nearby {
            "unsafe-nearby"
        } else {
            "-"
        }
    )
}

/// `file` is parsed; `dir` is where its child modules live.
fn visit_file(
    root: &Path,
    krate: &str,
    file: &Path,
    dir: &Path,
    rows: &mut Vec<String>,
) -> Result<(), String> {
    let shown = crate::slash_path(file.strip_prefix(root).unwrap_or(file));
    let text = fs::read_to_string(file).map_err(|e| format!("{shown}: {e}"))?;
    let parsed = syn::parse_file(&text).map_err(|e| format!("{shown}: does not parse: {e}"))?;
    let found = scan::find(&parsed, WATCHED, true).map_err(|e| format!("{shown}: {e}"))?;
    for site in &found.sites {
        rows.push(row(krate, &shown, site));
    }
    for module in &found.modules {
        let mut base = dir.to_path_buf();
        base.extend(&module.inline);
        let (path, child_dir) = child_location(file, &base, module)?;
        visit_file(root, krate, &path, &child_dir, rows)?;
    }
    Ok(())
}

/// Where the declared module's file is, and where its own children are.
/// A `#[path]` is relative to the declaring file's directory; otherwise
/// `name.rs` or `name/mod.rs` under `base`.
fn child_location(
    declaring: &Path,
    base: &Path,
    module: &scan::ModuleDecl,
) -> Result<(PathBuf, PathBuf), String> {
    if let Some(explicit) = &module.path {
        // Outside an inline module the path is relative to the declaring
        // file's directory; inside one, to the module directory the walker
        // already derived (`base`: the file's child directory plus the
        // inline names).
        let anchor = if module.inline.is_empty() {
            declaring.parent().expect("a file has a parent")
        } else {
            base
        };
        let path = anchor.join(explicit);
        let dir = path.parent().expect("a file has a parent").to_path_buf();
        return Ok((path, dir));
    }
    let flat = base.join(format!("{}.rs", module.name));
    let nested = base.join(&module.name).join("mod.rs");
    match (flat.is_file(), nested.is_file()) {
        (true, false) => Ok((flat, base.join(&module.name))),
        (false, true) => Ok((nested, base.join(&module.name))),
        (true, true) => Err(format!(
            "module `{}` in {} is ambiguous: both {} and {} exist",
            module.name,
            declaring.display(),
            flat.display(),
            nested.display()
        )),
        (false, false) => Err(format!(
            "module `{}` declared in {} has no file at {} or {}",
            module.name,
            declaring.display(),
            flat.display(),
            nested.display()
        )),
    }
}
