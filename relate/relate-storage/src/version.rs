//! Store-version registry (ADR-0127): the single source of truth for the
//! version marker of every durable subsystem — the Parquet manifest's
//! `format_version`, the JSON snapshot's `value_encoding`, the WAL segment
//! magic and the `.rl` bundle superblock magic + `VERSION`. Writers take
//! their current marker from here and readers gate on the readable sets
//! declared here; a future format ADR changes this module and nothing else
//! to declare a new version (ADR-0120 is the first consumer).
//!
//! Every gate — the ADR-0114 unknown-version rejections, the WAL ownership
//! admission, and migrate-on-open — consults the one per-marker
//! [`Classification`]. Detection is the marker the codec loader already
//! decoded: snapshot loaders construct the post-gate [`SnapshotMarker`] at
//! their own readable gate and return it with the decoded state, so
//! detection costs no extra I/O (Decision 2). [`MigrationReport`] records
//! what migrate-on-open rewrote (Decision 8).

mod report;

pub(crate) use report::{annotate_legacy_failure, MigrationReport, Subsystem};

/// How a persisted version marker compares to what this binary writes and
/// can read (ADR-0127 Decision 2). Every version gate and the
/// migrate-on-open decision consult this one classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Classification<T> {
    /// What this binary writes.
    Current,
    /// Readable but older than current: migrate-on-open rewrites it.
    Legacy(T),
    /// Not in the readable set: open fails at the ADR-0114 gate.
    Unreadable(T),
}

/// Snapshot manifest `format_version` facts — codec-neutral (every codec
/// that writes a `manifest.json` gates on them). Compiled unconditionally:
/// the Vortex codec's storage half always writes and reads a manifest
/// (ADR-0665), with or without the Parquet codec (ADR-0105).
pub(crate) mod manifest {
    use super::Classification;

    /// Oldest manifest this binary can load.
    pub(crate) const MIN_READABLE_VERSION: u32 = 1;
    /// What this binary writes while the manifest selects no ontology
    /// object and the codec writes the legacy part encoding — the
    /// experimental codecs only (ADR-0537); the Parquet codec writes the
    /// wide pair (ADR-0553).
    pub(crate) const CURRENT_VERSION: u32 = 3;
    /// What this binary writes when the manifest selects an ontology object
    /// and the codec writes the legacy part encoding (ADR-0120 §5). A v4
    /// manifest is a v3 manifest plus the ontology selection.
    pub(crate) const ONTOLOGY_VERSION: u32 = 4;
    /// What the Parquet codec writes for a store without an ontology
    /// object (ADR-0553): one typed column per promoted property key
    /// (flat scalars of ADR-0534 plus fixed-size-list vector columns) and
    /// a residual tagged-JSON tail carrying unpromoted keys with vectors
    /// in their packed buffer form (ADR-0735). Versions 5/6 carry
    /// element-wise vectors in residual JSON; versions 7/8 carry packed
    /// base64 vectors in residual JSON without promoted vector columns.
    pub(crate) const WIDE_VERSION: u32 = 9;
    /// What the Parquet codec writes when the manifest selects an ontology
    /// object (ADR-0120 §5): a v10 manifest is a v9 manifest plus
    /// `ontology_path`.
    pub(crate) const WIDE_ONTOLOGY_VERSION: u32 = 10;
    /// The wide pair before ADR-0735: readable, rewritten at the next
    /// checkpoint.
    const PRE_PACKED_WIDE_VERSION: u32 = 5;
    const PRE_PACKED_WIDE_ONTOLOGY_VERSION: u32 = 6;
    /// The wide pair before promoted vector columns (ADR-0735): readable,
    /// rewritten at the next checkpoint so vector keys promote to columns.
    const PRE_VECTOR_COL_WIDE_VERSION: u32 = 7;
    const PRE_VECTOR_COL_WIDE_ONTOLOGY_VERSION: u32 = 8;
    /// Every readable version; v1/v2 use the monolithic
    /// `nodes.parquet`/`relationships.parquet` fallback reader (ADR-0005,
    /// pre-ADR-0022 shards), v3/v4 carry the legacy tagged-JSON property
    /// column, v5/v6 wide-column parts with element-wise vectors
    /// (ADR-0534), v7/v8 wide-column parts with packed residual vectors
    /// (ADR-0735), v9/v10 wide-column parts with promoted vector columns.
    pub(crate) const READABLE: &[u32] = &[
        MIN_READABLE_VERSION,
        2,
        CURRENT_VERSION,
        ONTOLOGY_VERSION,
        PRE_PACKED_WIDE_VERSION,
        PRE_PACKED_WIDE_ONTOLOGY_VERSION,
        PRE_VECTOR_COL_WIDE_VERSION,
        PRE_VECTOR_COL_WIDE_ONTOLOGY_VERSION,
        WIDE_VERSION,
        WIDE_ONTOLOGY_VERSION,
    ];

