//! Guard `relate`'s crates.io publish closure against unbootstrapped crates
//! (REL8-3628, ADR-0560). Compares the facade's transitive normal+build
//! workspace dependency closure against the committed bootstrapped list in
//! `testing/xtask/publish_closure.txt`.

use std::collections::BTreeSet;
use std::path::Path;

use crate::committed_list;
use crate::workspace::{closure, DepKind, Package, FACADE, FACADE_DIR};

const BOOTSTRAPPED_LIST: &str = "testing/xtask/publish_closure.txt";

fn is_valid_crate_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn parse_crate_line(line: &str) -> Result<String, String> {
    if !is_valid_crate_name(line) {
        return Err(format!("invalid crate name '{line}'"));
    }
    Ok(line.to_string())
}

fn closure_names(packages: &[Package]) -> Result<BTreeSet<String>, String> {
    Ok(closure(packages, FACADE_DIR, DepKind::is_publish_edge)?
        .into_iter()
        .map(|package| package.name.clone())
        .collect())
}

fn on_added(name: &str) -> String {
    format!(
        "{name}: in `{FACADE}` publish closure but missing from {BOOTSTRAPPED_LIST} — \
         bootstrap it on crates.io and configure Trusted Publishing (per docs/PUBLISHING.md), \
         then add it to {BOOTSTRAPPED_LIST}"
    )
}

fn on_removed(name: &str) -> String {
    format!(
        "{name}: listed in {BOOTSTRAPPED_LIST} but no longer in `{FACADE}` publish closure — \
         remove it from {BOOTSTRAPPED_LIST}"
    )
}

pub(crate) fn check(root: &Path, packages: &[Package]) -> Result<Vec<String>, String> {
    committed_list::check_file(
        root,
        BOOTSTRAPPED_LIST,
        parse_crate_line,
        || closure_names(packages),
        on_added,
        on_removed,
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::committed_list::diff_sets;
    use crate::test_fixtures::{facade_workspace, string_set as set};

    fn write_list(root: &Path, content: &str) {
        let path = root.join(BOOTSTRAPPED_LIST);
        fs::create_dir_all(path.parent().expect("list has parent")).expect("create dirs");
        fs::write(path, content).expect("write list");
    }

    #[test]
    fn matching_closure_is_clean_and_excludes_dev_and_unrelated_crates() {
        let actual = closure_names(&facade_workspace()).expect("closure");
        let expected = set(&[
            "relate",
            "relate-core",
            "relate-executor",
            "relate-markdown",
            "relate-model",
        ]);
        assert_eq!(actual, expected);
        assert!(diff_sets(&actual, &expected, on_added, on_removed).is_empty());
    }

    #[test]
    fn added_crate_in_closure_reports_bootstrap_violation() {
        let actual = closure_names(&facade_workspace()).expect("closure");
        let bootstrapped = set(&["relate", "relate-core", "relate-executor", "relate-model"]);
        let violations = diff_sets(&actual, &bootstrapped, on_added, on_removed);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].starts_with("relate-markdown:"),
            "{violations:?}"
        );
        assert!(
            violations[0].contains("docs/PUBLISHING.md"),
            "{violations:?}"
        );
        assert!(
            violations[0].contains("Trusted Publishing"),
            "{violations:?}"
        );
        assert!(violations[0].contains(BOOTSTRAPPED_LIST), "{violations:?}");
    }

    #[test]
    fn removed_crate_from_closure_reports_stale_violation() {
        let actual = closure_names(&facade_workspace()).expect("closure");
        let bootstrapped = set(&[
            "relate",
            "relate-core",
            "relate-executor",
            "relate-legacy",
            "relate-markdown",
            "relate-model",
        ]);
        let violations = diff_sets(&actual, &bootstrapped, on_added, on_removed);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].starts_with("relate-legacy:"),
            "{violations:?}"
        );
        assert!(
            violations[0].contains("no longer in `relate` publish closure"),
            "{violations:?}"
        );
        assert!(violations[0].contains(BOOTSTRAPPED_LIST), "{violations:?}");
    }

    #[test]
    fn missing_and_extra_crates_are_both_reported() {
        let actual = closure_names(&facade_workspace()).expect("closure");
        let bootstrapped = set(&["relate", "relate-core", "relate-executor", "relate-legacy"]);
        let violations = diff_sets(&actual, &bootstrapped, on_added, on_removed);
        assert_eq!(violations.len(), 3, "{violations:?}");
        assert!(
            violations[0].starts_with("relate-markdown:"),
            "{violations:?}"
        );
        assert!(violations[1].starts_with("relate-model:"), "{violations:?}");
        assert!(
            violations[2].starts_with("relate-legacy:"),
            "{violations:?}"
        );
    }

    #[test]
    fn crate_line_validator_accepts_cargo_names_and_rejects_malformed_ones() {
        assert_eq!(
            parse_crate_line("relate-core").as_deref(),
            Ok("relate-core")
        );
        assert_eq!(
            parse_crate_line("relate_util").as_deref(),
            Ok("relate_util")
        );
        assert!(parse_crate_line("relate # trailing comment").is_err());
        assert!(parse_crate_line("9relate").is_err());
        assert!(parse_crate_line("").is_err());
    }

    #[test]
    fn check_reads_list_from_disk_and_reports_drift() {
        let root = crate::scratch_dir().expect("scratch dir");
        let packages = facade_workspace();

        write_list(
            root.path(),
            "# bootstrapped crates\nrelate\nrelate-core\nrelate-executor\nrelate-markdown\nrelate-model\n",
        );
        assert_eq!(check(root.path(), &packages), Ok(Vec::new()));

        write_list(
            root.path(),
            "relate\nrelate-core\nrelate-executor\nrelate-stale\n",
        );
        let violations = check(root.path(), &packages).expect("check runs");
        assert_eq!(violations.len(), 3, "{violations:?}");
    }

    #[test]
    fn the_repository_tree_is_clean() {
        let root = crate::workspace_root();
        let packages = crate::workspace::workspace_graph(&root).expect("workspace graph");
        assert_eq!(check(&root, &packages), Ok(Vec::new()));
    }
}
