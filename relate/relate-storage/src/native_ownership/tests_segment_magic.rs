//! WAL segment magics as native-ownership evidence (ADR-0120 §4,
//! ADR-0090): every readable magic admits a WAL as evidence, a future one
//! does not. Split from the hub to keep it under the no-1k-line rule
//! (LABS-311); shares its imports through `use super::*`.

use super::*;

/// A root with one WAL segment that holds only `magic`, adopted as the
/// native default WAL.
fn adopt_segment_with_magic(magic: &[u8; 8]) -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let wal = root.join("wal");
    std::fs::create_dir_all(&wal).unwrap();
    std::fs::write(root.join("manifest.json"), b"root evidence").unwrap();
    std::fs::write(wal.join("00000001.log"), magic).unwrap();
    adopt_native_default_wal(&root)
}

#[test]
fn wal_segment_magic_evidence_admits_every_readable_magic() {
    // ADR-0120 §4 / ADR-0090: ownership admission and the WAL scanner share
    // the registry's one readable-magic classification (ADR-0127 Decision
    // 5), so every readable segment magic is WAL evidence exactly like the
    // current one.
    for magic in crate::version::wal::SegmentMagic::ALL {
        adopt_segment_with_magic(magic.bytes()).unwrap();
    }
}

#[test]
fn wal_segment_magic_evidence_refuses_a_future_magic() {
    let result = adopt_segment_with_magic(b"MDBWAL05");
    assert!(matches!(result, Err(Error::Storage(_))), "{result:?}");
}