    /// The version a manifest is written with (ADR-0120 §8: the format
    /// follows the content; ADR-0534: the part encoding follows the
    /// codec — the wide pair for a codec that writes wide parts, the
    /// legacy pair for one that does not): the ontology half of each pair
    /// when the manifest selects an ontology object. The width derives
    /// from the codec the writer already knows; the ontology half is the
    /// one content fact, named.
    pub(crate) fn version_for_write(has_ontology: bool, wide: bool) -> u32 {
        match (has_ontology, wide) {
            (true, true) => WIDE_ONTOLOGY_VERSION,
            (false, true) => WIDE_VERSION,
            (true, false) => ONTOLOGY_VERSION,
            (false, false) => CURRENT_VERSION,
        }
    }

    /// Whether a manifest version is the wide pair this binary writes
    /// (ADR-0534, ADR-0735) — the one predicate over it, so the
    /// version-to-encoding mapping lives only in this registry. A previous
    /// manifest that is not (a legacy part encoding, or the wide pair
    /// before packed vectors) makes the next checkpoint rewrite every part,
    /// so the one upgrade leaves no element-wise vector behind.
    /// Parquet-gated: the wide pair is the Parquet codec's, so an
    /// experimental-manifest build without Parquet never reads it.
    #[cfg(parquet_codec)]
    pub(crate) fn writes_wide(version: u32) -> bool {
        matches!(version, WIDE_VERSION | WIDE_ONTOLOGY_VERSION)
    }

    /// Classify a decoded manifest `format_version` against the content it
    /// carries (ADR-0127 Decision 2, ADR-0120 §8). Both pairs this binary
    /// writes are current — the legacy `(3, no ontology)` / `(4, ontology)`
    /// of the experimental codecs (ADR-0537) and the wide pair
    /// [`WIDE_VERSION`] / [`WIDE_ONTOLOGY_VERSION`] the Parquet codec writes
    /// (ADR-0553, ADR-0735; the `(5, 6)` pair before packed vectors is
    /// readable legacy); a
    /// legacy-encoded Parquet store upgrades to the wide pair at its next
    /// checkpoint, never the reverse. Every other readable pair is legacy
    /// and migrate-on-open normalizes it to the content's version.
    pub(crate) fn classify(version: u32, has_ontology: bool) -> Classification<u32> {
        let writes = [
            version_for_write(has_ontology, false),
            version_for_write(has_ontology, true),
        ];
        if writes.contains(&version) {
            Classification::Current
        } else if READABLE.contains(&version) {
            Classification::Legacy(version)
        } else {
            Classification::Unreadable(version)
        }
    }

    /// The ADR-0114 gate for a decoded manifest `format_version`:
    /// classify it and reject an unreadable store with this subsystem's
    /// one unsupported-version error; a readable version comes back as
    /// the [`super::SnapshotMarker`] the loader hands to its caller.
    pub(crate) fn gate(
        version: u32,
        has_ontology: bool,
    ) -> relate_core::Result<super::SnapshotMarker> {
        match classify(version, has_ontology) {
            Classification::Current => Ok(super::SnapshotMarker::Current),
            Classification::Legacy(version) => {
                Ok(super::SnapshotMarker::Legacy(super::LegacyMarker {
                    subsystem: super::Subsystem::Manifest,
                    from: u64::from(version),
                }))
            }
            Classification::Unreadable(version) => Err(unsupported(version)),
        }
    }

    /// The bounds of [`READABLE`] as one value, derived from it (the set is
    /// ascending, and a test pins it contiguous), so the refusal states the
    /// range the gate honors without a second declaration.
    pub(crate) const READABLE_RANGE: std::ops::RangeInclusive<u32> =
        READABLE[0]..=READABLE[READABLE.len() - 1];

