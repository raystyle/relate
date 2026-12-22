//! The installed-package facts every host shares (ADR-0429 §2, §6), and
//! the codec-only registry walk (ADR-0834 §2).
//!
//! Packages live under `<config dir>/extensions/<package>/`, and nowhere
//! else — never the current working directory, never a project-local
//! directory: what a host runs is a property of the user's machine, never
//! of the directory it happens to open a store in.
//!
//! [`CodecRegistry`] reads the `kind: codec` packages alone. A package of
//! any other kind — or one whose manifest cannot be read, is larger than
//! [`MAX_MANIFEST_BYTES`], or is not a JSON object, so its kind is unknown
//! — is not the codec registry's to judge: it is skipped, so an unrelated
//! broken extension never blocks a store's open. A manifest spelling
//! `kind` twice refuses the walk: which kind it is cannot be told. A codec
//! package is judged strictly: a malformed manifest (a key spelled twice
//! among them), an escaping executable, a format that is no codec name or
//! spells a built-in codec, a name the host reserves, or a name or format
//! another codec claims refuses the walk, naming the offender.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::manifest::{CodecManifest, PackagePayload, PayloadRefusal};

/// The manifest filename every extension package directory carries.
pub const MANIFEST_FILE: &str = "extension.json";

/// The largest `extension.json` the codec walk reads.
pub(crate) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// The extensions directory's name under the config dir.
pub const EXTENSIONS_DIR: &str = "extensions";

/// An installer's staging sibling prefix (ADR-0261; ADR-0431 §4 step 4).
pub const STAGING_PREFIX: &str = ".relate-stage-";

/// An atomic replace's parked previous install prefix (ADR-0431 §4 step
/// 4): distinct from [`STAGING_PREFIX`] so a sweep never reclaims a
/// package that is only mid-replace.
pub const REPLACED_PREFIX: &str = ".relate-replaced-";

/// Which names a host reserves for its own grammar: the reserved word a
/// name collides with, `None` for a free name. The CLI injects its
/// command words; a host without a command grammar reserves nothing.
pub type ReservedWord = fn(&str) -> Option<&'static str>;

/// The extensions directory under the process's config dir; `None` when
/// no config base resolves.
pub fn extensions_dir() -> Option<PathBuf> {
    crate::config_dir::config_dir().map(|config| config.join(EXTENSIONS_DIR))
}

/// Whether `name` is an installer temporary sibling's name — a staging
/// directory or the parked-aside previous install of an atomic replace —
/// which no walk reads as a package.
pub fn is_staging_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with(STAGING_PREFIX) || name.starts_with(REPLACED_PREFIX)
}

/// Whether a package-declared path escapes the package directory
/// (ADR-0429 §2): an absolute path, a rooted or prefixed path, or any
/// parent-directory component. A lexical, load-time check of the declared
/// path — the executable a manifest names and every tarball member an
/// installer unpacks — before anything exists to canonicalize.
pub fn escapes_package_dir(path: &Path) -> bool {
    path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::Prefix(_)
                    | std::path::Component::RootDir
            )
        })
}

/// One manifest-loaded package: its directory — the only place its
/// executable resolves (ADR-0429 §2) — its name as the refusal texts
/// render it ([`package_name`]), and its decoded manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<M> {
    pub package_dir: PathBuf,
    pub package: String,
    pub manifest: M,
}

/// One installed folder codec (ADR-0834): a store's codec name resolves
/// to it by its manifest's `format`.
pub type CodecEntry = Entry<CodecManifest>;

impl<M: PackagePayload> Entry<M> {
    /// The executable the package runs: the manifest's path joined to the
    /// package directory (the load refused an escaping path).
    pub fn executable_path(&self) -> PathBuf {
        self.package_dir.join(self.manifest.executable())
    }
}

/// A load-time refusal (ADR-0429 §6, ADR-0834 §2): every variant renders a
/// pinned text naming the offender.
#[derive(Debug)]
pub enum RegistryError {
    /// The extensions directory itself could not be read (a missing one is
    /// the ship-with-zero state, not an error).
    Walk { source: std::io::Error },
    /// A package's manifest failed the strict decode: malformed JSON, an
    /// unknown kind, an unknown field, a mistyped default.
    Malformed {
        package: String,
        source: serde_json::Error,
    },
    /// A package's manifest exists but could not be read.
    Unreadable {
        package: String,
        source: std::io::Error,
    },
    /// The package directory has no `extension.json`.
    MissingManifest { package: String },
    /// A manifest's name collides with a reserved word or another
    /// installed package — never first-wins, never silent.
    Collision { name: String, other: CollidesWith },
    /// A package's own payload refuses itself, whatever else is installed.
    Payload(PayloadRefusal),
    /// A codec's format collides with another installed codec's format.
    FormatCollision { format: String, other: CollidesWith },
    /// A package directory under the extensions dir could not be read.
    UnreadablePackage {
        package: String,
        source: std::io::Error,
    },
    /// The checked path names no package directory (`.`, `..`, `/`).
    UnnamedPackage { dir: String },
    /// The manifest's executable path is empty: it would join to the
    /// package directory itself.
    EmptyExecutable { package: String },
    /// The manifest's executable path escapes the package directory.
    EscapingExecutable { package: String, executable: String },
}

