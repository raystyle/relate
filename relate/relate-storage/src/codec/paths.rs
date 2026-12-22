//! The store path policy (ADR-0834 §6): the store-reserved root files
//! no sidecar member guards as data or writes, the one identity fold
//! paths collide under, the hidden- and printable-name rules a walked
//! name is judged by, and the rule a path a member asks the host to
//! write or delete must pass. Codec-level, beside the exclusion set: the
//! exclusion set, the committed ontology and the folder host all
//! consult it.

use std::fmt;

use relate_core::STORE_CONFIG_FILE;
use relate_markdown as md;
use relate_model::folder_codec::{MAX_COMPONENT_BYTES, MAX_FILE_NAME_BYTES, MAX_FOLDER_PATH_BYTES};

use super::sidecar::SidecarSpelling;
use crate::codec::committed_ontology::{ONTOLOGY_JSON, ONTOLOGY_YAML};
use crate::store_config::LOADED_STORE_CONFIG_FILE;
use crate::vfs::{Vfs, VfsEntryKind, VfsMeta};

/// The store-reserved files at the store root: the committed store
/// config and its consumed spelling (ADR-0719), and the fixed spellings
/// of the committed ontology (ADR-0837 §3). No member admits them as
/// its data and no patch writes or deletes them, whatever a codec
/// declares; a member may still guard them, by admitting them into its
/// class ([`FolderFiles::admits`](super::folder::FolderFiles::admits)).
pub(in crate::codec) const RESERVED_ROOT_FILES: [&str; 4] = [
    STORE_CONFIG_FILE,
    LOADED_STORE_CONFIG_FILE,
    ONTOLOGY_YAML,
    ONTOLOGY_JSON,
];

/// The family's one path identity relation: the case fold composed to
/// NFC (ADR-0406 §2, ADR-0647) — two paths that fold equal are one file
/// on a case-insensitive or normalizing filesystem.
pub(in crate::codec) fn fold_path(path: &str) -> String {
    md::fold_case(path)
}

/// Whether a walked entry's name is printable — no C0/DEL control byte,
/// the name grammar's control set ([`char::is_ascii_control`]). The one
/// control rule the walk's entry-name refusal, a folder store's candidate
/// set and the patch-path rule share: a name carrying one can never
/// round-trip through a write.
pub(in crate::codec) fn is_printable_name(name: &str) -> bool {
    !name.chars().any(|ch| ch.is_ascii_control())
}

/// Whether an entry's name is hidden — a leading `.`: the one hidden
/// fact the walk's enumeration and the patch-path rule share.
pub(in crate::codec) fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

/// Whether a store-relative path is a store-reserved root file, under
/// the family's identity fold.
pub(in crate::codec) fn is_reserved_root_file(path: &str) -> bool {
    let folded = fold_path(path);
    RESERVED_ROOT_FILES
        .iter()
        .any(|reserved| fold_path(reserved) == folded)
}

/// Why a codec's declared view file name (`CodecInfo::view_file_names`)
/// is refused: a view matches by file name at any depth and the host deletes a view
/// no patch writes, so the name must be one plain file name the store
/// does not own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewNameRefusal {
    Empty,
    Separator,
    DotName,
    ControlCharacter,
    Reserved,
}

impl fmt::Display for ViewNameRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ViewNameRefusal::Empty => "it is empty",
            ViewNameRefusal::Separator => "it carries a path separator",
            ViewNameRefusal::DotName => "it is '.' or '..'",
            ViewNameRefusal::ControlCharacter => "it carries a control character",
            ViewNameRefusal::Reserved => "it names a store-reserved file",
        })
    }
}

/// Whether `name` may be a codec's view file name: non-empty, no `/` or
/// `\`, not `.` or `..`, no control character, and none of the
/// store-reserved root files under the family's identity fold.
///
/// ```
/// use relate_storage::{check_view_file_name, ViewNameRefusal};
///
/// assert_eq!(check_view_file_name("index.md"), Ok(()));
/// assert_eq!(check_view_file_name("Relate.yaml"), Err(ViewNameRefusal::Reserved));
/// ```
pub fn check_view_file_name(name: &str) -> Result<(), ViewNameRefusal> {
    if name.is_empty() {
        return Err(ViewNameRefusal::Empty);
    }
    if name.contains(['/', '\\']) {
        return Err(ViewNameRefusal::Separator);
    }
    if matches!(name, "." | "..") {
        return Err(ViewNameRefusal::DotName);
    }
    if name.chars().any(char::is_control) {
        return Err(ViewNameRefusal::ControlCharacter);
    }
    if is_reserved_root_file(name) {
        return Err(ViewNameRefusal::Reserved);
    }
    Ok(())
}

