//! Copy a database between any two stores at the LSN visible on a read-only
//! open (ADR-0156, ADR-0282).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::publish::{
    empty_created, publish_into, publish_into_vfs, resolve_dest_publish, uri_path,
};
use crate::{Connection, Database, Error, OpenMode, OpenOptions, Result, SnapshotCodecKind};

/// What a clone reads from the source. The source is always opened read-only
/// and does not follow; the destination WAL is always the fresh empty WAL
/// published with the checkpoint.
#[derive(Debug, Clone, Default)]
pub struct CloneOptions {
    /// Source WAL directory. `None` uses `<source>/wal`. Valid only for a
    /// native directory source: a `.rl` bundle embeds its WAL, so a `wal_dir`
    /// naming a bundle source is rejected (ADR-0160, ADR-0282).
    pub wal_dir: Option<PathBuf>,
    /// Destination snapshot codec (ADR-0163). `None` (the default) keeps the
    /// source's codec; `Some(kind)` transcodes the published checkpoint to
    /// `kind`. A codec not compiled into this build is [`Error::Storage`]
    /// raised before the destination is created.
    pub to_snapshot_format: Option<SnapshotCodecKind>,
    /// The markdown vault's body-property configuration (ADR-0460) for a
    /// markdown destination: the published checkpoint renders node files
    /// with it and the destination sidecar records it, so later opens need
    /// no flag. `None` (the default) keeps the source's recorded
    /// configuration when the source is a markdown store. A set
    /// configuration on a non-markdown destination is [`Error::Semantic`]
    /// raised before the destination is created.
    pub markdown_body_properties: Option<crate::MarkdownBodyProperties>,
}

const SOURCE_STORE: &str = "clone source must be a native directory or .rl bundle path";
const DEST_STORE: &str = "clone destination must be a native directory or .rl bundle path";

impl Database {
    /// Copy a database into a new store (ADR-0156, ADR-0282).
    ///
    /// The format of each side is inferred from its path — a `.rl` suffix
    /// names a single-file bundle, anything else a native directory, the
    /// same classification [`Database::open`] applies — so the full
    /// dir/`.rl` matrix is covered with no format flag. Opens `source`
    /// frozen and read-only (the ADR-0136 safe path), then publishes that
    /// graph into a new `dest` with an empty WAL. The destination keeps the
    /// source's snapshot codec unless [`CloneOptions::to_snapshot_format`]
    /// names another (ADR-0163); a requested codec this build does not
    /// include is [`Error::Storage`] before `dest` is created. The source is
    /// not written and later commits are not followed. [`CloneOptions`]
    /// names the source WAL of a directory source; with a `.rl` source
    /// `wal_dir` is [`Error::Storage`] — a bundle embeds its WAL. `:memory:`
    /// is refused on both sides; a writer-held `.rl` source fails with
    /// [`Error::Locked`]. `dest` must not already exist (exclusive create,
    /// ADR-0161); a failure after `dest` is created removes it. The next
    /// commit on the clone is the loaded LSN plus one.
    pub fn clone(source: &str, dest: &str, opts: CloneOptions) -> Result<()> {
        if relate_storage::is_memory_uri(source) {
            return Err(Error::storage(SOURCE_STORE));
        }
        reject_non_store_file(source)?;
        let source_db = Database::open_with(source, clone_source_options(dest, &opts)?)?;
        publish_clone(&source_db, dest, &opts)
    }

    /// Copy the database a `.rl` bundle's bytes carry into a new store
    /// (ADR-0282, ADR-0835): `bytes` are the exact contents of a `.rl`
    /// single-file bundle — a downloaded file, an attachment, an
    /// in-process buffer — opened in memory as [`Database::clone`]'s
    /// frozen source (read-only, snapshot loaded, in-bundle WAL replayed)
    /// and published into `dest` by the same machinery. The bytes are
    /// untrusted input and are treated exactly as a host file's bytes
    /// are: the container, its embedded WAL, and any committed config all
    /// validate before the destination is created, and a failure removes
    /// what the clone created. `dest` follows [`Database::clone`]'s
    /// contract exactly — suffix-inferred format, exclusive create
    /// (ADR-0161), the source codec kept unless
    /// [`CloneOptions::to_snapshot_format`] names another, failure
    /// cleanup, next commit at the loaded LSN plus one. `wal_dir` is
    /// [`Error::Storage`] — a bundle embeds its WAL — and `:memory:` is
    /// refused on `dest`.
    ///
    /// ```
    /// let dir = tempfile::tempdir().unwrap();
    /// let bundle = dir.path().join("backup.rl");
    /// let writer = relate::Database::open(bundle.to_str().unwrap()).unwrap();
    /// writer.connect().unwrap().query("CREATE (:Tracked)").unwrap();
    /// drop(writer);
    /// let bytes = std::fs::read(&bundle).unwrap();
    /// let dest = dir.path().join("clone");
    /// relate::Database::clone_from_bytes(&bytes, dest.to_str().unwrap(), relate::CloneOptions::default()).unwrap();
    /// let clone = relate::Database::open(dest.to_str().unwrap()).unwrap();
    /// let rows = clone.connect().unwrap().query("MATCH (n:Tracked) RETURN count(n) AS n").unwrap();
    /// assert_eq!(rows.rows[0][0].as_int(), Some(1));
    /// # Ok::<(), relate::Error>(())
    /// ```
    #[cfg(not(target_arch = "wasm32"))]
    pub fn clone_from_bytes(bytes: &[u8], dest: &str, opts: CloneOptions) -> Result<()> {
        let source_db =
            Database::open_bundle_bytes_inner(bytes, clone_source_options(dest, &opts)?)?;
        publish_clone(&source_db, dest, &opts)
    }

