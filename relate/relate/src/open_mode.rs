//! The open's mode and create-mode vocabulary (ADR-0136, ADR-0137,
//! ADR-0500, ADR-0890): [`OpenMode`] (writable / read-only / follow /
//! ephemeral), [`CreateMode`] (if-missing / must-exist /
//! must-not-exist), [`FollowGapPolicy`], and the storage-layer
//! construction the pair resolves to — split out of lib.rs so that file
//! stays under the 1k-line budget. Private module, public re-export:
//! the one public path is the crate's own.

use relate_core::{Error, Result};

use super::OpenOptions;

/// How a WAL follower recovers when it cannot keep applying (ADR-0441).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FollowGapPolicy {
    /// Load the snapshot and surviving WAL beside the installed graph, then
    /// swap (ADR-0137).
    #[default]
    Reload,
    /// Latch a retryable `follow-gap` failure and stop the follow loop.
    /// The loaded graph stays; [`Database::needs_reopen`] reports the latch.
    Yield,
}

/// How [`Database::open_with`] attaches to a store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenMode {
    /// The writable owner. Checkpoints, appends, and takes the writer lease.
    #[default]
    Writable,
    /// Load once and refuse every mutation (ADR-0136). A native directory
    /// can be open beside the writable owner. A `.rl` bundle can be open
    /// only while no writer holds it. Does not create a missing store.
    ReadOnly,
    /// Read-only, then tail the native WAL. A gap reloads or yields according
    /// to [`OpenOptions::follow_gap`] (ADR-0137, ADR-0441).
    Follow,
    /// **Turn the store into the in-memory store** (LABS-903, ADR-0500): a
    /// read-only open that loads the snapshot and replays the WAL as usual,
    /// then releases the source — nothing is held open or locked, the
    /// source can be deleted or opened writable underneath, and the loaded
    /// copy is frozen snapshot freshness. [`Database::open_ephemeral`] is
    /// the convenience constructor. On `:memory:` the release is a no-op
    /// (the store is already the in-memory store).
    Ephemeral,
}

/// Whether an open may create the store it names, and whether it may
/// adopt one that is already there (ADR-0890) — one axis, not a bool:
/// "fail if it is already there" is the atomic create-only-if-new the
/// same callers need beside "fail if it is not there". The default,
/// [`CreateMode::IfMissing`], is the historical adopt-or-create.
/// Consulted by the writable open; the read-only shapes never create
/// (see [`OpenOptions::create`]).
///
/// A per-user store server reads with `MustExist` and creates with
/// `MustNotExist`, with no stat/lock/open dance and no delete window:
///
/// ```
/// use relate::{CreateMode, Database, OpenOptions};
///
/// # fn main() -> Result<(), relate::Error> {
/// let dir = tempfile::tempdir().unwrap();
/// let uri = dir.path().join("user-ada.rl");
/// let uri = uri.to_str().unwrap();
///
/// // Create only: a duplicate-create race is a typed error, not a
/// // silent adopt.
/// let writer = Database::open_with(uri, OpenOptions {
///     create: CreateMode::MustNotExist,
///     ..Default::default()
/// })?;
/// drop(writer);
/// let raced = match Database::open_with(uri, OpenOptions {
///     create: CreateMode::MustNotExist,
///     ..Default::default()
/// }) {
///     Ok(_) => panic!("expected the duplicate create to fail"),
///     Err(err) => err,
/// };
/// assert!(matches!(raced, relate::Error::DestinationExists { .. }));
///
/// // Read with no delete window: the open itself never creates, so a
/// // store that vanished fails with the typed refusal instead of being
/// // recreated empty.
/// std::fs::remove_file(uri).unwrap();
/// let missing = match Database::open_with(uri, OpenOptions {
///     create: CreateMode::MustExist,
///     ..Default::default()
/// }) {
///     Ok(_) => panic!("expected the missing store to fail"),
///     Err(err) => err,
/// };
/// assert!(matches!(missing, relate::Error::StoreNotFound { .. }));
/// assert!(!std::path::Path::new(uri).exists());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CreateMode {
    /// Adopt an existing store or create a missing one — today's
    /// behavior, and the default of every existing open entry point.
    #[default]
    IfMissing,
    /// The store must already be there: a missing store refuses with
    /// the typed
    /// [`Error::StoreNotFound`](relate_core::Error::StoreNotFound) — the
    /// open never issues a create call, so a store deleted between the
    /// caller's own check and the open is not silently recreated empty.
    MustExist,
    /// The store must not be there: this open creates it, atomically —
    /// an existing store refuses with the typed
    /// [`Error::DestinationExists`](relate_core::Error::DestinationExists),
    /// and of N concurrent opens exactly one succeeds.
    MustNotExist,
}

