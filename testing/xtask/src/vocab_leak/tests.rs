//! The guard against a planted tree: a vocabulary source, engine sources
//! with and without the skipped shapes, and the allowlist rules.

use std::fs;
use std::path::Path;

use super::collect::SOURCES;
use super::*;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A tree whose benchmark vocabulary is `Account`, `amount` and `OWNS`.
fn tree(engine: &str) -> tempfile::TempDir {
    let dir = crate::scratch_dir().unwrap();
    write(
        dir.path(),
        "testing/relate-datasets/src/lib.rs",
        r#"pub const Q: &str = "MATCH (a:Account)-[:OWNS]->(b) RETURN b.amount AS total";"#,
    );
    for source in SOURCES.iter().skip(1) {
        write(dir.path(), &format!("{source}/README.md"), "");
    }
    write(dir.path(), "relate/relate-x/src/lib.rs", engine);
    write(dir.path(), ALLOWLIST, "");
    dir
}

#[test]
fn a_missing_vocabulary_source_is_an_error_not_a_smaller_vocabulary() {
    let dir = tree(r#"pub fn f() {}"#);
    fs::remove_dir_all(dir.path().join(SOURCES[1])).unwrap();
    let err = leaks(dir.path()).unwrap_err();
    assert!(err.contains(SOURCES[1]), "{err}");
}

fn found(dir: &tempfile::TempDir) -> Vec<(String, String, usize)> {
    leaks(dir.path())
        .unwrap()
        .into_iter()
        .map(|((t, f), c)| (t, f, c))
        .collect()
}

#[test]
fn a_vocabulary_literal_in_engine_code_is_a_leak_with_its_count() {
    let dir = tree(r#"pub fn f() -> [&'static str; 3] { ["amount", "amount", "other"] }"#);
    assert_eq!(
        found(&dir),
        vec![("amount".into(), "relate/relate-x/src/lib.rs".into(), 2)]
    );
}

#[test]
fn only_a_whole_literal_counts_and_short_names_are_ignored() {
    let dir = tree(r#"pub fn f() -> [&'static str; 2] { ["the amount", "id"] }"#);
    assert_eq!(found(&dir), vec![]);
}

#[test]
fn test_code_and_research_code_are_out_of_scope() {
    let dir = tree(
        r#"
#[cfg(test)]
mod tests { fn t() { let _ = "amount"; } }
#[cfg(feature = "research")]
pub mod sol;
#[cfg(test)]
#[path = "elsewhere_tests.rs"]
mod more;
#[cfg(test)]
mod helper;
"#,
    );
    write(
        dir.path(),
        "relate/relate-x/src/sol.rs",
        r#"fn f() { let _ = "Account"; }"#,
    );
    write(
        dir.path(),
        "relate/relate-x/src/elsewhere_tests.rs",
        r#"fn f() { let _ = "OWNS"; }"#,
    );
    write(
        dir.path(),
        "relate/relate-x/src/helper/mod.rs",
        "mod deeper;",
    );
    write(
        dir.path(),
        "relate/relate-x/src/helper/deeper.rs",
        r#"fn f() { let _ = "amount"; }"#,
    );
    assert_eq!(found(&dir), vec![]);
}

#[test]
fn a_literal_inside_a_macro_is_found() {
    let dir = tree(r#"pub fn f() { let _ = format!("{}", "Account"); }"#);
    assert_eq!(found(&dir).len(), 1);
}

#[test]
fn the_allowlist_is_exact_a_new_use_or_a_shrunk_use_is_red() {
    let dir = tree(r#"pub fn f() -> [&'static str; 2] { ["amount", "amount"] }"#);
    let entry = |n: usize| format!("amount relate/relate-x/src/lib.rs {n} # ADR-1010: seed\n");
    write(dir.path(), ALLOWLIST, &entry(2));
    assert!(check(dir.path()).unwrap().violations.is_empty());
    // A third use, and a file the list has no entry for, are red.
    write(dir.path(), ALLOWLIST, &entry(1));
    assert_eq!(check(dir.path()).unwrap().violations.len(), 2);
    write(dir.path(), ALLOWLIST, "");
    assert_eq!(check(dir.path()).unwrap().violations.len(), 1);
    // An entry that outlived its literal is red: the list only shrinks.
    write(dir.path(), ALLOWLIST, &entry(3));
    assert_eq!(check(dir.path()).unwrap().violations.len(), 2);
}

#[test]
fn an_entry_must_cite_an_adr() {
    assert!(parse_entry("amount f.rs 1 # because").is_err());
    assert!(parse_entry("amount f.rs 1").is_err());
    assert!(parse_entry("amount f.rs one # ADR-1010: x").is_err());
    assert_eq!(
        parse_entry("amount f.rs 1 # ADR-1010: x").unwrap(),
        "amount f.rs 1"
    );
}

#[test]
fn write_seed_writes_once_and_refuses_after() {
    let dir = tree(r#"pub fn f() -> &'static str { "Account" }"#);
    fs::remove_file(dir.path().join(ALLOWLIST)).unwrap();
    write_seed(dir.path()).unwrap();
    assert!(check(dir.path()).unwrap().violations.is_empty());
    assert!(write_seed(dir.path()).unwrap_err().contains("exists"));
}
