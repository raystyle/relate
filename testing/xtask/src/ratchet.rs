//! The merge-base plumbing the ratchet gates share: running git, reading
//! the tracked sources, and reading a committed file as it stood at the
//! merge base with a ref. A gate whose exception list may only shrink
//! compares its working copy against [`base_file`].

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// The ref the ratchet compares against when `--base` is not given.
pub(crate) const DEFAULT_BASE: &str = "origin/main";

/// A tracked source file: workspace-relative `/` path and contents.
pub(crate) struct Source {
    pub(crate) path: String,
    pub(crate) text: String,
}

pub(crate) enum Base {
    /// The file as committed at the merge base.
    Text(String),
    /// The merge base predates the file: this change seeds it.
    Seeding,
}

pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let invocation = format!("git {}", args.join(" "));
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("{invocation}: {e}"))?;
    crate::workspace::expect_success(&out, &invocation)?;
    String::from_utf8(out.stdout).map_err(|e| format!("{invocation}: output is not UTF-8: {e}"))
}

/// A NUL-delimited git listing (`-z`) as its entries.
pub(crate) fn git_paths(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    Ok(git(root, args)?
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect())
}

/// `path` at `merge-base(HEAD, base_ref)`. An unresolvable ref is
/// an error (the ratchet never fails open); a merge base whose tree lacks
/// the file is the seeding change.
pub(crate) fn base_file(root: &Path, base_ref: &str, path: &str) -> Result<Base, String> {
    let merge_base = git(root, &["merge-base", "HEAD", base_ref])?;
    let merge_base = merge_base.trim();
    let listed = git(root, &["ls-tree", "--name-only", merge_base, "--", path])?;
    if listed.trim().is_empty() {
        return Ok(Base::Seeding);
    }
    git(root, &["show", &format!("{merge_base}:{path}")]).map(Base::Text)
}

/// The tracked `.rs` files at `rev`.
pub(crate) fn sources_at(root: &Path, rev: &str) -> Result<Vec<Source>, String> {
    let paths: Vec<String> = git_paths(root, &["ls-tree", "-r", "-z", "--name-only", rev])?
        .into_iter()
        .filter(|p| p.ends_with(".rs"))
        .collect();
    let bytes = cat_file_batch(root, rev, &paths)?;
    decode_batch(&bytes, paths)
}

/// The raw `git cat-file --batch` output for `paths` at `rev`: one
/// `<oid> <type> <size>` header line, then the contents, then a newline,
/// per path.
fn cat_file_batch(root: &Path, rev: &str, paths: &[String]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git cat-file: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("git cat-file: no stdin")?;
    let request: String = paths.iter().map(|p| format!("{rev}:{p}\n")).collect();
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git cat-file: {e}"))?;
    writer
        .join()
        .map_err(|_| "git cat-file: writer thread panicked".to_string())?
        .map_err(|e| format!("git cat-file: {e}"))?;
    if !out.status.success() {
        return Err(format!("git cat-file --batch exited with {}", out.status));
    }
    Ok(out.stdout)
}

/// Split `git cat-file --batch` output into one [`Source`] per path.
fn decode_batch(bytes: &[u8], paths: Vec<String>) -> Result<Vec<Source>, String> {
    let mut at = 0;
    let mut sources = Vec::new();
    for path in paths {
        let nl = bytes
            .get(at..)
            .ok_or("git cat-file: truncated output")?
            .iter()
            .position(|b| *b == b'\n')
            .ok_or("git cat-file: truncated output")?;
        let header = String::from_utf8_lossy(&bytes[at..at + nl]).into_owned();
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("git cat-file: unexpected header '{header}'"))?;
        let start = at + nl + 1;
        let body = bytes
            .get(
                start
                    ..start
                        .checked_add(size)
                        .ok_or("git cat-file: oversized entry")?,
            )
            .ok_or("git cat-file: truncated output")?;
        at = start + size + 1;
        let text = String::from_utf8(body.to_vec()).map_err(|e| format!("{path}: {e}"))?;
        sources.push(Source { path, text });
    }
    Ok(sources)
}

/// `merge-base(HEAD, base_ref)`. An unresolvable ref is an error that says
/// how to fix it: the one merge-base policy of every ratchet command.
pub(crate) fn merge_base(root: &Path, base_ref: &str) -> Result<String, String> {
    git(root, &["merge-base", "HEAD", base_ref])
        .map(|mb| mb.trim().to_string())
        .map_err(|e| format!("{e} (fetch {base_ref} or pass --base <REF>)"))
}

/// Every tracked `.rs` file with its contents. A path git lists but the
/// worktree deleted (a pending deletion) is skipped; any other unreadable
/// file is an error.
pub(crate) fn tracked_sources(root: &Path) -> Result<Vec<Source>, String> {
    let deleted = git_paths(root, &["ls-files", "-z", "--deleted", "--", "*.rs"])?;
    let mut out = Vec::new();
    for rel in git_paths(root, &["ls-files", "-z", "--", "*.rs"])? {
        if deleted.contains(&rel) {
            continue;
        }
        let text = fs::read_to_string(root.join(&rel)).map_err(|e| format!("{rel}: {e}"))?;
        out.push(Source { path: rel, text });
    }
    Ok(out)
}

/// The shrink-only comparison every counted ratchet shares: a key `now`
/// has that `base` lacks goes to `on_added`, a count raised past the
/// base's goes to `on_raised(key, old, new)`; lowered or equal passes.
pub(crate) fn raised<K: Ord>(
    base: &std::collections::BTreeMap<K, usize>,
    now: &std::collections::BTreeMap<K, usize>,
    on_added: impl Fn(&K) -> String,
    on_raised: impl Fn(&K, usize, usize) -> String,
) -> Vec<String> {
    now.iter()
        .filter_map(|(key, &n)| match base.get(key) {
            None => Some(on_added(key)),
            Some(&old) if n > old => Some(on_raised(key, old, n)),
            Some(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn truncated_cat_file_output_is_an_error_not_a_panic() {
        let paths = || vec!["a.rs".to_string(), "b.rs".to_string()];
        assert_eq!(
            decode_batch(b"oid blob 2\nhi\n", paths()).err().as_deref(),
            Some("git cat-file: truncated output")
        );
        assert!(decode_batch(b"oid blob 99\nhi\n", paths()).is_err());
        let ok = decode_batch(b"o blob 2\nhi\no blob 1\nx\n", paths()).unwrap();
        assert_eq!(ok[1].text, "x");
    }
}