/// The other side of a name collision: a word the host reserves or an
/// already-installed package.
#[derive(Debug)]
pub enum CollidesWith {
    ReservedWord(&'static str),
    InstalledExtension(String),
}

impl RegistryError {
    /// The reserved-word collision refusal — the one constructor the load,
    /// an install's pre-flight and a scaffold's name rule share.
    pub fn reserved_word(name: &str, word: &'static str) -> Self {
        Self::Collision {
            name: name.to_string(),
            other: CollidesWith::ReservedWord(word),
        }
    }
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Walk { source } => {
                write!(f, "cannot read the extensions directory: {source}")
            }
            Self::Malformed { package, source } => {
                write!(f, "extension '{package}': invalid manifest: {source}")
            }
            Self::Unreadable { package, source } => {
                write!(f, "extension '{package}': cannot read extension.json: {source}")
            }
            Self::MissingManifest { package } => write!(
                f,
                "extension '{package}': no extension.json in the package directory"
            ),
            Self::Collision { name, other } => {
                write!(f, "extension name '{name}' collides with {other}")
            }
            Self::Payload(refusal) => refusal.fmt(f),
            Self::FormatCollision { format, other } => {
                write!(f, "codec format '{format}' collides with {other}")
            }
            Self::UnreadablePackage { package, source } => {
                write!(f, "extension '{package}': cannot read the package directory: {source}")
            }
            Self::UnnamedPackage { dir } => write!(
                f,
                "'{dir}' names no package directory: name the package by its directory (for \
                 example, ../my-package)"
            ),
            Self::EmptyExecutable { package } => {
                write!(f, "extension '{package}': the manifest's executable path is empty")
            }
            Self::EscapingExecutable { package, executable } => write!(
                f,
                "extension '{package}': executable path '{executable}' escapes the package directory"
            ),
        }
    }
}

impl std::fmt::Display for CollidesWith {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReservedWord(word) => {
                write!(f, "the reserved command word '{word}'")
            }
            Self::InstalledExtension(package) => {
                write!(f, "the already-installed extension (package '{package}')")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// The package directories directly under `extensions_dir`, sorted —
/// never an installer's staging sibling. No directory to walk (no base
/// resolved, or none created yet) is the ship-with-zero state. A failed
/// read of the listing or of an entry's metadata refuses the walk, never a
/// silently dropped package.
pub fn package_dirs(extensions_dir: Option<&Path>) -> Result<Vec<PathBuf>, RegistryError> {
    let read = match extensions_dir.map(fs::read_dir) {
        None => return Ok(Vec::new()),
        Some(Ok(read)) => read,
        Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Some(Err(e)) => return Err(RegistryError::Walk { source: e }),
    };
    let mut packages = Vec::new();
    for entry in read {
        let path = entry
            .map_err(|source| RegistryError::Walk { source })?
            .path();
        if path.file_name().is_some_and(is_staging_name) {
            continue;
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(source) => {
                return Err(RegistryError::UnreadablePackage {
                    package: package_name(&path)?,
                    source,
                })
            }
        };
        if metadata.is_dir() {
            packages.push(path);
        }
    }
    packages.sort();
    Ok(packages)
}

/// The per-manifest refusals (ADR-0429 §2, §6; ADR-0834 §2) — a package's
/// own properties, whatever else is installed: the executable is a path
/// that stays inside the package directory, the name is no word the host
/// reserves, and the payload passes its kind's own refusals. The
/// served-protocol check is not a load refusal: a package of another
/// revision still lists and removes; it refuses where it is launched.
pub fn validate(
    package: &str,
    payload: &dyn PackagePayload,
    reserved: ReservedWord,
) -> Result<(), RegistryError> {
    if payload.executable().as_os_str().is_empty() {
        return Err(RegistryError::EmptyExecutable {
            package: package.to_string(),
        });
    }
    if escapes_package_dir(payload.executable()) {
        return Err(RegistryError::EscapingExecutable {
            package: package.to_string(),
            executable: payload.executable().display().to_string(),
        });
    }
    if let Some(word) = reserved(payload.name()) {
        return Err(RegistryError::reserved_word(payload.name(), word));
    }
    payload.validate().map_err(RegistryError::Payload)
}

/// The package's name in refusal texts: its directory's name. A path with
/// no final name (`.`, `..`, `/`) is the typed refusal.
pub fn package_name(dir: &Path) -> Result<String, RegistryError> {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| RegistryError::UnnamedPackage {
            dir: dir.display().to_string(),
        })
}

/// The installed folder codecs (ADR-0834 §2), in the walk's sorted order.
#[derive(Debug, Default)]
pub struct CodecRegistry {
    codecs: Vec<CodecEntry>,
}

/// A manifest's `kind: codec` form, the one kind the codec walk decodes.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum CodecKind {
    Codec(CodecManifest),
}