    /// The readable range as the refusal states it — the one rendering of
    /// [`READABLE_RANGE`], so the message and its test name the same bounds.
    pub(crate) fn readable_range_text() -> String {
        format!(
            "format versions {} to {}",
            READABLE_RANGE.start(),
            READABLE_RANGE.end()
        )
    }

    /// The one unsupported-version refusal (ADR-0114): the version the
    /// manifest holds and the readable range. A version past the range was
    /// written by a newer release, and the message says so; a version
    /// below it is no version this binary ever read.
    fn unsupported(version: u32) -> relate_core::Error {
        let newest = *READABLE_RANGE.end();
        let range = readable_range_text();
        relate_core::Error::storage(if version > newest {
            format!(
                "unsupported snapshot version {version}: this store was written by a \
                 newer release (this one reads {range}); open it with a newer release"
            )
        } else {
            format!("unsupported snapshot version {version} (this release reads {range})")
        })
    }
}

/// JSON snapshot: `graph.json` `value_encoding`. The envelope has no
/// separate `format_version`; this marker *is* the JSON codec's version
/// dimension (ADR-0127 Decision 1). The persisted shape (`Option<u64>`,
/// absent means encoding 1) is normalized by each load entry, which owns
/// its own absent policy (the JSON codec's is `unwrap_or(ABSENT)`); the
/// registry itself classifies the concrete marker.
pub(crate) mod value_encoding {
    use super::Classification;

    /// The marker vocabulary and the property codec each decodes with
    /// live in the one table a folder codec reads too
    /// ([`relate_model::folder_codec::value_marker`]): ADR-0120 §6's
    /// ontology marker, ADR-0735's packed-vector pair, ADR-0747's uuid
    /// marker, and the pre-packed pair still readable and rewritten at
    /// the next checkpoint.
    pub(crate) use relate_model::folder_codec::value_marker::{
        ABSENT, BYTES_VERSION, CURRENT_VERSION, ONTOLOGY_VERSION, PRE_PACKED_ONTOLOGY_VERSION,
        PRE_PACKED_VERSION, UUID_VERSION,
    };

    /// Every readable marker the Current checks did not claim: the absent
    /// marker, the pre-packed pair (ADR-0735), and the content pair
    /// stamped against other content — each rewritten at the next
    /// checkpoint. The uuid and bytes markers are members of classify's
    /// `writes` set (claimed before this list is consulted), so they are
    /// deliberately not listed here — the list states exactly what it answers, so the
    /// vocabulary has no second spelling.
    pub(crate) const READABLE: &[u64] = &[
        ABSENT,
        PRE_PACKED_VERSION,
        PRE_PACKED_ONTOLOGY_VERSION,
        CURRENT_VERSION,
        ONTOLOGY_VERSION,
    ];

    /// The encoding `graph.json` is written with (ADR-0120 §8: the format
    /// follows the content): [`BYTES_VERSION`] when the content crossed a
    /// byte array (ADR-0915), else [`UUID_VERSION`] when it crossed a
    /// UUID, else [`ONTOLOGY_VERSION`] when it carries the inline ontology
    /// document, else [`CURRENT_VERSION`].
    pub(crate) fn version_for_write(content: WriteContent) -> u64 {
        kind_markers(content)
            .into_iter()
            .find_map(|(present, marker)| present.then_some(marker))
            .unwrap_or(if content.has_ontology {
                ONTOLOGY_VERSION
            } else {
                CURRENT_VERSION
            })
    }

    /// The value-kind markers in priority order, each beside the content
    /// fact that selects it — the one table [`version_for_write`] scans for
    /// the first present kind and [`classify`] reads for its Current set, so
    /// a new kind is one row.
    fn kind_markers(content: WriteContent) -> [(bool, u64); 2] {
        [
            (content.has_bytes, BYTES_VERSION),
            (content.has_uuid, UUID_VERSION),
        ]
    }

    /// The content facts that pick a write marker (ADR-0747, ADR-0915) —
    /// named fields, never adjacent booleans a swapped call could silently
    /// mis-stamp; bytes outrank a UUID, a UUID outranks an ontology (see
    /// [`UUID_VERSION`], [`BYTES_VERSION`]).
    #[derive(Clone, Copy, Default)]
    pub(crate) struct WriteContent {
        pub(crate) has_ontology: bool,
        pub(crate) has_uuid: bool,
        pub(crate) has_bytes: bool,
    }

