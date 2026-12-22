use super::report::with_version_context;
use super::*;
use relate_core::Error;

#[cfg(parquet_codec)]
#[test]
fn manifest_classification() {
    assert_eq!(manifest::classify(1, false), Classification::Legacy(1));
    assert_eq!(manifest::classify(2, false), Classification::Legacy(2));
    // The format follows the content (ADR-0120 §8): only the pair the
    // writer emits is current.
    assert_eq!(
        manifest::classify(manifest::CURRENT_VERSION, false),
        Classification::Current
    );
    assert_eq!(
        manifest::classify(manifest::ONTOLOGY_VERSION, true),
        Classification::Current
    );
    // Readable but content-mismatched: migrate-on-open normalizes to the
    // content's version.
    assert_eq!(
        manifest::classify(manifest::CURRENT_VERSION, true),
        Classification::Legacy(manifest::CURRENT_VERSION)
    );
    assert_eq!(
        manifest::classify(manifest::ONTOLOGY_VERSION, false),
        Classification::Legacy(manifest::ONTOLOGY_VERSION)
    );
    // Both write pairs are current (ADR-0534, ADR-0818): legacy and wide,
    // with and without ontology.
    assert_eq!(manifest::classify(3, false), Classification::Current);
    assert_eq!(manifest::classify(4, true), Classification::Current);
    assert_eq!(manifest::classify(9, false), Classification::Current);
    assert_eq!(manifest::classify(10, true), Classification::Current);
    // Earlier wide pairs (5/6 before ADR-0735, 7/8 before ADR-0818) stay
    // readable; migrate-on-open rewrites them.
    assert_eq!(manifest::classify(5, false), Classification::Legacy(5));
    assert_eq!(manifest::classify(6, true), Classification::Legacy(6));
    assert_eq!(manifest::classify(7, false), Classification::Legacy(7));
    assert_eq!(manifest::classify(8, true), Classification::Legacy(8));
    // Content-mismatched pairs are readable legacy: a wide manifest
    // selecting no ontology, an ontology-less wide one, and the crossed
    // pairs.
    assert_eq!(manifest::classify(5, true), Classification::Legacy(5));
    assert_eq!(manifest::classify(6, false), Classification::Legacy(6));
    assert_eq!(manifest::classify(7, true), Classification::Legacy(7));
    assert_eq!(manifest::classify(8, false), Classification::Legacy(8));
    assert_eq!(manifest::classify(9, true), Classification::Legacy(9));
    assert_eq!(manifest::classify(10, false), Classification::Legacy(10));
    assert_eq!(
        manifest::classify(11, false),
        Classification::Unreadable(11)
    );
    assert_eq!(manifest::classify(11, true), Classification::Unreadable(11));
    assert_eq!(
        manifest::classify(99, false),
        Classification::Unreadable(99)
    );
}

#[test]
fn value_encoding_classification_reads_the_concrete_marker() {
    // The load entries normalize their own absent markers (ADR-0127
    // Decision 1): classify reads the concrete version. Encoding 1 is
    // readable, legacy.
    assert_eq!(
        value_encoding::classify(value_encoding::ABSENT, false),
        Classification::Legacy(value_encoding::ABSENT)
    );
    assert_eq!(
        value_encoding::classify(value_encoding::CURRENT_VERSION, false),
        Classification::Current
    );
    // The format follows the content (ADR-0120 §8): encoding 3 is current
    // only with the inline ontology, encoding 2 only without it.
    assert_eq!(
        value_encoding::classify(value_encoding::ONTOLOGY_VERSION, true),
        Classification::Current
    );
    assert_eq!(
        value_encoding::classify(value_encoding::ONTOLOGY_VERSION, false),
        Classification::Legacy(value_encoding::ONTOLOGY_VERSION)
    );
    assert_eq!(
        value_encoding::classify(value_encoding::CURRENT_VERSION, true),
        Classification::Legacy(value_encoding::CURRENT_VERSION)
    );
    // The uuid marker (ADR-0747) is current unconditionally: it
    // declares only that the file may carry uuid tags, and the
    // uuid-bearing dimension cannot be probed before decode.
    assert_eq!(
        value_encoding::classify(value_encoding::UUID_VERSION, false),
        Classification::Current
    );
    assert_eq!(
        value_encoding::classify(value_encoding::UUID_VERSION, true),
        Classification::Current
    );
    // Encodings 2 and 3 predate the packed vector spelling (ADR-0735):
    // readable, rewritten at the next checkpoint.
    assert_eq!(
        value_encoding::classify(2, false),
        Classification::Legacy(2)
    );
    assert_eq!(value_encoding::classify(3, true), Classification::Legacy(3));
    // The first marker past the registry's declared vocabulary —
    // derived, never hand-written beside its own expectation.
    let unknown = value_encoding::BYTES_VERSION + 1;
    assert_eq!(
        value_encoding::classify(unknown, false),
        Classification::Unreadable(unknown)
    );
    assert_eq!(
        value_encoding::classify(unknown, true),
        Classification::Unreadable(unknown)
    );
}

