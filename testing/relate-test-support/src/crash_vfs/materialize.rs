//! Turn a [`CrashImage`] back into a [`Vfs`] a store can reopen.

use std::path::Path;
use std::sync::Arc;

use relate_core::Result;
use relate_storage::{MemoryVfs, NativeVfs, Vfs, VfsOpen};

use super::CrashImage;

/// The image as a fresh [`MemoryVfs`] (not `durable`: wrap it with
/// [`CrashVfs::over_image`](super::CrashVfs::over_image) to trace a reopen).
///
/// ```
/// use relate_storage::{read_to_vec, Vfs};
/// use relate_test_support::crash_vfs::{materialize_memory, CrashImage};
/// let img = CrashImage::new([("a/b".to_owned(), b"x".to_vec())]);
/// let vfs = materialize_memory(&img).unwrap();
/// assert_eq!(read_to_vec(&*vfs, "a/b").unwrap(), b"x");
/// ```
pub fn materialize_memory(img: &CrashImage) -> Result<Arc<dyn Vfs>> {
    let vfs = MemoryVfs::new();
    for (path, bytes) in img.iter() {
        let mut file = vfs.open(path, VfsOpen::create_truncate())?;
        file.write_all(bytes)?;
    }
    Ok(Arc::new(vfs))
}

/// The image written into `dir` (created if absent) with the fixture
/// [`write_file`](crate::write_file) (so an I/O error panics) and
/// opened as a [`NativeVfs`] rooted there.
///
/// ```
/// use relate_storage::{read_to_vec, Vfs};
/// use relate_test_support::crash_vfs::{materialize_native, CrashImage};
/// let dir = tempfile::tempdir().unwrap();
/// let img = CrashImage::new([("a/b".to_owned(), b"x".to_vec())]);
/// let vfs = materialize_native(&img, dir.path()).unwrap();
/// assert_eq!(read_to_vec(&*vfs, "a/b").unwrap(), b"x");
/// ```
pub fn materialize_native(img: &CrashImage, dir: &Path) -> Result<Arc<dyn Vfs>> {
    std::fs::create_dir_all(dir)?;
    for (path, bytes) in img.iter() {
        crate::write_file(&dir.join(path), bytes);
    }
    Ok(Arc::new(NativeVfs::new(dir)))
}