    /// The current marker for uuid-free content — the one spelling of the
    /// "expected current version" fact, consulted by [`classify`] (the
    /// Current check for the content pair) and by the markdown loader's
    /// absent-marker default (a marker-less vault sidecar is a current
    /// engine's file and cannot carry the `uuid` tag, ADR-0747).
    pub(crate) fn current_for(has_ontology: bool) -> u64 {
        version_for_write(WriteContent {
            has_ontology,
            ..WriteContent::default()
        })
    }

    /// Classify a decoded `value_encoding` marker against the content it
    /// carries. Only the pair the writer emits is current — `(4, no
    /// ontology)` or `(5, ontology)` — and the uuid (6) and bytes (7)
    /// markers are current unconditionally: each declares only that the
    /// file may carry `uuid` (or `bytes`) tags, which every binary that understands the marker decodes, and the
    /// uuid-bearing dimension cannot be probed before decode. Every other
    /// readable pair is legacy and migrate-on-open normalizes it to the
    /// content's version. The caller normalizes its own absent marker
    /// (each load entry states its absent policy once).
    pub(crate) fn classify(marker: u64, has_ontology: bool) -> Classification<u64> {
        // The writes array, exactly as the manifest registry's sibling
        // classify spells it: the content pair plus the uuid marker, one
        // Current set — no early return, no special-case paragraph.
        let current = current_for(has_ontology);
        let written = |m: u64| {
            m == current
                || kind_markers(WriteContent::default())
                    .iter()
                    .any(|&(_, k)| k == m)
        };
        if written(marker) {
            Classification::Current
        } else if READABLE.contains(&marker) {
            Classification::Legacy(marker)
        } else {
            Classification::Unreadable(marker)
        }
    }

    /// The load entries' one two-step resolve: normalize the persisted
    /// marker (the caller's absent policy supplies the default — the
    /// JSON entry's `ABSENT`, the markdown entry's `current_for`), gate
    /// it, and hand back the concrete decode encoding beside the open
    /// report's marker. One spelling of the pair every classic load
    /// performs (ADR-0747).
    pub(crate) fn resolve(
        marker: Option<u64>,
        absent: u64,
        has_ontology: bool,
    ) -> relate_core::Result<(u64, super::SnapshotMarker)> {
        let marker = marker.unwrap_or(absent);
        Ok((marker, gate(marker, has_ontology)?))
    }

    /// The ADR-0114 gate for a decoded `value_encoding` marker: classify
    /// it and reject an unreadable store with this subsystem's one
    /// unsupported-version error, handing back the
    /// [`super::SnapshotMarker`] for the caller's open report. The
    /// caller normalizes absence and keeps its own concrete marker for
    /// decode (its load entry owns that policy) — the gate never hands
    /// back an argument it was just given.
    pub(crate) fn gate(
        marker: u64,
        has_ontology: bool,
    ) -> relate_core::Result<super::SnapshotMarker> {
        match classify(marker, has_ontology) {
            Classification::Current => Ok(super::SnapshotMarker::Current),
            Classification::Legacy(version) => {
                Ok(super::SnapshotMarker::Legacy(super::LegacyMarker {
                    subsystem: super::Subsystem::ValueEncoding,
                    from: version,
                }))
            }
            Classification::Unreadable(other) => Err(relate_core::Error::storage(format!(
                "unsupported graph value encoding: {other}"
            ))),
        }
    }
}

/// What a checkpoint dump stamped (ADR-0747): the report
/// `CheckpointDump` hands back, one typed variant per marker subsystem —
/// so a caller that must name the published marker (the migrate-on-open
/// report) reads the fact, never an `Option` whose `None` encodes a
/// codec identity, never a prediction over a second walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishedMarker {
    /// The Parquet codec's manifest `format_version`.
    ManifestVersion(u32),
    /// The classic codecs' `graph.json` / sidecar `value_encoding`.
    ValueEncoding(u64),
}

