use std::str::FromStr;

use relate_core::{Error, Result};
use serde::{Deserialize, Serialize};

/// Snapshot encoding for store files (ADR-0050). WAL is independent.
///
/// `Default` is the codec for new stores: Parquet when it is compiled in
/// (ADR-0105), JSON otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotCodecKind {
    Parquet,
    Json,
    /// The snapshot is a folder of markdown files (ADR-0406): an
    /// Obsidian-compatible vault read and written by the engine, with
    /// the WAL and the engine sidecar under `.relate/`.
    Markdown,
    /// EXPERIMENTAL (default off, `rkyv-codec`): one zero-copy rkyv
    /// archive. Measurement only until an ADR promotes it.
    Rkyv,
    /// EXPERIMENTAL: node/relationship rows in row-range Vortex shards
    /// (ADR-0665). Installed at runtime by the experiment crate (ADR-0677);
    /// measurement only until the engine-side A/B promotes it.
    Vortex,
    /// The snapshot is a folder of foreign files read and written by a
    /// folder codec the open supplies (ADR-0834), with the WAL and the
    /// engine sidecar under `.relate/`. Internal: the codec's own name
    /// lives in the sidecar, so this kind is never parsed from a name
    /// and is outside [`ALL`](Self::ALL).
    Folder,
}

