use super::super::*;

/// F-3-3: the export destination's poisoned-lock policy is a fence, never a
/// recovery — a publish whose lock holder panicked must not hand back bytes
/// taken from possibly torn state.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_poisoned_export_destination_refuses_its_image() {
    let vfs = Arc::new(BundleVfs::new_in_memory().unwrap());
    let poisoner = Arc::clone(&vfs);
    std::thread::spawn(move || {
        let _held = poisoner.lock();
        panic!("poison the export destination");
    })
    .join()
    .expect_err("the lock holder panicked");
    let err = vfs
        .into_in_memory_image()
        .expect_err("a poisoned destination has no image to hand back");
    assert!(
        err.to_string().contains("poisoned lock"),
        "the refusal is the canonical poisoned-lock error: {err}"
    );
}

/// F-9-3: a destination whose publication failed holds the bytes a torn
/// publish left, so its image is refused with the publication-failure
/// verdict — never handed back as if it were the container.
#[test]
fn a_failed_publication_refuses_the_export_image() {
    let vfs = Arc::new(BundleVfs::new_in_memory().unwrap());
    let mut file = vfs.open("data", VfsOpen::create_truncate()).unwrap();
    file.write_all(b"committed payload").unwrap();
    vfs.lock().fail_at = Some("super_write");
    let err = file.sync_all().expect_err("the publication fails");
    assert!(
        err.to_string().contains("injected super_write failure"),
        "{err}"
    );
    drop(file);
    let err = vfs
        .into_in_memory_image()
        .expect_err("a failed publication has no image to hand back");
    assert!(
        err.to_string().contains("publication failed"),
        "the refusal is the canonical publication-failure verdict: {err}"
    );
}