/// The Windows device names a path segment's stem may not be, whatever
/// its extension: opening one names the device, never a file.
const DEVICE_NAMES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
/// The numbered device families (`COM1`–`COM9`, `LPT1`–`LPT9`).
const NUMBERED_DEVICES: [&str; 2] = ["COM", "LPT"];

/// Why a path a member asks the host to write or delete is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::codec) enum PathRefusal {
    /// Not the canonical spelling of a root-relative file path (the
    /// VFS's own refusal, or a non-canonical spelling of an accepted
    /// path).
    NotCanonical(String),
    /// A directory segment is hidden.
    HiddenDirectory(String),
    /// The file name is an engine directory's.
    EngineDirectory(String),
    /// A segment a filesystem would refuse or alias.
    Segment {
        segment: String,
        reason: SegmentRefusal,
    },
    /// The whole folder-relative path exceeds [`MAX_FOLDER_PATH_BYTES`].
    PathTooLong(usize),
    /// A store-reserved root file.
    Reserved,
}

/// Why one segment is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::codec) enum SegmentRefusal {
    ControlByte,
    TrailingDotOrSpace,
    DeviceName,
    ShortName,
    TooLong { len: usize, cap: usize },
}

impl fmt::Display for SegmentRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SegmentRefusal::ControlByte => f.write_str("carries a control byte"),
            SegmentRefusal::TrailingDotOrSpace => f.write_str("ends in a dot or a space"),
            SegmentRefusal::DeviceName => f.write_str("names a Windows device"),
            SegmentRefusal::ShortName => f.write_str("is a Windows 8.3 short-name form"),
            SegmentRefusal::TooLong { len, cap } => {
                write!(f, "is {len} bytes, over the {cap}-byte cap")
            }
        }
    }
}

impl fmt::Display for PathRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathRefusal::NotCanonical(reason) => f.write_str(reason),
            PathRefusal::HiddenDirectory(segment) => {
                write!(f, "segment '{segment}' is a hidden directory")
            }
            PathRefusal::EngineDirectory(name) => {
                write!(f, "segment '{name}' names the engine directory")
            }
            PathRefusal::Segment { segment, reason } => write!(f, "segment '{segment}' {reason}"),
            PathRefusal::PathTooLong(len) => write!(
                f,
                "is {len} bytes, over the {MAX_FOLDER_PATH_BYTES}-byte folder path budget"
            ),
            PathRefusal::Reserved => f.write_str("it names a store-reserved file"),
        }
    }
}

/// Validate `path` under [`check_patch_path`]'s rules and return the
/// canonical segments [`check_store_path`] already computed so
/// [`check_write_path`] can apply its length budgets without re-splitting.
fn checked_segments(path: &str) -> Result<Vec<&str>, PathRefusal> {
    let segments = check_store_path(path)?;
    for segment in &segments {
        if let Some(reason) = segment_refusal(segment) {
            return Err(PathRefusal::Segment {
                segment: (*segment).to_string(),
                reason,
            });
        }
    }
    if is_reserved_root_file(path) {
        return Err(PathRefusal::Reserved);
    }
    Ok(segments)
}

/// Why a store-relative path a member asks the host to read or delete
/// is refused, or `Ok` when it names a plain visible file inside the
/// store on every filesystem: a canonical root-relative path (the VFS's
/// own [`root_relative_segments`](crate::vfs::root_relative_segments)
/// rule — no absolute path, no `..`, no backslash, no `:` drive prefix
/// or alternate data stream — with no empty or `.` segment), no hidden
/// directory (a hidden file name is a plain file, ADR-0863, but never an
/// engine directory's name), no control byte, no segment a Windows host
/// would alias to another file (a trailing `.` or space, a device name,
/// an 8.3 short name's `~<digit>`), and no store-reserved root file.
pub(in crate::codec) fn check_patch_path(path: &str) -> Result<(), PathRefusal> {
    checked_segments(path).map(|_| ())
}

