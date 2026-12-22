use relate_core::Result;

use super::folder::FolderOpen;
use super::markdown;
use super::open_config::CodecOpenConfig;
use super::SnapshotCodecKind;
use crate::StoreTarget;

#[derive(Clone, Debug)]
pub(crate) enum FolderBinding {
    Unbound,
    Bound(FolderOpen),
}

#[derive(Clone, Debug)]
pub(crate) enum TargetCodec {
    Parquet,
    Json,
    Rkyv,
    Vortex,
    Markdown(FolderOpen),
    Folder(FolderBinding),
}

impl TargetCodec {
    pub(crate) fn from_kind(kind: SnapshotCodecKind) -> Self {
        match kind {
            SnapshotCodecKind::Parquet => Self::Parquet,
            SnapshotCodecKind::Json => Self::Json,
            SnapshotCodecKind::Rkyv => Self::Rkyv,
            SnapshotCodecKind::Vortex => Self::Vortex,
            SnapshotCodecKind::Markdown => Self::Markdown(markdown::builtin(None)),
            SnapshotCodecKind::Folder => Self::Folder(FolderBinding::Unbound),
        }
    }

    pub(crate) fn kind(&self) -> SnapshotCodecKind {
        match self {
            Self::Parquet => SnapshotCodecKind::Parquet,
            Self::Json => SnapshotCodecKind::Json,
            Self::Rkyv => SnapshotCodecKind::Rkyv,
            Self::Vortex => SnapshotCodecKind::Vortex,
            Self::Markdown(_) => SnapshotCodecKind::Markdown,
            Self::Folder(_) => SnapshotCodecKind::Folder,
        }
    }

    pub(crate) fn folder(&self) -> Option<&FolderOpen> {
        match self {
            Self::Markdown(open) | Self::Folder(FolderBinding::Bound(open)) => Some(open),
            Self::Parquet
            | Self::Json
            | Self::Rkyv
            | Self::Vortex
            | Self::Folder(FolderBinding::Unbound) => None,
        }
    }

    pub(crate) fn fork(&self) -> Self {
        match self {
            Self::Markdown(open) => Self::Markdown(open.fork()),
            Self::Folder(FolderBinding::Bound(open)) => {
                Self::Folder(FolderBinding::Bound(open.fork()))
            }
            Self::Parquet
            | Self::Json
            | Self::Rkyv
            | Self::Vortex
            | Self::Folder(FolderBinding::Unbound) => self.clone(),
        }
    }
}

impl StoreTarget {
    pub(crate) fn settle_codec(&mut self, codec: SnapshotCodecKind) {
        self.codec = TargetCodec::from_kind(codec);
    }

    /// Install codec-specific open-time configuration ([`CodecOpenConfig`]).
    pub fn with_codec_config(mut self, config: CodecOpenConfig) -> Result<Self> {
        config.validate()?;
        config.ensure_matches(self.codec.kind())?;
        self.codec = match config {
            CodecOpenConfig::MarkdownBodies(bodies) => {
                TargetCodec::Markdown(markdown::builtin(Some(bodies)))
            }
            CodecOpenConfig::Folder(open) => TargetCodec::Folder(FolderBinding::Bound(open)),
        };
        Ok(self)
    }

    /// The folder open this store reads and writes its files through.
    pub fn folder(&self) -> Option<&FolderOpen> {
        self.codec.folder()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::markdown::MarkdownBodyProperties;
    use crate::{memory_store_with_codec, MemoryVfs};
    use std::sync::Arc;

    #[test]
    fn target_codec_enforces_folder_open_pairing() {
        let json = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
        assert_eq!(json.snapshot_codec(), SnapshotCodecKind::Json);
        assert!(json.folder().is_none());
        let err = json
            .with_codec_config(CodecOpenConfig::MarkdownBodies(
                MarkdownBodyProperties::default(),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("not markdown"), "{err}");

        let md = memory_store_with_codec(SnapshotCodecKind::Markdown).unwrap();
        assert_eq!(md.snapshot_codec(), SnapshotCodecKind::Markdown);
        assert!(md.folder().is_some());
        let forked = md.with_forked_folder();
        assert!(forked.folder().is_some());

        let vfs: Arc<dyn crate::Vfs> = Arc::new(MemoryVfs::new());
        let unbound = StoreTarget::from_vfs_with_codec(vfs, SnapshotCodecKind::Folder).unwrap();
        assert_eq!(unbound.snapshot_codec(), SnapshotCodecKind::Folder);
        assert!(unbound.folder().is_none());
        let err = unbound
            .with_codec_config(CodecOpenConfig::MarkdownBodies(
                MarkdownBodyProperties::default(),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("not markdown"), "{err}");
    }
}