#[test]
fn value_encoding_gate_hands_back_the_open_report_marker() {
    // The gate hands back the open report's marker only — the caller
    // keeps the concrete marker it normalized for decode (ADR-0120 §8).
    let marker = value_encoding::gate(value_encoding::ONTOLOGY_VERSION, true).unwrap();
    assert_eq!(marker, SnapshotMarker::Current);

    let marker = value_encoding::gate(value_encoding::CURRENT_VERSION, false).unwrap();
    assert_eq!(marker, SnapshotMarker::Current);

    // A marker-4 store is Current whatever the ontology probe says
    // (ADR-0747).
    for has_ontology in [false, true] {
        let marker = value_encoding::gate(value_encoding::UUID_VERSION, has_ontology).unwrap();
        assert_eq!(marker, SnapshotMarker::Current);
    }
}

/// The typed segment magic: the four byte strings decode to their
/// variants and no others, the ontology and written predicates are the
/// registry's (ADR-0120 §4, ADR-0735, ADR-0854 §2), and the on-disk bytes
/// stay `MDBWAL01`..`MDBWAL04`.
#[test]
fn segment_magic_is_the_one_typed_vocabulary() {
    use wal::SegmentMagic as M;
    assert_eq!(
        M::ALL.map(|magic| magic.bytes()),
        [b"MDBWAL01", b"MDBWAL02", b"MDBWAL03", b"MDBWAL04"]
    );
    for magic in M::ALL {
        assert_eq!(M::decode(magic.bytes()), Some(magic));
    }
    assert_eq!(M::decode(b"MDBWAL05"), None);
    // Ontology-holding: the pre-ADR-0735 magic keeps its meaning.
    assert_eq!(M::ALL.map(M::holds_ontology), [false, true, false, true]);
    // Written by this binary: only the two ADR-0735 write magics.
    assert_eq!(M::ALL.map(M::is_written), [false, false, true, true]);
    // The admission rule: a write magic admits any record, an ontology
    // op needs an ontology-holding one, an older binary's admits nothing.
    assert_eq!(
        M::ALL.map(|magic| (magic.admits(false), magic.admits(true))),
        [(false, false), (false, false), (true, false), (true, true)]
    );
    // The public byte constants are the variants' own bytes.
    assert_eq!(wal::CURRENT_MAGIC, M::Current.bytes());
    assert_eq!(wal::ONTOLOGY_MAGIC, M::Ontology.bytes());
}

#[test]
fn wal_magic_readability_is_the_typed_decode() {
    // Every typed magic is readable (the current pair, and the pre-ADR-0735
    // pair that is never written); `MDBWAL05` is the still-future magic
    // that fails closed.
    for magic in wal::SegmentMagic::ALL {
        assert!(wal::is_readable(magic.bytes()));
    }
    assert!(!wal::is_readable(b"MDBWAL05"));
}

#[test]
fn bundle_classification_checks_magic_and_version_as_a_pair() {
    assert_eq!(
        bundle::classify(bundle::CURRENT_MAGIC, bundle::CURRENT_VERSION),
        Classification::Current
    );
    // A newer VERSION under the current magic is unreadable.
    assert_eq!(
        bundle::classify(bundle::CURRENT_MAGIC, 2),
        Classification::Unreadable((*bundle::CURRENT_MAGIC, 2))
    );
    // A foreign magic is unreadable even at a known VERSION.
    assert_eq!(
        bundle::classify(b"MDBCLB02", 1),
        Classification::Unreadable((*b"MDBCLB02", 1))
    );
}

#[test]
fn annotate_legacy_failure_names_the_version_only_for_legacy_markers() {
    let value_encoding = annotate_legacy_failure(
        Error::storage("failed to parse graph JSON: corrupt"),
        SnapshotMarker::Legacy(super::LegacyMarker {
            subsystem: Subsystem::ValueEncoding,
            from: 1,
        }),
    );
    assert_eq!(
        value_encoding.to_string(),
        "storage error: failed to parse graph JSON: corrupt (store snapshot is at value_encoding 1)"
    );

    #[cfg(parquet_codec)]
    {
        let manifest = annotate_legacy_failure(
            Error::io("missing shard"),
            SnapshotMarker::Legacy(super::LegacyMarker {
                subsystem: Subsystem::Manifest,
                from: 2,
            }),
        );
        assert_eq!(
            manifest.to_string(),
            "io error: missing shard (store snapshot is at manifest version 2)"
        );
    }

    // A current store keeps its error verbatim.
    let current = annotate_legacy_failure(Error::storage("boom"), SnapshotMarker::Current);
    assert_eq!(current, Error::storage("boom"));
}

