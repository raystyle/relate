//! The one recursive traversal over a store [`Vfs`]: every file beneath
//! a directory, as `/`-joined store-relative paths, so Native
//! directories and `.rl` bundles enumerate the same way. The
//! golden-store suite and the markdown-vault suites consume it — the
//! traversal policy (panics on any VFS error, so a broken fixture fails
//! the test at the point of the walk) is spelled once here.

use relate_storage::Vfs;

/// Every file under `dir` in the VFS, as store-relative paths.
///
/// # Panics
///
/// Panics on any `list_dir`/`metadata` error — a store the walk cannot
/// enumerate is a broken fixture, never an empty answer.
pub fn walk_vfs(vfs: &dyn Vfs, dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    for name in vfs.list_dir(dir).unwrap() {
        let path = crate::virt_join(dir, &name);
        if vfs.metadata(&path).unwrap().is_dir() {
            out.extend(walk_vfs(vfs, &path));
        } else {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_storage::{atomic_write, MemoryVfs};

    #[test]
    fn walk_vfs_lists_every_file_as_store_relative_paths() {
        let vfs = MemoryVfs::new();
        atomic_write(&vfs, "wal/segment.log", b"1").unwrap();
        atomic_write(&vfs, "top.md", b"22").unwrap();
        let mut paths = walk_vfs(&vfs, "");
        paths.sort();
        assert_eq!(
            paths,
            vec!["top.md".to_string(), "wal/segment.log".to_string()]
        );
        assert_eq!(walk_vfs(&vfs, "wal"), vec!["wal/segment.log".to_string()]);
    }
}
