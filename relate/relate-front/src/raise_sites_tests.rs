//! ADR-0867's guard: every semantic raise site in the front end is either
//! located (`.located(..)` on the error it builds, or built inside
//! `at_node(..)`) or listed, by file and function with its reason, in
//! `unlocated_raise_sites.txt`. A new unlocated site fails here, and so does
//! a listed site that has since been located (the list only shrinks).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const TOKENS: &[&str] = &[
    "EngineError::semantic(",
    "EngineError::undefined_variable",
    "EngineError::duplicate_variable",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {dir:?}: {e}"))
        .map(|e| e.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The text of `src` before its test module (test modules are not raise
/// sites). Only a `#[cfg(test)]` that opens a `mod` ends the production part:
/// a `#[cfg(test)]` helper function mid-file must not hide the code after it.
fn production_part(src: &str) -> &str {
    src.split("#[cfg(test)]\nmod ").next().unwrap_or(src)
}

/// The byte index just past the first unmatched `)` at or after `from`: the
/// close of the call a token sits inside.
fn close_of(src: &str, from: usize) -> usize {
    let mut depth = 0i32;
    for (i, byte) in src.as_bytes().iter().enumerate().skip(from) {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 0 => return i + 1,
            b')' => depth -= 1,
            _ => {}
        }
    }
    src.len()
}

/// The name of the function enclosing byte `at` (the last `fn name` before it).
fn enclosing_fn(src: &str, at: usize) -> String {
    let head = &src[..at];
    let Some(pos) = head.rfind("fn ") else {
        return "<module>".to_string();
    };
    head[pos + 3..]
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// Every unlocated raise site as `relative/path.rs::function`, with a count.
fn unlocated_sites() -> BTreeMap<String, usize> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    let mut sites = BTreeMap::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        if rel.contains("tests") || rel.ends_with("tests.rs") {
            continue;
        }
        let text = fs::read_to_string(&file).expect("read source");
        let src = production_part(&text);
        for token in TOKENS {
            let mut from = 0;
            while let Some(found) = src[from..].find(token) {
                let at = from + found;
                from = at + token.len();
                // Doc comments and plain comments are not raise sites.
                let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
                if src[line_start..at].trim_start().starts_with("//") {
                    continue;
                }
                let end = close_of(src, at + token.len());
                let after = src[end..].trim_start();
                let from = (at.saturating_sub(80)..=at)
                    .find(|i| src.is_char_boundary(*i))
                    .unwrap_or(at);
                let before = &src[from..at];
                if after.starts_with(".located(") || before.contains("at_node(") {
                    continue;
                }
                *sites
                    .entry(format!("{rel}::{}", enclosing_fn(src, at)))
                    .or_insert(0) += 1;
            }
        }
    }
    sites
}

fn listed_sites() -> BTreeMap<String, String> {
    include_str!("unlocated_raise_sites.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (site, reason) = line
                .split_once(" | ")
                .unwrap_or_else(|| panic!("`{line}` needs ` | <reason>`"));
            (site.trim().to_string(), reason.trim().to_string())
        })
        .collect()
}

#[test]
fn every_semantic_raise_site_is_located_or_listed_with_a_reason() {
    let found = unlocated_sites();
    if std::env::var_os("PRINT_UNLOCATED_RAISE_SITES").is_some() {
        for site in found.keys() {
            println!("{site} | TODO");
        }
    }
    let listed = listed_sites();
    let unlisted: Vec<_> = found.keys().filter(|s| !listed.contains_key(*s)).collect();
    assert!(
        unlisted.is_empty(),
        "unlocated semantic raise sites: locate them (`.located(span)`) or list them with a \
         reason in unlocated_raise_sites.txt: {unlisted:#?}"
    );
    let stale: Vec<_> = listed.keys().filter(|s| !found.contains_key(*s)).collect();
    assert!(
        stale.is_empty(),
        "listed sites that are now located or gone (delete them from \
         unlocated_raise_sites.txt): {stale:#?}"
    );
}
