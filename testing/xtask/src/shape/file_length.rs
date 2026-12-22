//! File-length ratchet (AGENTS.md "No 1k-line creep"): no `.rs` file may
//! exceed [`LIMIT`] lines unless the allowlist records it, and a recorded
//! file may shrink but never grow past its recorded count. A recorded
//! file back at or under the limit is a stale entry and fails too, so the
//! list only shrinks and there is no incentive to trim to 999.

use crate::ratchet::Source;

use super::allowlist::Allowlist;
use super::{LIMIT, NEAR_FROM};

/// A scanned file: workspace-relative `/` path and its line count.
pub(super) type Measured = (String, usize);

/// Every source's path and line count.
pub(super) fn measure(sources: &[Source]) -> Vec<Measured> {
    sources
        .iter()
        .map(|s| (s.path.clone(), s.text.lines().count()))
        .collect()
}

/// The check's one-line account of what it looked at.
pub(super) fn summary(files: &[Measured]) -> String {
    format!(
        "{} .rs files ({} over {LIMIT}, {} at {NEAR_FROM}-{})",
        files.len(),
        over_limit(files),
        near_limit(files),
        LIMIT - 1,
    )
}

/// How many files exceed [`LIMIT`].
pub(super) fn over_limit(files: &[Measured]) -> usize {
    files.iter().filter(|(_, n)| *n > LIMIT).count()
}

/// How many files sit in 990-999 lines, just under the limit.
pub(super) fn near_limit(files: &[Measured]) -> usize {
    files
        .iter()
        .filter(|(_, n)| (NEAR_FROM..LIMIT).contains(n))
        .count()
}

pub(super) fn check(files: &[Measured], allow: &Allowlist) -> Vec<String> {
    let mut out = Vec::new();
    for (path, lines) in files {
        let recorded = allow.file_length.get(path);
        match (*lines > LIMIT, recorded) {
            (true, None) => out.push(format!(
                "{path}: {lines} lines exceeds {LIMIT} and is not in the allowlist (split the file)"
            )),
            (true, Some(max)) if lines > max => out.push(format!(
                "{path}: {lines} lines grew past its recorded {max} (split the file)"
            )),
            (false, Some(_)) => out.push(format!(
                "{path}: now {lines} lines, within {LIMIT}; remove its allowlist entry"
            )),
            _ => {}
        }
    }
    for path in allow.file_length.keys() {
        if !files.iter().any(|(p, _)| p == path) {
            out.push(format!(
                "{path}: allowlisted file no longer exists; remove its entry"
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(rows: &[(&str, usize)]) -> Vec<Measured> {
        rows.iter().map(|(p, n)| (p.to_string(), *n)).collect()
    }

    fn allow(text: &str) -> Allowlist {
        Allowlist::parse(text, "l").unwrap()
    }

    /// The canary: a seeded 1001-line file with no entry must be caught.
    #[test]
    fn canary_unlisted_file_over_the_limit_fails() {
        let found = check(
            &files(&[("a.rs", 1001), ("b.rs", 1000)]),
            &Allowlist::default(),
        );
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("a.rs: 1001 lines exceeds 1000"));
    }

    #[test]
    fn listed_file_may_shrink_but_not_grow() {
        let list = allow("file-length a.rs 1200 -- big table");
        assert!(check(&files(&[("a.rs", 1200)]), &list).is_empty());
        assert!(check(&files(&[("a.rs", 1100)]), &list).is_empty());
        let grown = check(&files(&[("a.rs", 1201)]), &list);
        assert_eq!(grown.len(), 1);
        assert!(grown[0].contains("grew past its recorded 1200"));
    }

    #[test]
    fn stale_entries_fail() {
        let list = allow("file-length a.rs 1200 -- r\nfile-length gone.rs 1500 -- r");
        let found = check(&files(&[("a.rs", 1000)]), &list);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found
            .iter()
            .any(|f| f.contains("remove its allowlist entry")));
        assert!(found.iter().any(|f| f.contains("no longer exists")));
    }

    #[test]
    fn over_limit_counts_files_past_the_limit() {
        assert_eq!(
            over_limit(&files(&[("a", 1000), ("b", 1001), ("c", 2000)])),
            2
        );
    }

    #[test]
    fn near_limit_counts_the_990_to_999_band() {
        let rows = files(&[("a", 989), ("b", 990), ("c", 999), ("d", 1000), ("e", 1001)]);
        assert_eq!(near_limit(&rows), 2);
    }
}
