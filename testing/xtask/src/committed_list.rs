//! Shared parser, set-diff, and file-backed runner for guards that compare a
//! computed set of entries against a committed line-per-entry list file.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub(crate) fn parse_entries(
    text: &str,
    list_path: &str,
    mut parse_line: impl FnMut(&str) -> Result<String, String>,
) -> Result<BTreeSet<String>, String> {
    let mut entries = BTreeSet::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let item = parse_line(line).map_err(|e| format!("{list_path}:{}: {e}", idx + 1))?;
        if !entries.insert(item.clone()) {
            return Err(format!("{list_path}:{}: duplicate entry '{item}'", idx + 1));
        }
    }
    Ok(entries)
}

pub(crate) fn diff_sets(
    actual: &BTreeSet<String>,
    committed: &BTreeSet<String>,
    on_added: impl Fn(&str) -> String,
    on_removed: impl Fn(&str) -> String,
) -> Vec<String> {
    actual
        .difference(committed)
        .map(|item| on_added(item))
        .chain(committed.difference(actual).map(|item| on_removed(item)))
        .collect()
}

/// The committed list at `list_path` under `root`, read as text. The one
/// read guard every list consumer goes through.
pub(crate) fn read(root: &Path, list_path: &str) -> Result<String, String> {
    fs::read_to_string(root.join(list_path)).map_err(|e| format!("{list_path}: {e}"))
}

pub(crate) fn check_file(
    root: &Path,
    list_path: &str,
    parse_line: impl FnMut(&str) -> Result<String, String>,
    actual: impl FnOnce() -> Result<BTreeSet<String>, String>,
    on_added: impl Fn(&str) -> String,
    on_removed: impl Fn(&str) -> String,
) -> Result<Vec<String>, String> {
    let text = read(root, list_path)?;
    let committed = parse_entries(&text, list_path, parse_line)?;
    Ok(diff_sets(&actual()?, &committed, on_added, on_removed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::string_set as set;

    fn ok_word(line: &str) -> Result<String, String> {
        if line.contains(' ') {
            return Err(format!("unexpected space in '{line}'"));
        }
        Ok(line.to_string())
    }

    #[test]
    fn parse_entries_skips_blanks_and_comments_and_positions_errors() {
        let parsed = parse_entries("# header\n\n  alpha  \nbeta\n", "list.txt", ok_word).unwrap();
        assert_eq!(parsed, set(&["alpha", "beta"]));

        let bad = parse_entries("# comment\nalpha\nbad line\n", "list.txt", ok_word).unwrap_err();
        assert_eq!(bad, "list.txt:3: unexpected space in 'bad line'");

        let dup = parse_entries("alpha\n\nalpha\n", "list.txt", ok_word).unwrap_err();
        assert_eq!(dup, "list.txt:3: duplicate entry 'alpha'");
    }

    #[test]
    fn diff_sets_orders_added_then_removed_deterministically() {
        let violations = diff_sets(
            &set(&["alpha", "beta", "gamma"]),
            &set(&["beta", "delta"]),
            |item| format!("+{item}"),
            |item| format!("-{item}"),
        );
        assert_eq!(violations, ["+alpha", "+gamma", "-delta"]);
    }

    #[test]
    fn check_file_reports_unreadable_list_and_diffs_on_disk() {
        let root = crate::scratch_dir().expect("scratch dir");
        let missing = check_file(
            root.path(),
            "list.txt",
            ok_word,
            || Ok(set(&["alpha"])),
            |item| format!("+{item}"),
            |item| format!("-{item}"),
        )
        .expect_err("missing list must error");
        assert!(missing.starts_with("list.txt:"), "{missing}");

        fs::write(root.path().join("list.txt"), "# list\nalpha\n").expect("write list");
        let clean = check_file(
            root.path(),
            "list.txt",
            ok_word,
            || Ok(set(&["alpha"])),
            |item| format!("+{item}"),
            |item| format!("-{item}"),
        );
        assert_eq!(clean, Ok(Vec::new()));
    }
}