/// The one-row vocabulary of a codec's absence story
/// ([`SnapshotCodecKind::unavailable_story`]): a Cargo feature enables it,
/// a provenance names where it comes from, a fixed text is the whole
/// story, or it is always compiled. One typed value per codec row, so
/// the renderer ([`SnapshotCodecKind::unavailable_hint`]) never
/// special-cases a codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// `enable the "<name>" feature`.
    Feature(&'static str),
    /// The provenance text, verbatim.
    Provenance(&'static str),
    /// The whole story, verbatim. Constructed only on wasm32, where the
    /// Parquet row's absence is by design and the story is a page's
    /// remedy — the native builds keep the feature row.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    Text(&'static str),
    /// Nothing to enable — the codec is always compiled.
    AlwaysCompiled,
}

impl Default for SnapshotCodecKind {
    fn default() -> Self {
        Self::compiled()[0]
    }
}

impl SnapshotCodecKind {
    /// The codec a newly created store resolves to when no existing store
    /// evidence names one: the caller's explicit request, or [`Self::default`].
    pub(crate) fn created(requested: Option<Self>) -> Self {
        requested.unwrap_or_default()
    }

    /// The codec vocabulary, spelled once (the new-store default
    /// first): [`Self::compiled`] derives its build-dependent slice
    /// from it, the unknown-codec error derives its expected-name
    /// list, and [`FromStr`] derives its name→kind inverse through
    /// [`Self::as_str`]. A new codec edits this table, `as_str`, and a
    /// compile-forced arm in each layout fact ([`Self::wal_dir`],
    /// [`Self::checkpoint_image`], [`Self::engine_dir`],
    /// [`Self::feature_name`], [`Self::unavailable_hint`]).
    pub(crate) const ALL: [Self; 5] = [
        Self::Parquet,
        Self::Json,
        Self::Markdown,
        Self::Rkyv,
        Self::Vortex,
    ];

    /// Whether this codec is compiled into the build. JSON always is;
    /// Parquet needs the `parquet` feature on a non-wasm32 target (ADR-0105);
    /// Vortex needs the experiment crate to have installed its shard codec
    /// through the registry (ADR-0665).
    ///
    /// # Example
    /// ```
    /// use relate_storage::SnapshotCodecKind;
    /// assert!(SnapshotCodecKind::Json.is_compiled());
    /// assert_eq!(
    ///     SnapshotCodecKind::Parquet.is_compiled(),
    ///     SnapshotCodecKind::compiled().contains(&SnapshotCodecKind::Parquet),
    /// );
    /// ```
    pub fn is_compiled(self) -> bool {
        match self {
            Self::Parquet => cfg!(parquet_codec),
            Self::Rkyv => cfg!(rkyv_codec),
            Self::Vortex => super::shard_codec::installed(),
            Self::Json | Self::Markdown | Self::Folder => true,
        }
    }

    /// The Cargo feature that compiles this codec in — the name the
    /// not-compiled error tells the user to enable. Always-compiled
    /// codecs have none, and neither has Vortex: its shard codec arrives
    /// from the experiment crate through the registry, so its install
    /// story rides [`unavailable_hint`](Self::unavailable_hint) instead.
    /// The Vortex provenance arm of [`Self::unavailable_story`]: the
    /// missing step depends on the build — a feature-less build needs
    /// the feature; a feature build has the codec compiled and only the
    /// open opt-in is missing.
    const fn vortex_provenance(self) -> &'static str {
        if cfg!(feature = "vortex-store") {
            "open with the vortex-store opt-in (--vortex-store / RELATE_PREVIEW=vortex-store)"
        } else {
            "build with the \"vortex-store\" cargo feature; the open wiring installs it"
        }
    }

    /// The codec's own one-row story of what a build lacking it should
    /// do — the vocabulary every [`unavailable_hint`] renders from, so no
    /// caller or renderer special-cases a codec — the row is the one
    /// home of a codec's feature name too. Always-compiled codecs
    /// are unreachable behind [`is_compiled`](Self::is_compiled); their
    /// row still answers instead of panicking. On wasm32 the Parquet
    /// codec is absent by design (ADR-0085, ADR-0105) and the reader is a
    /// page, not an embedder: the actionable fix there is republishing
    /// the bundle with a JSON checkpoint, not a Cargo feature.
    pub(crate) const fn unavailable_story(self) -> Unavailable {
        match self {
            Self::Parquet => {
                #[cfg(target_arch = "wasm32")]
                {
                    Unavailable::Text(
                        "the browser (wasm32) build reads JSON or Markdown \
                         checkpoints only — republish the bundle with \
                         `relate clone --to-snapshot-format json SOURCE DEST.rl`",
                    )
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    Unavailable::Feature("parquet")
                }
            }
            Self::Rkyv => Unavailable::Feature("rkyv-codec"),
            Self::Json | Self::Markdown | Self::Folder => Unavailable::AlwaysCompiled,
            Self::Vortex => Unavailable::Provenance(self.vortex_provenance()),
        }
    }

    /// How a build that lacks this codec gets it — the parenthetical of
    /// [`codec_unavailable`](super::codec_unavailable), a pure rendering
    /// of the codec's own [`unavailable_story`] row so no caller
    /// special-cases a codec.
    pub(crate) fn unavailable_hint(self) -> String {
        match self.unavailable_story() {
            Unavailable::Feature(feature) => format!("enable the \"{feature}\" feature"),
            Unavailable::Provenance(provenance) => provenance.to_owned(),
            Unavailable::Text(text) => text.to_owned(),
            Unavailable::AlwaysCompiled => format!("{} is always compiled", self.as_str()),
        }
    }

    /// Every codec compiled into the build, the new-store default first.
    ///
    /// # Example
    /// ```
    /// use relate_storage::SnapshotCodecKind;
    /// let compiled = SnapshotCodecKind::compiled();
    /// assert_eq!(compiled[0], SnapshotCodecKind::default());
    /// assert!(compiled.contains(&SnapshotCodecKind::Json));
    /// assert!(compiled.iter().all(|codec| codec.is_compiled()));
    /// ```
    pub fn compiled() -> &'static [SnapshotCodecKind] {
        // Read live, never frozen at first call: Vortex's shard codec is
        // installed at runtime, so a snapshot taken before the install
        // would contradict `is_compiled`. The set changes only when a
        // runtime codec installs (at most once per build), so the leaked
        // slice is rebuilt only on that change and otherwise reused.
        static LIVE: std::sync::Mutex<&'static [SnapshotCodecKind]> = std::sync::Mutex::new(&[]);
        let mut published = LIVE.lock().expect("compiled codec set");
        // Filtered, not sliced: with more than one optional codec a
        // prefix slice would misreport the build. `ALL`'s order is the
        // new-store preference order, so the filter keeps `[0]` the
        // default.
        let fresh: Vec<SnapshotCodecKind> = Self::ALL
            .iter()
            .copied()
            .filter(|kind| kind.is_compiled())
            .collect();
        if *published != fresh.as_slice() {
            let leaked: &'static [SnapshotCodecKind] = Vec::leak(fresh);
            *published = leaked;
        }
        *published
    }

    /// The codec names as the unknown-codec error spells them —
    /// [`ALL`](Self::ALL) rendered as prose, so the message cannot
    /// drift from the vocabulary.
    fn expected_names() -> String {
        let names: Vec<&str> = Self::ALL.iter().map(|kind| kind.as_str()).collect();
        let (last, rest) = names.split_last().expect("the codec table is never empty");
        format!("{} or {last}", rest.join(", "))
    }

    /// Codec of a manifest without a `codec` field: always Parquet
    /// (ADR-0050 §2), independent of the build's new-store default.
    pub(crate) fn absent() -> Self {
        Self::Parquet
    }

    /// The store-relative directory holding this codec's WAL segments:
    /// `wal/` for the classic codecs, `.relate/wal/` for a markdown
    /// store — the engine sidecar lives under `.relate/` beside the
    /// vault's own files (ADR-0406 §3).
    pub const fn wal_dir(self) -> &'static str {
        match self {
            Self::Parquet | Self::Json | Self::Rkyv | Self::Vortex => "wal",
            Self::Markdown | Self::Folder => super::sidecar::WAL_DIR,
        }
    }

    /// The store-relative file this codec publishes its checkpoint
    /// envelope to: `manifest.json` (Parquet, ADR-0050), `graph.json`
    /// (JSON), and the `.relate/manifest.json` sidecar a markdown
    /// store publishes last (ADR-0406 §3). The classic arms are spelled
    /// through the same constants their writers consult
    /// ([`crate::snapshot::MANIFEST_JSON`], [`super::json::GRAPH_JSON`]),
    /// so every arm of this one typed layout fact derives from the
    /// vocabulary its consumers pin.
    pub const fn checkpoint_image(self) -> &'static str {
        match self {
            Self::Parquet | Self::Rkyv | Self::Vortex => crate::snapshot::MANIFEST_JSON,
            Self::Json => super::json::GRAPH_JSON,
            Self::Markdown | Self::Folder => super::sidecar::MANIFEST,
        }
    }

    /// The store-relative objects a checkpoint of this codec republishes
    /// at the root, [`checkpoint_image`](Self::checkpoint_image) among
    /// them: the JSON and rkyv codecs keep the Parquet-compatible
    /// `manifest.json` envelope beside their payload object.
    pub const fn checkpoint_objects(self) -> &'static [&'static str] {
        match self {
            Self::Parquet => &[crate::snapshot::MANIFEST_JSON],
            Self::Json => &[crate::snapshot::MANIFEST_JSON, super::json::GRAPH_JSON],
            Self::Rkyv => &[crate::snapshot::MANIFEST_JSON, super::GRAPH_RKYV],
            // The payload manifest names the row shards, whose set is
            // dynamic; the static root objects are these two.
            Self::Vortex => &[crate::snapshot::MANIFEST_JSON, super::GRAPH_VORTEX_META],
            Self::Markdown | Self::Folder => &[super::sidecar::MANIFEST],
        }
    }

    /// The store-relative directory holding this codec's engine state:
    /// the markdown codec's hidden `.relate/`, or
    /// `None` — never a sentinel string — for the snapshot-file codecs,
    /// whose engine state lives at the store root. Beside
    /// [`wal_dir`](Self::wal_dir) and [`checkpoint_image`](Self::checkpoint_image):
    /// the one typed layout fact every engine-dir consumer consults.
    pub const fn engine_dir(self) -> Option<&'static str> {
        if self.is_folder_store() {
            Some(super::sidecar::ENGINE_DIR)
        } else {
            None
        }
    }

    /// The compiled codecs whose stores keep their engine state at the
    /// store root ([`engine_dir`](Self::engine_dir) is `None`).
    pub fn compiled_with_root_layout() -> impl Iterator<Item = SnapshotCodecKind> {
        Self::compiled()
            .iter()
            .copied()
            .filter(|codec| codec.engine_dir().is_none())
    }

    /// Whether this codec writes a markdown vault: the built-in markdown
    /// codec only.
    pub const fn writes_vault(self) -> bool {
        matches!(self, Self::Markdown)
    }

    /// Whether this codec's store is a folder of files read and written
    /// by a folder codec (ADR-0834, ADR-0877): the built-in markdown
    /// codec or a codec the open supplies, with the WAL and the engine
    /// sidecar under the hidden `.relate/` rather than a snapshot
    /// container at the store root. The one exhaustive fact every
    /// folder-store question derives from — the engine directory, the
    /// envelope and LSN readers, the pre-lease routing, the sidecar
    /// classification, and a measurement loop's container work.
    pub(crate) const fn is_folder_store(self) -> bool {
        match self {
            Self::Markdown | Self::Folder => true,
            Self::Parquet | Self::Json | Self::Rkyv | Self::Vortex => false,
        }
    }

    /// The noun a folder store's refusals name it by: a markdown vault,
    /// or a folder. Only a folder store's refusals ask.
    pub(crate) const fn store_noun(self) -> &'static str {
        match self {
            Self::Markdown => "markdown vault",
            Self::Folder | Self::Parquet | Self::Json | Self::Rkyv | Self::Vortex => "folder",
        }
    }

    /// Whether this codec's manifest writes the wide-column part pair
    /// (ADR-0553) — the codec half of the manifest's write facts, beside
    /// the registry's decoded-version predicate
    /// (`version::manifest::writes_wide`). The experimental codecs keep
    /// the legacy part encoding (ADR-0537).
    pub(crate) const fn writes_wide_parts(self) -> bool {
        matches!(self, Self::Parquet)
    }

    /// Every compiled codec that writes a snapshot container — the
    /// codecs whose engine state lives at the store root, the set the
    /// layout-asserting suites and the measurement loops iterate: a
    /// folder-store codec keeps its engine state in the `.relate/`
    /// sidecar (ADR-0406 §5), so its stores are not root-layout.
    pub fn compiled_snapshot_containers() -> impl Iterator<Item = SnapshotCodecKind> {
        Self::compiled()
            .iter()
            .copied()
            .filter(|kind| !kind.is_folder_store())
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Parquet => "parquet",
            Self::Json => "json",
            Self::Markdown => "markdown",
            Self::Rkyv => "rkyv",
            Self::Vortex => "vortex",
            Self::Folder => "folder",
        }
    }

    pub fn parse_name(s: &str) -> Result<Self> {
        s.parse()
    }

    /// The built-in codec `name` spells — every name the codec parse
    /// takes ([`ALL`](Self::ALL)) plus the internal folder kind's, in the
    /// parse's own normalization — so no spelling of a built-in passes as
    /// a foreign name: the names a codec extension's format may never
    /// claim (ADR-0834 §2). Doc-hidden: the CLI's extension registry and
    /// install pre-flight ask it, not an embedder.
    ///
    /// # Example
    /// ```
    /// use relate_storage::SnapshotCodecKind;
    /// assert_eq!(SnapshotCodecKind::builtin_named(" JSON "), Some(SnapshotCodecKind::Json));
    /// assert_eq!(SnapshotCodecKind::builtin_named("Folder"), Some(SnapshotCodecKind::Folder));
    /// assert_eq!(SnapshotCodecKind::builtin_named("lines"), None);
    /// ```
    #[doc(hidden)]
    pub fn builtin_named(name: &str) -> Option<Self> {
        Self::named_in(Self::ALL.into_iter().chain([Self::Folder]), name)
    }

    /// The kind among `kinds` whose [`as_str`](Self::as_str) `name`
    /// spells, normalized the one way every codec name is (trimmed,
    /// ASCII-lowercased).
    fn named_in(kinds: impl IntoIterator<Item = Self>, name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        kinds.into_iter().find(|kind| kind.as_str() == name)
    }
}

