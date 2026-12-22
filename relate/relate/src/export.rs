//! Export a store's committed state as a `.rl` container image (ADR-0935):
//! the reverse of the clone grammar, through the same publish path.

use relate_storage::export_bundle_image;

use crate::publish::{publish_into_vfs, resolve_dest_publish};
use crate::{CloneOptions, Database, Result};

impl Database {
    /// Export the store's committed state as the exact bytes of a `.rl`
    /// single-file bundle (ADR-0935).
    ///
    /// The cut is the one [`Database::clone`] takes: `publish_cut` under
    /// the publication read guard, reading the WAL LSN and the graph's
    /// commit timestamp together, published into a fresh in-memory
    /// [`BundleVfs`] instead of a host path and read back out as the
    /// container image. There is no second encoder — the bytes are the
    /// same container `clone` writes — and the destination codec is the
    /// one [`Database::clone`] resolves: the source store's own codec,
    /// with the markdown body-property inheritance a clone applies
    /// (ADR-0163, ADR-0460), never a transcode. A source that commits
    /// `relate.yaml` naming its codec (`folder.codec: markdown`,
    /// ADR-0896) therefore exports an image whose config and checkpoint
    /// name the same codec, and the exporting build's
    /// [`Database::open_bundle_bytes`] decodes what it exported — a codec
    /// the source holds is one this build compiled. A store opened through
    /// a provider-resolved folder codec refuses: a `.rl` image cannot
    /// carry that codec, exactly as a clone into a folder destination
    /// refuses. Commits after the last checkpoint are in the image (the
    /// cut's checkpoint dumps the live graph, not the last on-disk
    /// snapshot), and the image carries no WAL tail, so
    /// its next commit is the loaded LSN plus one. An open explicit
    /// transaction is excluded and does not refuse: its writes stay
    /// staged, so the export is the last committed state. A poisoned or
    /// unhealthy store, and a committed config that does not read and
    /// parse (ADR-0719), refuse. The method mutates nothing and
    /// compiles on every target.
    ///
    /// ```
    /// let dir = tempfile::tempdir().unwrap();
    /// let writer = relate::Database::open(dir.path().join("store").to_str().unwrap()).unwrap();
    /// writer.connect().unwrap().query("CREATE (:Tracked)").unwrap();
    /// let bytes = writer.export_bundle().unwrap();
    /// let view =
    ///     relate::Database::open_bundle_bytes(&bytes, relate::OpenOptions::default()).unwrap();
    /// let rows = view
    ///     .connect()
    ///     .unwrap()
    ///     .query("MATCH (n:Tracked) RETURN count(n) AS n")
    ///     .unwrap();
    /// assert_eq!(rows.rows[0][0].as_int(), Some(1));
    /// # Ok::<(), relate::Error>(())
    /// ```
    pub fn export_bundle(&self) -> Result<Vec<u8>> {
        // The clone's own destination resolution: export is "clone to
        // bytes", so its codec and codec configuration are the ones a
        // default `clone` would publish — never a second spelling.
        let (codec, codec_config) = resolve_dest_publish(&CloneOptions::default(), self)?;
        export_bundle_image(|vfs| publish_into_vfs(self, vfs, "export", codec, codec_config))
    }
}
