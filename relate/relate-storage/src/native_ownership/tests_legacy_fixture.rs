//! The committed pre-ADR-0084 default-WAL fixture's shape pin: what
//! `origin/main` (615306d) left in it, verified byte by byte before any
//! test builds a store from it. Split from the hub to keep it under the
//! no-1k-line rule (LABS-311); shares its imports through `use super::*`.

use super::*;

/// Verify the fixture's shape — its file set, manifest, snapshot, oldest
/// WAL magic and every frame's CRC and record — and return the
/// `(manifest, snapshot, frames)` bytes the stability asserts compare
/// against.
pub(super) fn verified_pre_adr0084_bytes() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pre_adr0084_default_wal");
    let names = |path: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(&fixture), ["graph.json", "manifest.json", "wal"]);
    assert_eq!(names(&fixture.join("wal")), ["00000001.log"]);
    assert!(!fixture.join(LOCK_MARKER).exists());
    assert!(!fixture.join("wal").join(LOCK_MARKER).exists());
    let manifest = std::fs::read(fixture.join("manifest.json")).unwrap();
    let snapshot = std::fs::read(fixture.join("graph.json")).unwrap();
    let frames = std::fs::read(fixture.join("wal/00000001.log")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&manifest).unwrap(),
        serde_json::json!({"codec": "json", "checkpoint_lsn": 1, "commit_ts": 1})
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&snapshot).unwrap()["nodes"],
        serde_json::json!([{"id": 0, "labels": ["Person"],
                "properties": {"age": 37, "name": "Ada"}}])
    );
    // The fixture is a pre-ADR store: its segment carries the oldest magic.
    assert_eq!(
        &frames[..8],
        crate::version::wal::SegmentMagic::Plain.bytes()
    );
    let mut offset = 8;
    for (lsn, id, name, age) in [(1, 0, "Ada", 37), (2, 1, "Bob", 42)] {
        let crc = u32::from_le_bytes(frames[offset..offset + 4].try_into().unwrap());
        let len = u32::from_le_bytes(frames[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;
        let payload = &frames[offset..offset + len as usize];
        assert_eq!(crc32fast::hash(payload), crc, "legacy WAL frame CRC");
        let record: serde_json::Value = serde_json::from_slice(payload).unwrap();
        assert_eq!(
            record,
            serde_json::json!({"lsn": lsn, "commit_ts": lsn,
                    "ops": [{"op": "CreateNode", "id": id, "labels": ["Person"],
                        "properties": {"age": {"t": "int", "v": age},
                            "name": {"t": "string", "v": name}}}]})
        );
        offset += len as usize;
    }
    assert_eq!(offset, frames.len(), "no unverified WAL tail");
    (manifest, snapshot, frames)
}