/// [`check_patch_path`] plus the write-side length budgets (ADR-0875):
/// whole path within [`MAX_FOLDER_PATH_BYTES`], directory segments
/// within [`MAX_COMPONENT_BYTES`], and the final file name within
/// [`MAX_FILE_NAME_BYTES`] (reserving the atomic temp suffix). Applies
/// to writes only — reads and deletes stay on [`check_patch_path`] so
/// an existing store carrying an out-of-budget file can still read or
/// delete it to recover.
pub(in crate::codec) fn check_write_path(path: &str) -> Result<(), PathRefusal> {
    let segments = checked_segments(path)?;
    if path.len() > MAX_FOLDER_PATH_BYTES {
        return Err(PathRefusal::PathTooLong(path.len()));
    }
    let (&file, dirs) = segments
        .split_last()
        .expect("a canonical path has a segment");
    for segment in dirs {
        if segment.len() > MAX_COMPONENT_BYTES {
            return Err(PathRefusal::Segment {
                segment: (*segment).to_string(),
                reason: SegmentRefusal::TooLong {
                    len: segment.len(),
                    cap: MAX_COMPONENT_BYTES,
                },
            });
        }
    }
    if file.len() > MAX_FILE_NAME_BYTES {
        return Err(PathRefusal::Segment {
            segment: file.to_string(),
            reason: SegmentRefusal::TooLong {
                len: file.len(),
                cap: MAX_FILE_NAME_BYTES,
            },
        });
    }
    Ok(())
}

/// The rule every store path the engine acts on must pass — a patch
/// path, and a path an on-disk journal record names, which recovery
/// writes, stats and deletes — returning its segments: a canonical
/// root-relative file path, with no hidden directory (the walk never
/// descends one, so no guarded file sits under it) and no segment that
/// names or aliases an engine directory ([`aliases_engine_dir`]: the
/// family's identity fold — a case-insensitive filesystem lands
/// `.RELATE` on `.relate` — and the Windows spellings that resolve to
/// it). Lighter than [`check_patch_path`]: a guarded user file may
/// carry any other Windows-aliasing shape, so only the aliases that
/// would reach inside the engine directory are refused here.
pub(in crate::codec) fn check_store_path(path: &str) -> Result<Vec<&str>, PathRefusal> {
    let segments = canonical_segments(path)?;
    let (_, dirs) = segments
        .split_last()
        .expect("a canonical path has a segment");
    if let Some(segment) = dirs.iter().find(|segment| is_hidden_name(segment)) {
        return Err(PathRefusal::HiddenDirectory(segment.to_string()));
    }
    if let Some(segment) = segments.iter().find(|segment| aliases_engine_dir(segment)) {
        return Err(PathRefusal::EngineDirectory(segment.to_string()));
    }
    Ok(segments)
}

/// Whether a path segment names an engine directory on some host: its
/// spelling under the family's identity fold, that spelling with a
/// trailing run of dots and spaces (which a Windows host strips), or
/// the directory's generated 8.3 short name ([`is_short_name_of`]).
fn aliases_engine_dir(segment: &str) -> bool {
    let folded = fold_path(segment.trim_end_matches(['.', ' ']));
    SidecarSpelling::ALL.iter().any(|spelling| {
        let dir = fold_path(spelling.engine_dir());
        folded == dir || is_short_name_of(&folded, dir.trim_start_matches('.'))
    })
}

/// Whether a folded segment is an 8.3 short name a Windows host
/// generates for a directory whose long name (leading dots dropped,
/// folded) is `base`: the base truncated so `~<n>` fits eight
/// characters (`relate~1`), or the hashed form a short-name collision
/// falls back to — the base's first two characters, four hex digits,
/// `~<n>`. No extension: an engine directory's name carries none.
fn is_short_name_of(folded: &str, base: &str) -> bool {
    let Some((stem, ordinal)) = folded.rsplit_once('~') else {
        return false;
    };
    if ordinal.is_empty() || !ordinal.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let width = 8usize.saturating_sub(1 + ordinal.len());
    if stem == base.chars().take(width).collect::<String>() {
        return true;
    }
    let prefix: String = base.chars().take(2).collect();
    stem.len() == 6
        && stem.starts_with(&prefix)
        && stem.bytes().skip(2).all(|byte| byte.is_ascii_hexdigit())
}