    /// Copy the database a `.rl` bundle's bytes carry into a new store on a
    /// caller-supplied [`relate_storage::Vfs`] (ADR-0836): the
    /// clone-from-bytes grammar with the destination a VFS the caller
    /// prepared — wasm32's OPFS slot pool (ADR-0145; the
    /// `RelateDb.cloneBundle` spelling, REL8-3068) —
    /// instead of a host path, and return the opened clone with its one
    /// connection: `open` is the destination store's own open request
    /// (the handle's knobs and mode; a `snapshot_codec` that names a
    /// codec other than the one the clone publishes — the kept one or
    /// the `to_snapshot_format` override — is `Error::Storage`, and the
    /// clone opens in the codec it published). The
    /// source opens exactly as [`Database::clone_from_bytes`]'s does
    /// (frozen, read-only, container and embedded WAL validated before
    /// anything is created), and the publish follows
    /// `Database::clone`'s contract: the source codec kept unless
    /// [`CloneOptions::to_snapshot_format`] names another, the markdown
    /// body-property inheritance, and the committed config carried. The
    /// create-exclusive contract (ADR-0161) is spelled for a pool: the
    /// destination VFS must be **empty** — any entry at all refuses as
    /// `clone destination already exists` before a byte is written —
    /// and a failure after the publish started, or after the clone's
    /// own open or session failed, empties the VFS back before the
    /// error returns, so the caller sees either the opened store or a
    /// reusable destination, never a stranded one. The next commit on
    /// the clone is the loaded LSN plus one.
    ///
    /// ```
    /// let dir = tempfile::tempdir().unwrap();
    /// let bundle = dir.path().join("backup.rl");
    /// let writer = relate::Database::open(bundle.to_str().unwrap()).unwrap();
    /// writer.connect().unwrap().query("CREATE (:Tracked)").unwrap();
    /// drop(writer);
    /// let bytes = std::fs::read(&bundle).unwrap();
    /// let dest: std::sync::Arc<dyn relate_storage::Vfs> = std::sync::Arc::new(relate_storage::MemoryVfs::new());
    /// let (mut conn, clone) = relate::Database::clone_from_bytes_into_vfs(
    ///     &bytes,
    ///     std::sync::Arc::clone(&dest),
    ///     relate::OpenOptions::default(),
    ///     relate::CloneOptions::default(),
    /// ).unwrap();
    /// let rows = conn.query("MATCH (n:Tracked) RETURN count(n) AS n").unwrap();
    /// assert_eq!(rows.rows[0][0].as_int(), Some(1));
    /// # Ok::<(), relate::Error>(())
    /// ```
    pub fn clone_from_bytes_into_vfs(
        bytes: &[u8],
        dest: Arc<dyn relate_storage::Vfs>,
        open: OpenOptions,
        opts: CloneOptions,
    ) -> Result<(Connection, Database)> {
        let source_db = Database::open_bundle_bytes_inner(bytes, frozen_source_options(&opts))?;
        let (dest_codec, codec_config) = resolve_dest_publish(&opts, &source_db)?;
        // The open request's codec is not the clone's to spend: a named
        // codec must name the one the publish resolved — the kept one or
        // the `to_snapshot_format` override — so a caller cannot ask for
        // a codec the published store does not carry. `None` (every
        // surface's spelling) is the clone's own resolution.
        if let Some(named) = open.snapshot_codec {
            if named != dest_codec {
                return Err(Error::storage(format!(
                    "snapshot codec mismatch: the clone publishes {dest_codec}, requested {named}"
                )));
            }
        }
        publish_into_vfs(
            &source_db,
            Arc::clone(&dest),
            "clone",
            dest_codec,
            codec_config,
        )?;
        // The clone's own open, in the codec the publish wrote — a `Vfs`
        // open resolves its codec from the request, not the store — and
        // its session, with every failed exit owing the destination the
        // same emptiness a failed publish left it: on the session exit
        // the store the open built drops first, so nothing holds the
        // entries the cleanup removes.
        let open = OpenOptions {
            snapshot_codec: Some(dest_codec),
            ..open
        };
        let db =
            Self::open_vfs(Arc::clone(&dest), open).map_err(|err| empty_created(&*dest, err))?;
        let conn = match db.connect() {
            Ok(conn) => conn,
            Err(err) => {
                // The store the open built drops before the cleanup, so
                // nothing holds the entries the cleanup removes.
                drop(db);
                return Err(empty_created(&*dest, err));
            }
        };
        Ok((conn, db))
    }
}

