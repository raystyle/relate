//! Native VFS tests, extracted from `native.rs` (the no-1k-line rule,
//! LABS-311).

#[cfg(all(test, unix))]
use super::*;
use std::os::unix::fs::symlink;

#[test]
fn checked_existing_refuses_symlink_swapped_after_inspection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lock");
    let victim = dir.path().join("victim");
    fs::write(&path, b"original").unwrap();
    fs::write(&victim, b"keep").unwrap();
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    nofollow(&mut options);
    assert!(NativeVfs::open_checked_existing_with(&path, &options, || {
        fs::remove_file(&path).unwrap();
        symlink(&victim, &path).unwrap();
    })
    .is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"keep");

    let vfs = NativeVfs::new(dir.path());
    assert!(vfs.open("lock", VfsOpen::create_truncate()).is_err());
    assert_eq!(fs::read(victim).unwrap(), b"keep");
}

#[test]
fn create_dir_all_refuses_a_symlinked_directory_below_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = NativeVfs::new(dir.path());
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, dir.path().join("escape")).unwrap();
    // lstat semantics: the symlinked entry reports its own shape.
    let meta = vfs.metadata("escape").unwrap();
    assert!(meta.is_symlink());
    assert!(!meta.is_dir());
    // Creating beneath it fails closed, and nothing was written
    // through the symlink.
    let err = vfs.create_dir_all("escape/Person").unwrap_err();
    assert!(err.to_string().contains("symlinks refused"), "{err}");
    assert!(!elsewhere.join("Person").exists());
}

#[test]
#[expect(clippy::undocumented_unsafe_blocks, reason = "predates the lint")]
fn metadata_reports_a_fifo_as_the_other_kind() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let vfs = NativeVfs::new(dir.path());
    let fifo = dir.path().join("pipe");
    let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    let rc = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    // lstat semantics: a FIFO reports its own shape — a file, a directory,
    // and the symlink refusal kind are all wrong answers; the classifier's
    // fourth state is the one the metadata boundary must carry.
    let meta = vfs.metadata("pipe").unwrap();
    assert_eq!(meta.kind, crate::vfs::VfsEntryKind::Other);
    assert!(!meta.is_symlink());
    assert!(!meta.is_dir());
    // And it is never opened through: the regular-file open refuses it.
    assert!(vfs.open("pipe", VfsOpen::read_only()).is_err());
}

#[test]
fn empty_namespace_removes_the_roots_entries_and_keeps_the_callers_root() {
    // ADR-0836's contract on the one backend whose root is a real host
    // directory: every entry goes — files, nested families, a symlink
    // removed as the file it is with its target untouched — and the
    // root itself survives, because the engine never removes a
    // directory it did not create.
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pool");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("graph.json"), b"{}").unwrap();
    std::fs::create_dir(root.join("wal")).unwrap();
    std::fs::write(root.join("wal").join("00000001.log"), b"segment").unwrap();
    let target = dir.path().join("elsewhere.txt");
    std::fs::write(&target, b"kept").unwrap();
    symlink(&target, root.join("link")).unwrap();

    let vfs = NativeVfs::new(root.clone());
    vfs.empty_namespace().unwrap();

    assert!(root.exists(), "the caller's root directory survives");
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        0,
        "every entry under the root is removed"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"kept",
        "the symlink's target is untouched"
    );
    // The root refusal and the no-op rule: the emptied root refuses a
    // remove_dir_all at itself, and a second emptying is a clean no-op.
    assert!(vfs.remove_dir_all("").is_err());
    vfs.empty_namespace().unwrap();
}

#[test]
fn remove_dir_all_honors_the_entry_or_family_contract_on_files() {
    // The trait's contract says "the entry at path and, for a directory,
    // its whole family" — a file entry is removed as a file, never
    // refused with NotADirectory, and a symlink goes as the file it is.
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let vfs = NativeVfs::new(dir.path());
    std::fs::write(dir.path().join("plain"), b"file").unwrap();
    std::fs::create_dir(dir.path().join("fam")).unwrap();
    std::fs::write(dir.path().join("fam").join("child"), b"child").unwrap();
    let target = dir.path().join("target.txt");
    std::fs::write(&target, b"kept").unwrap();
    symlink(&target, dir.path().join("alias")).unwrap();

    vfs.remove_dir_all("plain").unwrap();
    vfs.remove_dir_all("fam").unwrap();
    vfs.remove_dir_all("alias").unwrap();

    assert!(!dir.path().join("plain").exists());
    assert!(!dir.path().join("fam").exists());
    assert!(!dir.path().join("alias").exists());
    assert_eq!(std::fs::read(&target).unwrap(), b"kept", "target untouched");
}