/// The first parent directory of a store-relative `path` that is not a
/// plain directory (a symlink or junction, a file, a special entry), by
/// the VFS's no-follow metadata, or `None` when every present parent is
/// a plain directory — an absent parent ends the chain (nothing beyond
/// it exists to redirect). A read, write, stat or delete through a
/// symlinked parent would reach outside the store root, so every
/// consumer refuses before touching the path.
pub(in crate::codec) fn aliased_parent(
    vfs: &dyn Vfs,
    path: &str,
) -> relate_core::Result<Option<String>> {
    let mut parent = String::new();
    let segments: Vec<&str> = path.split('/').collect();
    for segment in &segments[..segments.len().saturating_sub(1)] {
        if !parent.is_empty() {
            parent.push('/');
        }
        parent.push_str(segment);
        // An absent parent ends the chain.
        let Some(meta) = metadata_if_present(vfs, &parent)? else {
            return Ok(None);
        };
        if meta.kind != VfsEntryKind::Dir {
            return Ok(Some(parent));
        }
    }
    Ok(None)
}

/// The entry at `path` by the VFS's no-follow stat, or `None` when it
/// is absent — the one stat-or-absent rule every no-follow chain check
/// shares: a stat that fails over an entry that exists after all is a
/// failure to surface, never an absence.
pub(in crate::codec) fn metadata_if_present(
    vfs: &dyn Vfs,
    path: &str,
) -> relate_core::Result<Option<VfsMeta>> {
    match vfs.metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if vfs.exists(path)? => Err(err),
        Err(_) => Ok(None),
    }
}

/// The path's segments when it is the canonical spelling of a
/// root-relative file path.
fn canonical_segments(path: &str) -> Result<Vec<&str>, PathRefusal> {
    let segments = crate::vfs::root_relative_segments(path)
        .map_err(|e| PathRefusal::NotCanonical(e.to_string()))?;
    if segments.is_empty() || segments.join("/") != path {
        return Err(PathRefusal::NotCanonical(format!(
            "{path} is not a canonical root-relative file path"
        )));
    }
    Ok(segments)
}

/// Why one segment is refused, if it is.
fn segment_refusal(segment: &str) -> Option<SegmentRefusal> {
    if !is_printable_name(segment) {
        return Some(SegmentRefusal::ControlByte);
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Some(SegmentRefusal::TrailingDotOrSpace);
    }
    let stem = segment
        .split_once('.')
        .map_or(segment, |(stem, _)| stem)
        .trim_end_matches(' ');
    if is_device_name(stem) {
        return Some(SegmentRefusal::DeviceName);
    }
    if is_short_name(segment) {
        return Some(SegmentRefusal::ShortName);
    }
    None
}

fn is_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    DEVICE_NAMES.contains(&upper.as_str())
        || NUMBERED_DEVICES.iter().any(|family| {
            upper
                .strip_prefix(family)
                .is_some_and(|digit| matches!(digit.as_bytes(), [b'1'..=b'9']))
        })
}