impl OpenMode {
    /// Storage-layer open mode: every read-only shape (frozen, follow,
    /// ephemeral) constructs and loads through
    /// `relate_storage::OpenMode::ReadOnly`. Derived from the one
    /// mode table ([`Self::storage_mode_for`] at the default create
    /// mode), so the loader choice and the construction cannot drift.
    pub(crate) fn storage_mode(self) -> relate_storage::OpenMode {
        self.storage_mode_for(CreateMode::IfMissing)
            .expect("the default create mode has no contradiction")
    }

    /// The storage-layer construction for this mode under a create mode
    /// (ADR-0890): the writable open is the one that creates, so it
    /// carries the full three-way choice — the adopt-or-create, the
    /// existing-only and the exclusive-create constructions. The
    /// read-only shapes never create, which is `MustExist`, so
    /// `IfMissing` and `MustExist` construct alike and `MustNotExist`
    /// is refused as the contradiction the enum makes visible. The
    /// loader choice ([`Self::storage_mode`]) is untouched by the
    /// create mode: creation happens in the construction, not the load.
    pub(crate) fn storage_mode_for(self, create: CreateMode) -> Result<relate_storage::OpenMode> {
        match (self, create) {
            (Self::Writable, CreateMode::IfMissing) => Ok(relate_storage::OpenMode::OpenOrCreate),
            (Self::Writable, CreateMode::MustExist) => Ok(relate_storage::OpenMode::OpenExisting),
            (Self::Writable, CreateMode::MustNotExist) => {
                Ok(relate_storage::OpenMode::CreateExclusive)
            }
            (
                Self::ReadOnly | Self::Follow | Self::Ephemeral,
                CreateMode::IfMissing | CreateMode::MustExist,
            ) => Ok(relate_storage::OpenMode::ReadOnly),
            (Self::ReadOnly | Self::Follow | Self::Ephemeral, CreateMode::MustNotExist) => {
                Err(Error::semantic(
                    "create mode 'must_not_exist' contradicts a read-only open: \
                     a read-only open never creates a store",
                ))
            }
        }
    }

    /// Frozen reader, follower, or the ephemeral turn-into.
    pub fn is_read_only(self) -> bool {
        matches!(self.storage_mode(), relate_storage::OpenMode::ReadOnly)
    }

    /// WAL follower.
    pub fn follows(self) -> bool {
        matches!(self, Self::Follow)
    }

    /// Frozen read-only or ephemeral open — never writable and never follows
    /// (cannot promote or start a follow thread), derived from the two
    /// existing facts so the subset cannot drift from them.
    pub(crate) fn is_fixed_read_only(self) -> bool {
        self.is_read_only() && !self.follows()
    }
}

impl OpenOptions {
    /// The storage construction this open's (mode, create) pair
    /// resolves to (ADR-0890) — the one resolution the open entry
    /// points share, so the pair is never re-derived per site.
    pub(crate) fn resolve_storage_mode(&self) -> Result<relate_storage::OpenMode> {
        self.mode.storage_mode_for(self.create)
    }

    /// The pair's contradiction check for the entry points that only
    /// refuse (the bytes grammar constructs read-only by definition):
    /// resolving is the validation.
    pub(crate) fn validate_create_mode(&self) -> Result<()> {
        self.resolve_storage_mode().map(|_| ())
    }

    /// Default options with `mode` set. [`OpenMode::Writable`] is
    /// [`Default`].
    pub fn with_mode(mode: OpenMode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }

    /// The request a reopen (`reset()`) replays: every construction-only
    /// knob is cleared, so a `MustNotExist` handle reopens the store it
    /// created instead of refusing it. The one home for "which knobs are
    /// construction-only".
    pub fn reopen_request(&self) -> OpenOptions {
        OpenOptions {
            create: CreateMode::IfMissing,
            ..self.clone()
        }
    }
}