#[test]
fn migration_report_records_the_one_migration() {
    let mut report = MigrationReport::default();
    assert_eq!(report.migration(), None);
    assert_eq!(report.to_string(), "no migration recorded");
    // Display prints the recorded pair — the ontology half a single
    // per-subsystem constant could never know.
    report.record(
        Subsystem::ValueEncoding,
        1,
        value_encoding::ONTOLOGY_VERSION,
    );
    assert_eq!(
        report.migration(),
        Some((
            Subsystem::ValueEncoding,
            1,
            value_encoding::ONTOLOGY_VERSION
        ))
    );
    assert_eq!(report.to_string(), "value_encoding 1→5");

    // A store's snapshot is one codec's marker, so a second record never
    // comes; should one anyway, it replaces — there is no list.
    #[cfg(parquet_codec)]
    {
        report.record(
            Subsystem::Manifest,
            1,
            u64::from(manifest::WIDE_ONTOLOGY_VERSION),
        );
        assert_eq!(
            report.migration(),
            Some((
                Subsystem::Manifest,
                1,
                u64::from(manifest::WIDE_ONTOLOGY_VERSION)
            ))
        );
        assert_eq!(report.to_string(), "manifest 1→10");
    }
}

#[test]
fn manifest_pairs_follow_the_codec_family_and_the_content() {
    // Parquet publishes the wide pair (ADR-0553), the experimental codecs
    // the legacy pair (ADR-0537); the ontology half follows the content
    // (ADR-0120 §8). Each dump reports its manifest's own stamped value
    // (ADR-0747), and the pairing is asserted where it derives — through
    // the codec's own width row.
    #[cfg(parquet_codec)]
    {
        use crate::codec::SnapshotCodecKind;
        let wide = SnapshotCodecKind::Parquet.writes_wide_parts();
        assert!(wide, "the Parquet codec writes wide parts");
        assert_eq!(
            manifest::version_for_write(false, wide),
            manifest::WIDE_VERSION
        );
        assert_eq!(
            manifest::version_for_write(true, wide),
            manifest::WIDE_ONTOLOGY_VERSION
        );
    }
    #[cfg(rkyv_codec)]
    {
        use crate::codec::SnapshotCodecKind;
        // The experimental codec keeps the legacy pair: its own width row
        // answers false.
        let legacy = SnapshotCodecKind::Rkyv.writes_wide_parts();
        assert!(!legacy, "the experimental codec writes legacy parts");
        assert_eq!(
            manifest::version_for_write(false, legacy),
            manifest::CURRENT_VERSION
        );
    }
}

#[test]
fn version_context_preserves_the_error_variant_without_a_doubled_prefix() {
    let storage = with_version_context(
        Error::storage("failed to parse graph JSON: corrupt"),
        format_args!("store snapshot is at value_encoding 1"),
    );
    assert!(matches!(storage, Error::Storage(_)));
    let text = storage.to_string();
    assert_eq!(
        text,
        "storage error: failed to parse graph JSON: corrupt (store snapshot is at value_encoding 1)"
    );
    assert_eq!(text.matches("storage error:").count(), 1, "{text}");

    let io = with_version_context(
        Error::io("missing shard"),
        format_args!("manifest version 2"),
    );
    assert!(matches!(io, Error::Io(_)));
    assert_eq!(
        io.to_string(),
        "io error: missing shard (manifest version 2)"
    );

    // Variants without a free-text payload pass through untouched.
    let conflict = with_version_context(Error::Conflict, format_args!("manifest version 2"));
    assert_eq!(conflict, Error::Conflict);
}

/// The unsupported-version refusal names what the store holds and what this
/// binary reads, and tells a too-new store from an unreadable one: a store
/// past the readable range was written by a newer release (open it with
/// one), a value below it is no version this binary ever read.
#[test]
fn unsupported_manifest_version_names_the_readable_range() {
    let (oldest, newest) = (
        *manifest::READABLE_RANGE.start(),
        *manifest::READABLE_RANGE.end(),
    );
    let range = manifest::readable_range_text();
    assert_eq!(range, format!("format versions {oldest} to {newest}"));

    let too_new = manifest::gate(newest + 1, false).unwrap_err();
    assert!(matches!(&too_new, Error::Storage(_)), "{too_new}");
    assert_eq!(
        too_new.to_string(),
        format!(
            "storage error: unsupported snapshot version {}: this store was written by a \
             newer release (this one reads {range}); open it with a newer release",
            newest + 1
        )
    );

    let below = manifest::gate(oldest - 1, false).unwrap_err();
    assert!(matches!(&below, Error::Storage(_)), "{below}");
    assert_eq!(
        below.to_string(),
        format!(
            "storage error: unsupported snapshot version {} (this release reads {range})",
            oldest - 1
        )
    );
}

/// The stated range is the readable set: the set is ascending and gap-free, so
/// the range derived from its ends names exactly what the gate reads.
#[test]
fn the_readable_range_is_exactly_the_readable_set() {
    assert_eq!(
        manifest::READABLE.to_vec(),
        manifest::READABLE_RANGE.collect::<Vec<u32>>()
    );
}