/// REL8-1745: a source that exists as a regular file but is no bundle is
/// rejected with a typed refusal BEFORE the directory open, which would
/// answer the bare `io error: Not a directory`. A Neo4j dump (the `.dump`
/// suffix) is named: relate cannot read the dump format — the import path
/// is `relate pull` (the Query API answer into CREATE statements,
/// ADR-0080) or `LOAD CSV`; REL8-1741 is the parked dump reader. Any other
/// regular file gets the format rule.
fn reject_non_store_file(source: &str) -> Result<()> {
    // The canonical URI→path fact (`file://` stripped there; a remote or
    // memory URI is never a local file, so it passes through). Target-
    // neutral: `local_uri_path` is wasm32-gated, this crate's `uri_path`
    // is not (and `Database::clone` is not).
    let path = uri_path(source);
    if !path.is_file() || relate_storage::is_bundle_path(path) {
        return Ok(());
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dump"))
    {
        return Err(Error::storage(format!(
            "clone source '{source}' is a Neo4j dump: relate cannot read the dump format — import it with `relate pull` or `LOAD CSV` instead"
        )));
    }
    Err(Error::storage(format!(
        "clone source '{source}' is a regular file, not a store directory or .rl bundle"
    )))
}

/// The clone head both grammars share (ADR-0282): refuse a memory
/// destination, then build the frozen source's open options — read-only,
/// carrying the caller's `wal_dir` (a bundle source's embedding refusal
/// comes from storage, the one home of that check).
fn clone_source_options(dest: &str, opts: &CloneOptions) -> Result<OpenOptions> {
    if relate_storage::is_memory_uri(dest) {
        return Err(Error::storage(DEST_STORE));
    }
    Ok(frozen_source_options(opts))
}

/// The read-only source open every clone grammar builds, URI or VFS
/// destination alike — the one spelling of the frozen-source options.
fn frozen_source_options(opts: &CloneOptions) -> OpenOptions {
    OpenOptions {
        mode: OpenMode::ReadOnly,
        wal_dir: opts.wal_dir.clone(),
        ..OpenOptions::default()
    }
}

/// The publish half every clone grammar shares once its source is open
/// (ADR-0282): the same-source refusal for a directory destination, the
/// once-resolved destination codec and its configuration, and the
/// exclusive-create publish with failure cleanup.
fn publish_clone(source_db: &Database, dest: &str, opts: &CloneOptions) -> Result<()> {
    // A directory destination must not be the source directory. A bundle
    // source has no `filesystem_dir`; cloning it onto its own path is
    // refused by the existing-destination check in publish.
    if let Some(source_dir) = source_db.inner.store.filesystem_dir() {
        reject_same_source(source_dir, uri_path(dest))?;
    }
    let (dest_codec, codec_config) = resolve_dest_publish(opts, source_db)?;
    publish_into(dest, source_db, "clone", dest_codec, codec_config)
}

/// Clone-specific pre-check: the destination must not be the source
/// directory, whether it already exists (canonicalize) or not (canonical
/// parent plus file name). Anything else is [`crate::publish::reject_destination`]'s
/// job. Fails closed like `reject_destination`: only a missing destination
/// is tolerated — a missing parent is refused with a clear
/// "parent does not exist" message, and any other canonicalize error on the
/// destination or its parent (permission denied, symlink loop, …)
/// propagates instead of falling through to a guess. Each match arm
/// resolves the destination's identity once, so "dest is the source" is
/// spelled by the single comparison at the end.
fn reject_same_source(source_dir: &Path, dest: &Path) -> Result<()> {
    let dest_err = |err: std::io::Error| Error::storage(format!("clone destination: {err}"));
    let candidate = match std::fs::canonicalize(dest) {
        Ok(canon) => canon,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let Some(name) = dest.file_name() else {
                return Err(Error::storage("clone destination is not a valid path"));
            };
            let parent = dest
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let parent = std::fs::canonicalize(parent).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    Error::storage(format!(
                        "clone destination parent does not exist: {}",
                        parent.display()
                    ))
                } else {
                    dest_err(err)
                }
            })?;
            parent.join(name)
        }
        Err(err) => return Err(dest_err(err)),
    };
    if candidate == source_dir {
        return Err(Error::storage("clone destination is the source database"));
    }
    Ok(())
}
