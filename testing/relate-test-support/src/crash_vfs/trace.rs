//! The event trace a [`CrashVfs`](super::CrashVfs) records, and which
//! prefixes of it are crash points. The persistence choices at one live in
//! [`enumerate`](super::enumerate).

/// A free-form marker a harness drops into the trace between mutating
/// events (a model step, an acknowledgement, a barrier boundary). It changes
/// no file state and is never a crash point; it only lets a later reader of
/// the trace line model steps up with VFS events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Annotation {
    /// What the marker names, in the harness's own vocabulary.
    pub tag: String,
    /// Numeric fields the tag carries (an LSN, a byte offset, ...).
    pub fields: Vec<u64>,
}

impl Annotation {
    /// A marker `tag` with its numeric `fields`.
    pub fn new(tag: impl Into<String>, fields: &[u64]) -> Self {
        Self {
            tag: tag.into(),
            fields: fields.to_vec(),
        }
    }
}

/// One recorded call. Every variant except [`VfsEvent::Mark`] mutates the
/// store and is a crash point; paths are the VFS-relative paths the caller
/// used, with no leading or trailing slash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VfsEvent {
    /// A new file entry came into existence (empty).
    Create { path: String },
    /// `data` was written at byte offset `off`. The bytes ride the event: a
    /// crash image is built from the trace alone, never from the inner VFS.
    Write {
        path: String,
        off: u64,
        data: Vec<u8>,
    },
    /// `sync_all` on the file: its content up to now is durable.
    FileSync { path: String },
    /// `durability_barrier` on the file: the same durability effect as
    /// [`VfsEvent::FileSync`], recorded apart so a trace names which call a
    /// caller made.
    Barrier { path: String },
    /// The file was resized (`set_len`, or an open that truncated it).
    SetLen { path: String, len: u64 },
    /// One file entry was renamed, replacing any entry at `to`.
    Rename { from: String, to: String },
    /// One file entry was removed.
    Remove { path: String },
    /// The entry at `path` and every entry beneath it were removed; the
    /// empty path is the whole namespace.
    RemoveTree { path: String },
    /// `sync_dir`: the directory entry operations in `dir` so far are durable.
    DirSync { dir: String },
    /// A harness marker (see [`Annotation`]).
    Mark(Annotation),
}

impl VfsEvent {
    /// Whether the event changes store state (everything but a mark).
    pub fn is_mutating(&self) -> bool {
        !matches!(self, VfsEvent::Mark(_))
    }
}

/// The crash points of `trace`: every `at` such that a crash can fall after
/// exactly the first `at` events. That is `0` (nothing happened yet) and the
/// position after each mutating event; marks are skipped because they
/// change nothing. Feed `at` to [`crash_image`](super::crash_image).
///
/// ```
/// use relate_test_support::crash_vfs::{crash_points, Annotation, VfsEvent};
/// let trace = vec![
///     VfsEvent::Create { path: "a".into() },
///     VfsEvent::Mark(Annotation::new("step", &[1])),
///     VfsEvent::FileSync { path: "a".into() },
/// ];
/// assert_eq!(crash_points(&trace).collect::<Vec<_>>(), vec![0, 1, 3]);
/// ```
pub fn crash_points(trace: &[VfsEvent]) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(
        trace
            .iter()
            .enumerate()
            .filter(|(_, event)| event.is_mutating())
            .map(|(index, _)| index + 1),
    )
}