impl PublishedMarker {
    /// The stamped marker value, either subsystem.
    pub(crate) fn version(self) -> u64 {
        match self {
            Self::ManifestVersion(v) => u64::from(v),
            Self::ValueEncoding(v) => v,
        }
    }
}

/// WAL: segment identity magic. `MDBWAL01` is de-facto WAL version 1;
/// ADR-0120's `MDBWAL02` is the second readable magic (ADR-0127
/// Decision 5), written on segments created while the store holds an
/// ontology so older binaries fail closed before they could trim an
/// `OntologySet`/`OntologyDrop` record. ADR-0735's packed vector records
/// advance both writers: `MDBWAL03` (no ontology) and `MDBWAL04`
/// (ontology) head every new segment, so an older binary refuses a new
/// segment by magic; `MDBWAL01`/`MDBWAL02` segments stay readable and
/// keep their records, which decode in either vector spelling.
pub(crate) mod wal {
    /// Every WAL segment magic this binary reads, as one typed value —
    /// the single vocabulary behind the scanner's readable gate, the
    /// ontology-op corruption guard, the open-time held default and the
    /// append handle's rotate-before-append rule, so no caller re-splits
    /// the four byte strings into its own predicate.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum SegmentMagic {
        /// `MDBWAL01`: the original magic; readable, never written.
        Plain,
        /// `MDBWAL02`: the ontology magic before ADR-0735; readable,
        /// never written.
        PrePackedOntology,
        /// `MDBWAL03`: heads every new segment whose store holds no
        /// ontology (the registry's current write marker).
        Current,
        /// `MDBWAL04`: heads a segment created while the store holds an
        /// ontology, committed or still pending in the WAL (ADR-0120
        /// §4); the frame layout is unchanged, the magic alone fails
        /// older binaries closed.
        Ontology,
    }

    impl SegmentMagic {
        /// Every readable magic, oldest first.
        pub(crate) const ALL: [SegmentMagic; 4] = [
            SegmentMagic::Plain,
            SegmentMagic::PrePackedOntology,
            SegmentMagic::Current,
            SegmentMagic::Ontology,
        ];

        /// Everything the registry states about this magic, in one
        /// exhaustive match: a fifth magic is one new row here, and a
        /// missing fact is a compile error, not a drifted predicate.
        const fn facts(self) -> MagicFacts {
            match self {
                SegmentMagic::Plain => MagicFacts {
                    bytes: b"MDBWAL01",
                    written: false,
                    holds_ontology: false,
                },
                SegmentMagic::PrePackedOntology => MagicFacts {
                    bytes: b"MDBWAL02",
                    written: false,
                    holds_ontology: true,
                },
                SegmentMagic::Current => MagicFacts {
                    bytes: b"MDBWAL03",
                    written: true,
                    holds_ontology: false,
                },
                SegmentMagic::Ontology => MagicFacts {
                    bytes: b"MDBWAL04",
                    written: true,
                    holds_ontology: true,
                },
            }
        }

        /// The eight bytes that head a segment under this magic.
        pub(crate) const fn bytes(self) -> &'static [u8; 8] {
            self.facts().bytes
        }

        /// The magic a decoded segment header names, `None` for a header
        /// this binary cannot read.
        pub(crate) fn decode(bytes: &[u8; 8]) -> Option<SegmentMagic> {
            Self::ALL.into_iter().find(|magic| magic.bytes() == bytes)
        }

        /// Whether a segment under this magic was created while the store
        /// holds an ontology — the one predicate every ontology-magic
        /// rule consults, so the pre-ADR-0735 ontology magic keeps its
        /// meaning beside the current one.
        pub(crate) fn holds_ontology(self) -> bool {
            self.facts().holds_ontology
        }

        /// Whether this binary writes segments under this magic. Any
        /// other readable magic was written by an older build, which also
        /// reads it: a record appended under it reaches that build
        /// (ADR-0854 §2).
        pub(crate) fn is_written(self) -> bool {
            self.facts().written
        }

        /// The write magic a fresh segment takes for the store's ontology
        /// state (ADR-0120 §4): the write magic whose ontology fact matches
        /// `ontology_held` — the inverse of [`SegmentMagic::holds_ontology`]
        /// over the magics this binary writes.
        pub(crate) fn written_for(ontology_held: bool) -> SegmentMagic {
            Self::ALL
                .into_iter()
                .find(|magic| magic.is_written() && magic.holds_ontology() == ontology_held)
                .expect("the registry writes one magic per ontology state")
        }

        /// Whether a record may be appended under this magic: it is a
        /// write magic, and an ontology op additionally needs an
        /// ontology-holding one (ADR-0120 §4, ADR-0854 §2). The one
        /// admission rule the append handle's rotate-before-append asks.
        pub(crate) fn admits(self, ontology_op: bool) -> bool {
            self.is_written() && (!ontology_op || self.holds_ontology())
        }
    }

    /// The facts [`SegmentMagic::facts`] states per magic.
    struct MagicFacts {
        bytes: &'static [u8; 8],
        written: bool,
        holds_ontology: bool,
    }

    /// The ontology magic's bytes. `pub` (not `pub(crate)`) because the
    /// doc-hidden crate-root re-export hands it to the `relate` crate's
    /// planting fixture, which re-stamps a segment without carrying a
    /// second copy of the byte string; the `wal` module re-exports it for
    /// segment rotation and its tests.
    pub const ONTOLOGY_MAGIC: &[u8; 8] = SegmentMagic::Ontology.bytes();
    /// The magic this binary writes at the head of every new segment whose
    /// store holds no ontology. `pub` (not `pub(crate)`) because the
    /// doc-hidden public `wal::MAGIC` re-export is backed by this
    /// constant.
    pub const CURRENT_MAGIC: &[u8; 8] = SegmentMagic::Current.bytes();

    /// Whether a segment magic is readable — the native-ownership
    /// admission's predicate (ADR-0127 Decision 5), and the same
    /// [`SegmentMagic::decode`] gate the WAL scanner reads its header
    /// through, so they cannot disagree about what a WAL segment is.
    /// Which readable magics this binary also writes is
    /// [`SegmentMagic::is_written`]'s.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn is_readable(magic: &[u8; 8]) -> bool {
        SegmentMagic::decode(magic).is_some()
    }
}