/// A `~` followed by a digit — the shape of a generated 8.3 short name
/// (`RELATE~1`), which a Windows host resolves to its long-named twin.
fn is_short_name(segment: &str) -> bool {
    segment
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_visible_paths_pass() {
        for path in [
            "a.txt",
            "sub/dir/b.fake",
            "Ünïcode/ok~x.txt",
            "con-notes.txt",
            ".env",
            "dir/.hidden",
            "sub/.env.local",
        ] {
            assert_eq!(check_patch_path(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn escaping_aliasing_and_reserved_paths_are_refused() {
        for path in [
            "",
            "/abs.txt",
            "../up.txt",
            "a//b.txt",
            "./a.txt",
            "a/",
            "a\\b.txt",
            "C:x.txt",
            "a.txt:s",
            ".relate/manifest.json",
            ".relate",
            ".cypherlite",
            "sub/.relate",
            ".git/config",
            "dir/.hidden/a.txt",
            ".",
            "..",
            "RELATE~1/manifest.json",
            "PROGRA~2.TXT",
            "CON.txt",
            "dir/nul",
            "Com3.log",
            "lpt9",
            "aux .txt",
            "trailing.",
            "trailing ",
            "nul\0byte.txt",
            "tab\tname.txt",
            ".RELATE",
            ".Relate",
            "sub/.cypherlite",
            "relate.yaml",
            "Relate.YAML",
            "relate.loaded.yaml",
            "ontology.yaml",
            "Ontology.JSON",
        ] {
            assert!(check_patch_path(path).is_err(), "{path:?} must be refused");
        }
    }

    #[test]
    fn over_long_write_paths_and_segments_are_refused_while_deletes_stay_allowed() {
        let ok_file = format!("dir/{}", "a".repeat(MAX_FILE_NAME_BYTES));
        assert_eq!(check_write_path(&ok_file), Ok(()));
        let long_file = format!("dir/{}", "a".repeat(MAX_FILE_NAME_BYTES + 1));
        assert!(matches!(
            check_write_path(&long_file),
            Err(PathRefusal::Segment {
                reason: SegmentRefusal::TooLong {
                    cap: MAX_FILE_NAME_BYTES,
                    ..
                },
                ..
            })
        ));
        assert_eq!(check_patch_path(&long_file), Ok(()));
        let ok_dir = format!("{}/f.md", "d".repeat(MAX_COMPONENT_BYTES));
        assert_eq!(check_write_path(&ok_dir), Ok(()));
        let long_dir = format!("{}/f.md", "d".repeat(MAX_COMPONENT_BYTES + 1));
        assert!(matches!(
            check_write_path(&long_dir),
            Err(PathRefusal::Segment {
                reason: SegmentRefusal::TooLong {
                    cap: MAX_COMPONENT_BYTES,
                    ..
                },
                ..
            })
        ));
        assert_eq!(check_patch_path(&long_dir), Ok(()));
        let deep = format!("{}end.md", "ab/".repeat(200));
        assert!(matches!(
            check_write_path(&deep),
            Err(PathRefusal::PathTooLong(_))
        ));
        assert_eq!(check_patch_path(&deep), Ok(()));
    }

    /// A journal key the store path rule refuses: every spelling that
    /// reaches inside an engine directory on some host — its 8.3 short
    /// names (plain and hashed, either spelling), and the name with a
    /// trailing dot or space a Windows host strips.
    #[test]
    fn store_paths_refuse_every_engine_directory_alias() {
        for path in [
            "RELATE~1/manifest.json",
            "relate~2/wal/00000001.log",
            "Relat~12/x",
            "CYPHER~1/manifest.json",
            "RE1A2B~1/manifest.json",
            "cyF00D~3/x",
            ".relate",
            ".relate.",
            "sub/.relate ",
            ".cypherlite. .",
            "RELATE~1",
        ] {
            assert!(
                matches!(check_store_path(path), Err(PathRefusal::EngineDirectory(_))),
                "{path:?} must be refused as an engine directory alias"
            );
        }
    }

    /// The lighter rule keeps the user names a member may guard: a
    /// short-name or trailing-dot shape that aliases no engine
    /// directory passes the store path rule (the patch rule refuses
    /// them on its own).
    #[test]
    fn store_paths_keep_names_that_alias_no_engine_directory() {
        for path in [
            "PROGRA~2.TXT",
            "notes~1.md",
            "RELATE~1.md",
            "relate~x/a.md",
            "RELATED~1/a.md",
            "REZZZZ~1/a.md",
            "trailing.",
            "dir/a b ",
            "relate",
            ".env",
        ] {
            assert_eq!(check_store_path(path).map(|_| ()), Ok(()), "{path}");
        }
    }

    #[test]
    fn a_view_file_name_is_one_plain_name_the_store_does_not_own() {
        for name in ["index.md", "LOG.md", ".view", "a..b"] {
            assert_eq!(check_view_file_name(name), Ok(()), "{name}");
        }
        for (name, refusal) in [
            ("", ViewNameRefusal::Empty),
            ("sub/index.md", ViewNameRefusal::Separator),
            ("sub\\index.md", ViewNameRefusal::Separator),
            (".", ViewNameRefusal::DotName),
            ("..", ViewNameRefusal::DotName),
            ("in\ndex.md", ViewNameRefusal::ControlCharacter),
            ("in\u{85}dex.md", ViewNameRefusal::ControlCharacter),
            ("relate.yaml", ViewNameRefusal::Reserved),
            ("Relate.Loaded.YAML", ViewNameRefusal::Reserved),
            ("ontology.json", ViewNameRefusal::Reserved),
            ("ontology.yaml", ViewNameRefusal::Reserved),
        ] {
            assert_eq!(check_view_file_name(name), Err(refusal), "{name:?}");
        }
    }

    #[test]
    fn reserved_files_are_reserved_only_at_the_root() {
        assert!(is_reserved_root_file("relate.yaml"));
        assert!(is_reserved_root_file("RELATE.loaded.yaml"));
        assert!(is_reserved_root_file("ontology.json"));
        assert!(!is_reserved_root_file("sub/ontology.yaml"));
        assert!(!is_reserved_root_file("sub/relate.yaml"));
        assert_eq!(check_patch_path("sub/relate.yaml"), Ok(()));
    }
}