impl FromStr for SnapshotCodecKind {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        // The inverse of `as_str`, derived from the one vocabulary table:
        // `ALL` searched by `as_str`, so a fourth codec edits the table
        // and `as_str` alone and this parse follows — no second name
        // match to keep in lockstep. The error quotes the caller's
        // original spelling.
        Self::named_in(Self::ALL, s).ok_or_else(|| {
            Error::storage(format!(
                "unknown snapshot codec '{s}' (expected {})",
                Self::expected_names(),
            ))
        })
    }
}

impl std::fmt::Display for SnapshotCodecKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::SnapshotCodecKind;

    #[test]
    fn root_layout_codecs_keep_no_engine_dir_and_only_markdown_writes_a_vault() {
        assert!(SnapshotCodecKind::compiled_with_root_layout().all(|c| c.engine_dir().is_none()));
        assert!(!SnapshotCodecKind::compiled_with_root_layout()
            .any(|c| c == SnapshotCodecKind::Markdown || c == SnapshotCodecKind::Folder));
        for kind in SnapshotCodecKind::compiled() {
            assert_eq!(kind.writes_vault(), *kind == SnapshotCodecKind::Markdown);
        }
    }

    /// Every spelling the codec parse takes as a built-in — and the
    /// folder kind's, in the same normalization — is a built-in; the
    /// folder kind still never parses.
    #[test]
    fn every_spelling_of_a_builtin_is_a_builtin() {
        for (spelling, kind) in [
            ("json", SnapshotCodecKind::Json),
            (" JSON ", SnapshotCodecKind::Json),
            ("Markdown", SnapshotCodecKind::Markdown),
            ("folder", SnapshotCodecKind::Folder),
            ("Folder", SnapshotCodecKind::Folder),
            (" folder", SnapshotCodecKind::Folder),
            ("FOLDER\t", SnapshotCodecKind::Folder),
        ] {
            assert_eq!(
                SnapshotCodecKind::builtin_named(spelling),
                Some(kind),
                "{spelling:?}"
            );
        }
        for kind in SnapshotCodecKind::ALL {
            assert_eq!(SnapshotCodecKind::builtin_named(kind.as_str()), Some(kind));
        }
        assert_eq!(SnapshotCodecKind::builtin_named("lines"), None);
        assert_eq!(SnapshotCodecKind::builtin_named("folders"), None);
        assert!("folder".parse::<SnapshotCodecKind>().is_err());
    }
}
