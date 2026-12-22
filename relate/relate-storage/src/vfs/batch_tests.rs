#[cfg(not(target_arch = "wasm32"))]
use super::batch::atomic_write_batch_with_workers;
use super::tests::{FaultStage, FaultVfs, MissingDirectoryBarriers, MissingSync};
use super::*;

#[test]
fn io_workers_respects_stripe_and_cap() {
    assert_eq!(io_workers(0), 1);
    assert_eq!(io_workers(1), 1);
    assert_eq!(io_workers(16), 1);
    let many = io_workers(10_000);
    assert!(many >= 1);
    #[cfg(not(target_arch = "wasm32"))]
    assert!(many <= IO_WORKER_CAP);
    #[cfg(target_arch = "wasm32")]
    assert_eq!(many, 1);
}

#[test]
fn atomic_write_batch_uses_durability_barrier_and_dedups_parents() {
    let mem = MemoryVfs::new();
    let fault = FaultVfs::new(&mem, &[]);
    let writes: [(&str, &[u8]); 6] = [
        ("root1.md", b"r1"),
        ("root2.md", b"r2"),
        ("a/one.md", b"a1"),
        ("a/two.md", b"a2"),
        ("a/b/three.md", b"b3"),
        ("a/b/four.md", b"b4"),
    ];
    atomic_write_batch(&fault, &writes).unwrap();
    let trace = fault.trace();
    assert_eq!(
        trace.iter().filter(|&&s| s == FaultStage::FileSync).count(),
        0
    );
    assert_eq!(
        trace
            .iter()
            .filter(|&&s| s == FaultStage::DurabilityBarrier)
            .count(),
        6
    );
    assert_eq!(
        trace.iter().filter(|&&s| s == FaultStage::Parents).count(),
        3
    );
    assert_eq!(
        trace.iter().filter(|&&s| s == FaultStage::DirSync).count(),
        3
    );
    for (path, expected) in writes {
        assert_eq!(read_to_vec(&mem, path).unwrap(), expected);
    }
    let empty_fault = FaultVfs::new(&mem, &[]);
    let empty: &[(&str, &[u8])] = &[];
    atomic_write_batch(&empty_fault, empty).unwrap();
    assert!(empty_fault.trace().is_empty());
}

fn batch_faults(vfs: &dyn Vfs) {
    atomic_write(vfs, "batch/a.md", b"old-a").unwrap();
    atomic_write(vfs, "batch/b.md", b"old-b").unwrap();
    for stage in [
        FaultStage::Parents,
        FaultStage::ExclusiveOpen,
        FaultStage::Write,
        FaultStage::DurabilityBarrier,
        FaultStage::Rename,
        FaultStage::DirSync,
    ] {
        let fault = FaultVfs::new(vfs, &[stage]);
        let err = atomic_write_batch(
            &fault,
            &[("batch/a.md", b"new-a"), ("batch/b.md", b"new-b")],
        )
        .unwrap_err();
        assert!(err.to_string().contains(stage.name()), "{err}");
        let expected = if stage == FaultStage::DirSync {
            b"new-a"
        } else {
            b"old-a"
        };
        assert_eq!(read_to_vec(vfs, "batch/a.md").unwrap(), expected);
        let mut names = vfs.list_dir("batch").unwrap();
        names.sort();
        assert_eq!(names, ["a.md", "b.md"]);
        if stage == FaultStage::DirSync {
            atomic_write_batch(vfs, &[("batch/a.md", b"old-a"), ("batch/b.md", b"old-b")]).unwrap();
        }
    }
    let fault = FaultVfs::new(vfs, &[FaultStage::Collision]);
    let err = atomic_write_batch(&fault, &[("batch/a.md", b"x")]).unwrap_err();
    assert!(err
        .to_string()
        .contains(&format!("after {TEMP_ATTEMPTS} collisions")));
    let fault = FaultVfs::new(vfs, &[FaultStage::PostRenameError]);
    let err = atomic_write_batch(&fault, &[("batch/a.md", b"published")]).unwrap_err();
    assert!(err.to_string().contains(FaultStage::PostRenameError.name()));
    assert_eq!(read_to_vec(vfs, "batch/a.md").unwrap(), b"published");
    assert!(!fault.trace().contains(&FaultStage::Cleanup));
}

#[cfg(not(target_arch = "wasm32"))]
fn batch_parallel_roundtrip(vfs: &dyn Vfs) {
    let owned: Vec<(String, Vec<u8>)> = (0..24)
        .map(|i| {
            let dir = match i % 3 {
                0 => "p0",
                1 => "p1",
                _ => "p1/deep",
            };
            (
                format!("{dir}/f{i:02}.md"),
                format!("body-{i}").into_bytes(),
            )
        })
        .collect();
    let writes: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect();
    atomic_write_batch_with_workers(vfs, &writes, 4).unwrap();
    for (path, expected) in &owned {
        assert_eq!(read_to_vec(vfs, path).unwrap(), *expected);
    }
    for dir in ["p0", "p1", "p1/deep"] {
        for entry in vfs.list_dir(dir).unwrap() {
            assert!(!entry.contains(TEMP_MARK), "stray temp {entry}");
        }
    }
}

#[test]
fn atomic_write_batch_faults_and_parallel_across_backends() {
    let mem = MemoryVfs::new();
    batch_faults(&mem);
    #[cfg(not(target_arch = "wasm32"))]
    batch_parallel_roundtrip(&mem);

    let dir = tempfile::tempdir().unwrap();
    let native = NativeVfs::new(dir.path());
    batch_faults(&native);
    #[cfg(not(target_arch = "wasm32"))]
    batch_parallel_roundtrip(&native);

    let bdir = tempfile::tempdir().unwrap();
    let bpath = bdir.path().join("batch.rl");
    let bundle = BundleVfs::open_or_create(&bpath).unwrap();
    batch_faults(&bundle);
    #[cfg(not(target_arch = "wasm32"))]
    batch_parallel_roundtrip(&bundle);
    drop(bundle);
    let reopened = BundleVfs::open_or_create(&bpath).unwrap();
    assert_eq!(read_to_vec(&reopened, "p0/f00.md").unwrap(), b"body-0");

    let missing = MissingDirectoryBarriers {
        inner: MemoryVfs::new(),
    };
    let err = atomic_write_batch(&missing, &[("nested/v", b"x")]).unwrap_err();
    assert!(err.to_string().contains("create_dir_all_for_atomic"));
    let missing_sync = MissingSync(missing);
    let err = atomic_write_batch(&missing_sync, &[("nested/v", b"x")]).unwrap_err();
    assert!(err.to_string().contains("sync_dir"));
}
