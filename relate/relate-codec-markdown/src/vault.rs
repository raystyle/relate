//! The markdown vault's file classes (ADR-0406 §4): which files the codec
//! selects as node files, which are its generated views, and the
//! vault's own path-derived facts (a node file's stem and root
//! placement).

use relate_markdown as md;

/// The last `/`-separated segment of a folder-relative path.
pub(super) fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The reserved-view name class, over the walk's own `file_name`
/// extractor — the one spelling of the predicate, consulted by the
/// node-file filter, the host's view class, and the plan's reserved-view
/// refusal.
pub(super) fn path_is_view(path: &str) -> bool {
    md::is_reserved_view_file_name(file_name(path))
}

/// The codec's one file-selection rule: a reserved generated-view
/// filename (judged through the case fold, so `Index.md` is the view the
/// same way `index.md` is) or any non-`.md` entry is not a node file.
pub(super) fn is_node_file(path: &str) -> bool {
    !path_is_view(path) && path.ends_with(".md")
}

/// The node file's name stem: the path minus `.md` (nested key paths
/// keep their `/` separators) — the *filename* fact, distinct from the
/// `Label/name` vault key load derives from it.
pub(super) fn stem(path: &str) -> &str {
    path.strip_suffix(".md")
        .expect("selected vault paths end in .md")
}

/// A root file — loaded under the implicit `:Vault` label (ADR-0406
/// §2): precisely a vault-relative path holding no `/`. The fact is
/// asked of the path, never a flag stored beside it.
pub(super) fn root_file(path: &str) -> bool {
    !path.contains('/')
}