/// Bundle container: superblock magic + `VERSION` (ADR-0074). Frozen for
/// payload changes; bumped only for a true container layout change
/// (ADR-0127 Decision 6).
pub(crate) mod bundle {
    use super::Classification;

    /// Oldest readable superblock magic; also what this binary writes while
    /// the container layout is frozen.
    pub(crate) const MIN_READABLE_MAGIC: &[u8; 8] = b"MDBCLB01";
    /// Oldest readable superblock `VERSION`; also what this binary writes.
    pub(crate) const MIN_READABLE_VERSION: u32 = 1;
    pub(crate) const CURRENT_MAGIC: &[u8; 8] = MIN_READABLE_MAGIC;
    pub(crate) const CURRENT_VERSION: u32 = MIN_READABLE_VERSION;
    /// Every readable (magic, `VERSION`) pair.
    pub(crate) const READABLE: &[(&[u8; 8], u32)] = &[(MIN_READABLE_MAGIC, MIN_READABLE_VERSION)];

    /// Classify a decoded superblock marker as one (magic, `VERSION`) pair
    /// (ADR-0127 Decision 2).
    pub(crate) fn classify(magic: &[u8; 8], version: u32) -> Classification<([u8; 8], u32)> {
        let pair = (*magic, version);
        match pair {
            (m, v) if m == *CURRENT_MAGIC && v == CURRENT_VERSION => Classification::Current,
            (m, v) if READABLE.contains(&(&m, v)) => Classification::Legacy(pair),
            _ => Classification::Unreadable(pair),
        }
    }
}

/// The snapshot marker a codec loader decoded, after its readable gate
/// passed (ADR-0127 Decision 2): the store is at the current format, or at
/// a readable legacy version that migrate-on-open upgrades.
/// Constructed by the codec loader at its own readable gate, where the
/// legacy subsystem is known locally (ADR-0127 Decision 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotMarker {
    Current,
    Legacy(LegacyMarker),
}

/// The legacy half of [`SnapshotMarker`] as one named value: the
/// subsystem whose marker read legacy, and the version it read — the
/// pair never travels as independent scalars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LegacyMarker {
    pub(crate) subsystem: Subsystem,
    pub(crate) from: u64,
}

#[cfg(test)]
#[path = "version/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "version/golden_coverage.rs"]
mod golden_coverage;