/// A manifest's `kind`, whatever its other keys: a derived decode, so a
/// `kind` spelled twice refuses rather than the last one winning.
#[derive(Deserialize)]
struct KindProbe {
    #[serde(default)]
    kind: Option<serde_json::Value>,
}

impl CodecRegistry {
    /// The codecs installed under the process's config dir.
    pub fn load(reserved: ReservedWord) -> Result<Self, RegistryError> {
        Self::load_at(extensions_dir().as_deref(), reserved)
    }

    /// The codecs installed under `extensions_dir`.
    pub fn load_at(
        extensions_dir: Option<&Path>,
        reserved: ReservedWord,
    ) -> Result<Self, RegistryError> {
        let mut registry = Self::default();
        for package_dir in package_dirs(extensions_dir)? {
            if let Some(entry) = load_codec(&package_dir, reserved)? {
                registry.admit(&entry)?;
                registry.codecs.push(entry);
            }
        }
        Ok(registry)
    }

    /// The installed codec declaring `format`.
    pub fn codec(&self, format: &str) -> Option<&CodecEntry> {
        self.codecs
            .iter()
            .find(|entry| entry.manifest.format == format)
    }

    /// The installed codecs' formats, in load order.
    pub fn formats(&self) -> impl Iterator<Item = &str> + '_ {
        self.codecs
            .iter()
            .map(|entry| entry.manifest.format.as_str())
    }

    fn admit(&self, entry: &CodecEntry) -> Result<(), RegistryError> {
        let installed =
            |other: &CodecEntry| CollidesWith::InstalledExtension(other.package.clone());
        if let Some(other) = self
            .codecs
            .iter()
            .find(|other| other.manifest.name == entry.manifest.name)
        {
            return Err(RegistryError::Collision {
                name: entry.manifest.name.clone(),
                other: installed(other),
            });
        }
        match self.codec(&entry.manifest.format) {
            Some(other) => Err(RegistryError::FormatCollision {
                format: entry.manifest.format.clone(),
                other: installed(other),
            }),
            None => Ok(()),
        }
    }
}

/// The codec package at `package_dir`, judged strictly; `None` for a
/// package the codec walk does not judge: no readable manifest within
/// [`MAX_MANIFEST_BYTES`], a manifest that is not a JSON object, or
/// another kind.
fn load_codec(
    package_dir: &Path,
    reserved: ReservedWord,
) -> Result<Option<CodecEntry>, RegistryError> {
    let Some(text) = read_capped(&package_dir.join(MANIFEST_FILE)) else {
        return Ok(None);
    };
    if !serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|value| value.is_object()) {
        return Ok(None);
    }
    let package = package_name(package_dir)?;
    let malformed = |source| RegistryError::Malformed {
        package: package.clone(),
        source,
    };
    let probe: KindProbe = serde_json::from_str(&text).map_err(malformed)?;
    if probe.kind.as_ref().and_then(serde_json::Value::as_str) != Some("codec") {
        return Ok(None);
    }
    let CodecKind::Codec(manifest) = serde_json::from_str(&text).map_err(malformed)?;
    validate(&package, &manifest, reserved)?;
    Ok(Some(Entry {
        package_dir: package_dir.to_owned(),
        package,
        manifest,
    }))
}

/// The UTF-8 text of the file at `path` when it reads within
/// [`MAX_MANIFEST_BYTES`]; `None` otherwise.
fn read_capped(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_MANIFEST_BYTES).then_some(text)
}

#[cfg(test)]
mod tests;
