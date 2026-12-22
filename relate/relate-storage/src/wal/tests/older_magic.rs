//! No record lands in a segment under a magic an older binary also reads
//! (ADR-0854 §2): the first append moves to a fresh segment under a magic
//! only this binary writes, so the older binary refuses the new records by
//! magic — whichever path built the append handle.

use super::*;

#[test]
fn the_first_append_moves_off_a_legacy_magic_segment() {
    // `MDBWAL02` held an ontology, so its successor is the ontology magic.
    for (legacy, fresh) in [(b"MDBWAL01", MAGIC), (b"MDBWAL02", ONTOLOGY_MAGIC)] {
        let vfs = Arc::new(MemoryVfs::new());
        vfs.create_dir_all("wal").unwrap();
        write_magic(&*vfs, "wal/00000001.log", legacy, true).unwrap();
        let mut wal = Wal::open(Arc::clone(&vfs) as Arc<dyn Vfs>, "wal", 0).unwrap();
        assert!(!wal.has_uncheckpointed());

        wal.append_commit(1, &[]).unwrap();
        // The older binary's segment keeps its bytes; the record went to a
        // fresh segment under this binary's magic.
        assert_eq!(
            crate::vfs::read_to_vec(&*vfs, "wal/00000001.log").unwrap(),
            legacy
        );
        assert_eq!(segment_magic(&*vfs, "wal/00000002.log"), *fresh);
        assert!(wal.has_uncheckpointed());

        // Later appends stay in the fresh segment.
        wal.append_commit(2, &[]).unwrap();
        assert!(!vfs.exists("wal/00000003.log").unwrap());
        assert_eq!(wal.replay(0).unwrap().len(), 2);
    }
}

/// The same rule holds whatever the held flag says: an ontology op onto a
/// legacy `MDBWAL02` segment after the store layer cleared the flag still
/// lands under `MDBWAL04` — never under `MDBWAL03`, where the scanner would
/// read the frame as corruption (ADR-0120 §4).
#[test]
fn an_ontology_op_on_a_legacy_mdbwal02_segment_lands_under_mdbwal04_with_the_flag_cleared() {
    let vfs = seed_legacy_mdbwal02(vec![ontology_set()]);
    let mut wal = Wal::open(Arc::clone(&vfs) as Arc<dyn Vfs>, "wal", 0).unwrap();
    wal.set_ontology_held(false);
    wal.append_commit(2, &[ontology_drop()]).unwrap();
    assert_eq!(segment_magic(&*vfs, "wal/00000002.log"), *ONTOLOGY_MAGIC);
    assert!(wal.ontology_held());
    drop(wal);
    let wal = Wal::open(Arc::clone(&vfs) as Arc<dyn Vfs>, "wal", 0).unwrap();
    assert_eq!(wal.replay(0).unwrap().len(), 2);
}
