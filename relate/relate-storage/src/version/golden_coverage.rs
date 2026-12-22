//! The coverage leg of the golden-store gate (ADR-0974 decision 5): every
//! format marker this binary writes is carried by a committed golden store,
//! and every marker a committed golden carries is still readable. Derived
//! from the registry above and from the committed files themselves, so a
//! second hand-kept list of covered versions cannot drift from either.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::*;

/// A marker one subsystem writes or a golden carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Marker {
    Manifest(u32),
    ValueEncoding(u64),
    Wal([u8; 8]),
    Bundle([u8; 8], u32),
}

/// Written by the current binary, in no committed golden, and in no release
/// yet: the first release that writes it is the first golden that can carry
/// it (ADR-0974 decision 5). An entry a golden now carries must go.
const PENDING: &[Marker] = &[Marker::ValueEncoding(value_encoding::BYTES_VERSION)];

/// Written by a released binary and in no committed golden yet, for want of
/// a set built to carry it (the JSON codec's ontology and uuid encodings).
/// A ratchet, not a promise: it may only shrink, and each entry goes when a
/// release-built set carries the marker.
const RELEASED_UNCOVERED: &[Marker] = &[];

/// Every marker the registry says this binary writes. The experimental
/// legacy manifest pair (3, 4) is the experimental codecs' and is left out
/// with them (ADR-0974 decision 6).
fn written() -> BTreeSet<Marker> {
    let mut out = BTreeSet::new();
    out.insert(Marker::Manifest(manifest::WIDE_VERSION));
    out.insert(Marker::Manifest(manifest::WIDE_ONTOLOGY_VERSION));
    out.insert(Marker::ValueEncoding(value_encoding::current_for(false)));
    out.insert(Marker::ValueEncoding(value_encoding::current_for(true)));
    out.insert(Marker::ValueEncoding(value_encoding::UUID_VERSION));
    out.insert(Marker::ValueEncoding(value_encoding::BYTES_VERSION));
    for magic in wal::SegmentMagic::ALL {
        if magic.is_written() {
            out.insert(Marker::Wal(*magic.bytes()));
        }
    }
    out.insert(Marker::Bundle(
        *bundle::CURRENT_MAGIC,
        bundle::CURRENT_VERSION,
    ));
    out
}

fn stores_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/stores")
}

fn json_number(path: &Path, key: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .get(key)?
        .as_u64()
}

/// The markers one committed file carries, if it is a file the registry
/// stamps. A segment or bundle too short to hold its marker is a broken
/// fixture, never an absent marker.
fn markers_of(path: &Path) -> Option<Marker> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match name {
        "manifest.json" => json_number(path, "format_version")
            .map(|v| Marker::Manifest(u32::try_from(v).expect("manifest version"))),
        "graph.json" => json_number(path, "value_encoding").map(Marker::ValueEncoding),
        _ if path.extension().and_then(|e| e.to_str()) == Some("log") => {
            let bytes = std::fs::read(path).expect("read segment");
            let magic = bytes
                .get(..8)
                .unwrap_or_else(|| panic!("{} is shorter than a segment magic", path.display()));
            Some(Marker::Wal(magic.try_into().expect("8 bytes")))
        }
        _ if crate::vfs::is_bundle_path(path) => {
            let bytes = std::fs::read(path).expect("read bundle");
            let head = bytes
                .get(..12)
                .unwrap_or_else(|| panic!("{} is shorter than a superblock", path.display()));
            Some(Marker::Bundle(
                head[..8].try_into().expect("8 bytes"),
                u32::from_le_bytes(head[8..12].try_into().expect("4 bytes")),
            ))
        }
        _ => None,
    }
}

/// Every marker the committed stores carry, read from their bytes.
fn carried() -> BTreeSet<Marker> {
    let found: BTreeSet<Marker> =
        relate_test_support::walk_tree(&stores_root(), |path, _| markers_of(path))
            .into_iter()
            .flatten()
            .collect();
    assert!(
        !found.is_empty(),
        "no committed golden store was found under {}",
        stores_root().display()
    );
    found
}

fn readable(marker: Marker) -> bool {
    match marker {
        Marker::Manifest(v) => manifest::READABLE.contains(&v),
        Marker::ValueEncoding(v) => [false, true]
            .into_iter()
            .any(|ontology| value_encoding::classify(v, ontology) != Classification::Unreadable(v)),
        Marker::Wal(magic) => wal::is_readable(&magic),
        Marker::Bundle(magic, v) => {
            bundle::classify(&magic, v) != Classification::Unreadable((magic, v))
        }
    }
}

/// A marker the binary writes must be in a committed golden. The two lists
/// above are the only exceptions and each must stay true: an entry a golden
/// now carries is removed, so the exceptions can only shrink.
#[test]
fn every_written_marker_is_carried_by_a_committed_golden() {
    let (written, carried) = (written(), carried());
    let allowed: BTreeSet<Marker> = PENDING.iter().chain(RELEASED_UNCOVERED).copied().collect();
    let uncovered: BTreeSet<Marker> = written.difference(&carried).copied().collect();
    let missing: Vec<_> = uncovered.difference(&allowed).collect();
    assert!(
        missing.is_empty(),
        "this binary writes {missing:?} and no committed golden carries it: a format change \
         needs a golden set (testdata/stores/README.md, ADR-0974)"
    );
    let stale: Vec<_> = allowed.difference(&uncovered).collect();
    assert!(
        stale.is_empty(),
        "a committed golden now carries {stale:?} (or the binary stopped writing it): remove it \
         from PENDING / RELEASED_UNCOVERED in {}",
        file!()
    );
    let overlap: Vec<_> = PENDING
        .iter()
        .filter(|marker| RELEASED_UNCOVERED.contains(marker))
        .collect();
    assert!(
        overlap.is_empty(),
        "{overlap:?} is listed as both pending and released"
    );
}

/// A marker a committed golden carries must stay readable: removing a
/// readable marker while a golden holds it is the break the promise forbids
/// (ADR-0127); advancing the readable floor moves its goldens to an
/// expected-refusal set in the same change.
#[test]
fn every_marker_a_golden_carries_is_still_readable() {
    let unreadable: Vec<_> = carried().into_iter().filter(|m| !readable(*m)).collect();
    assert!(
        unreadable.is_empty(),
        "committed goldens carry markers this binary refuses: {unreadable:?}"
    );
}
