//! The extension registry (ADR-0429 §6): the XDG discovery walk, the
//! load-time refusals, and the installed-action enumeration.
//!
//! The registry walks `$XDG_CONFIG_HOME/relate/extensions/` and
//! nothing else — never the current working directory, never a
//! project-local directory. That is the drive-by-execution guard: the
//! grammar a `relate` invocation accepts is a property of the
//! user's machine, never of the directory the command happens to run
//! in, so cloning a checkout can never add executables to the grammar
//! (ADR-0429 §6).
//!
//! The registry's one source is the XDG walk: the first-party importers
//! are installed packages like any other, so the `run` mount resolves
//! every name through it, and the discovery error is the only answer an
//! uninstalled name gets.
//!
//! Every load-time violation refuses the load loudly, with a pinned
//! text naming the offender — never skipped, never first-wins, never
//! silent (ADR-0429 §6): a name colliding with a reserved command
//! word or another installed extension; a malformed manifest; an
//! executable path escaping its package directory. A refusal is an
//! exit-2 usage error at the CLI surface (ADR-0442's manifest class).
//!
//! The package facts every host shares — the directory layout, the entry
//! shape, the refusals and the per-manifest validator — are
//! `relate_codec_host::registry`'s; a store's open resolves its folder
//! codec through that crate's codec-only walk, never this one.

use std::fs;
use std::path::{Path, PathBuf};

use relate_codec_host::registry::{
    package_dirs, package_name, CollidesWith, Entry, RegistryError, EXTENSIONS_DIR, MANIFEST_FILE,
};

use crate::extensions::manifest::{CommandManifest, Manifest};

/// The extensions directory under the resolved config dir (ADR-0429 §2,
/// §6): the one path the discovery walk walks and the install verbs write
/// — the shared fact, so the walk and the installer can never disagree
/// about where packages live. The real-env twin of
/// [`extensions_dir_with`], reached through the config-dir rule's own
/// real-env twin ([`crate::config_dir::config_dir`]).
pub(crate) fn extensions_dir() -> Option<PathBuf> {
    crate::config_dir::config_dir().map(|config| extensions_dir_in(&config))
}

/// The extensions directory under an already-resolved config dir — the
/// one join, for a caller that also derives the trust store from that
/// config dir (the install flow).
pub(crate) fn extensions_dir_in(config_dir: &Path) -> PathBuf {
    config_dir.join(EXTENSIONS_DIR)
}

/// Injectable-env variant of [`extensions_dir`], for the registry's
/// injectable loader ([`PackageRegistry::load_with`]); test-only.
#[cfg(test)]
fn extensions_dir_with(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    crate::config_dir::config_dir_with(env).map(|config| extensions_dir_in(&config))
}

/// One installed package of any kind, as the discovery walk loads it and
/// the kind-blind verbs (`list`, `remove`, the install checks) read it.
pub(crate) type PackageEntry = Entry<Manifest>;

/// One manifest-loaded command extension — the `run` mount's projection
/// of a [`PackageEntry`]: the verb's parse resolves the action through the
/// registry and carries the entry on, owned, so the dispatch runs the
/// action the invocation resolved. Its mount name — the `<name>` of
/// `run <name>` — is its manifest's `name`.
pub(crate) type ExtensionEntry = Entry<CommandManifest>;

/// The registry of installed packages (ADR-0429): ONE enumeration of
/// the machine's installed extensions — the manifest-loaded rows the
/// XDG discovery walk loads, every row admitted by [`Self::admit`]. The
/// command rows are the action grammar: the `run` mount resolves through
/// them and its listing reads them, hidden rows filtered by the verb's
/// own listing policy.
pub(crate) struct PackageRegistry {
    /// The manifest-loaded rows, in the discovery walk's sorted order.
    packages: Vec<PackageEntry>,
}

impl PackageRegistry {
    /// Load the registry: walk the XDG extensions dir (§6 — never the
    /// CWD, never project-local), decode every package's manifest
    /// strictly, refuse every load-time violation loudly. The real-env
    /// entry point: the walk's root is the canonical
    /// [`extensions_dir`] resolution.
    pub(crate) fn load() -> Result<Self, RegistryError> {
        discover(extensions_dir().as_deref())
    }

    /// The registry over an explicit extensions directory — the install
    /// flow's land-time re-read of the set it is about to join.
    pub(crate) fn load_at(extensions_dir: &Path) -> Result<Self, RegistryError> {
        discover(Some(extensions_dir))
    }

    /// Injectable-env variant of [`Self::load`], for tests.
    #[cfg(test)]
    pub(crate) fn load_with(env: &dyn Fn(&str) -> Option<String>) -> Result<Self, RegistryError> {
        discover(extensions_dir_with(env).as_deref())
    }

    /// Resolve a word: the one lookup the dispatch paths go through. An
    /// extension's mount name yields its manifest-loaded row; anything
    /// else — a codec's name included — is `None`.
    pub(crate) fn find(&self, word: &str) -> Option<ExtensionEntry> {
        let package = self.package(word)?;
        let command = package.manifest.as_command()?;
        Some(Entry {
            package_dir: package.package_dir.clone(),
            package: package.package.clone(),
            manifest: command.clone(),
        })
    }

    /// The command rows, in load order — the `run` mount's view: its
    /// dispatch resolves through it (via [`Self::find`]) and its
    /// installed-actions listing reads it, hidden rows filtered by the
    /// verb's own listing policy. Borrowed: a listing reads the
    /// manifests, it never owns them.
    pub(crate) fn extension_actions(&self) -> impl Iterator<Item = &CommandManifest> + '_ {
        self.packages
            .iter()
            .filter_map(|package| package.manifest.as_command())
    }

    /// Every installed package, of any kind, in load order.
    pub(crate) fn packages(&self) -> &[PackageEntry] {
        &self.packages
    }

    /// The installed package named `name`, of any kind.
    pub(crate) fn package(&self, name: &str) -> Option<&PackageEntry> {
        self.packages
            .iter()
            .find(|package| package.manifest.name() == name)
    }

    /// The set-admission predicate (ADR-0429 §6, ADR-0834 §2): may
    /// `manifest`, at `package_dir`, join this set? Refused when another
    /// package claims its name, or — for a codec — another codec declares
    /// its format, naming both sides. The package at `package_dir` itself
    /// is not "another" (a reinstall replaces it). The discovery walk
    /// admits every package it loads through it, and the install flow at
    /// land time, so an install never lands a set the next load refuses.
    pub(crate) fn admit(
        &self,
        package_dir: &Path,
        manifest: &Manifest,
    ) -> Result<(), RegistryError> {
        self.admit_name(package_dir, manifest.name())?;
        match manifest.codec_format() {
            Some(format) => self.admit_format(package_dir, format),
            None => Ok(()),
        }
    }

    /// [`Self::admit`]'s name check, alone for a caller that knows only
    /// the name — the install flow's pre-fetch check, before the manifest
    /// exists. Checked before the format, so a name collision wins.
    pub(crate) fn admit_name(&self, package_dir: &Path, name: &str) -> Result<(), RegistryError> {
        match self
            .others(package_dir)
            .find(|other| other.manifest.name() == name)
        {
            Some(other) => Err(RegistryError::Collision {
                name: name.to_string(),
                other: CollidesWith::InstalledExtension(other.package.clone()),
            }),
            None => Ok(()),
        }
    }

    /// [`Self::admit`]'s format check, for a codec's claimed format.
    fn admit_format(&self, package_dir: &Path, format: &str) -> Result<(), RegistryError> {
        match self
            .others(package_dir)
            .find(|other| other.manifest.codec_format() == Some(format))
        {
            Some(other) => Err(RegistryError::FormatCollision {
                format: format.to_string(),
                other: CollidesWith::InstalledExtension(other.package.clone()),
            }),
            None => Ok(()),
        }
    }

    /// Every package other than the one at `package_dir`.
    fn others<'a>(&'a self, package_dir: &'a Path) -> impl Iterator<Item = &'a PackageEntry> + 'a {
        self.packages
            .iter()
            .filter(move |package| package.package_dir != package_dir)
    }
}

impl From<RegistryError> for crate::parse_error::ParseError {
    /// A load refusal becomes the parser's usage error: the rendered
    /// refusal text, exit 2 at the CLI surface (ADR-0442).
    fn from(err: RegistryError) -> Self {
        err.to_string().into()
    }
}

/// Discover the installed extensions (ADR-0429 §6): every package
/// directory directly under the XDG extensions dir
/// ([`package_dirs`], sorted, an installer's staged siblings skipped) —
/// nothing else. A collision, a malformed manifest, or an escaping
/// executable refuses the whole load — never a skipped package, never
/// first-wins.
fn discover(extensions_dir: Option<&Path>) -> Result<PackageRegistry, RegistryError> {
    let mut registry = PackageRegistry {
        packages: Vec::new(),
    };
    for package_dir in package_dirs(extensions_dir)? {
        let package = load_package(&package_dir)?;
        registry.admit(&package.package_dir, &package.manifest)?;
        registry.packages.push(package);
    }
    Ok(registry)
}

/// Load one package: read its `extension.json`, decode it strictly, and
/// run the per-manifest refusals ([`validate`]). One loader for every
/// caller that reads a single package directory — the discovery walk and
/// the `extension check` verb (`extensions::check`) — so a package fails
/// the same way whether the machine loads it or an author checks it. The
/// refusal texts name the package by its directory name.
pub(crate) fn load_package(package_dir: &Path) -> Result<PackageEntry, RegistryError> {
    let package = package_name(package_dir)?;
    let manifest_path = package_dir.join(MANIFEST_FILE);
    let text = match fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(RegistryError::MissingManifest { package });
        }
        Err(e) => return Err(RegistryError::Unreadable { package, source: e }),
    };
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|source| RegistryError::Malformed {
            package: package.clone(),
            source,
        })?;
    validate(&package, &manifest)?;
    Ok(Entry {
        package_dir: package_dir.to_owned(),
        package,
        manifest,
    })
}

/// The per-manifest refusals (ADR-0429 §2, §6; ADR-0834 §2) with the CLI's
/// command words reserved ([`crate::flags::reserved_word`]): the one
/// validator the registry's load and the install flow's pre-flight both
/// run ([`relate_codec_host::registry::validate`]).
pub(crate) fn validate(package: &str, manifest: &Manifest) -> Result<(), RegistryError> {
    relate_codec_host::registry::validate(package, manifest.payload(), crate::flags::reserved_word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_codec_host::config_dir::CONFIG_DIR_NAME;

    /// The extension tree's shared kit builds the fixture packages the
    /// discovery tests walk: `install_package` joins through this
    /// module's own consts (`CONFIG_DIR_NAME`, `EXTENSIONS_DIR`,
    /// `MANIFEST_FILE`), so a fixture install and the walk under test
    /// cannot disagree about where a package lives or what it carries.
    use crate::extensions::testkit::{
        codec_manifest_for, empty_registry, install_package, manifest_for,
        try_load_registry as load,
    };

    /// The rendered refusal of a load that must fail.
    fn refusal(load: Result<PackageRegistry, RegistryError>) -> String {
        match load {
            Err(err) => err.to_string(),
            Ok(_) => panic!("expected a load refusal"),
        }
    }

    #[test]
    fn no_config_base_is_the_empty_registry() {
        let registry = empty_registry();
        assert_eq!(registry.extension_actions().count(), 0);
    }

    #[test]
    fn a_missing_extensions_directory_is_the_empty_registry() {
        let tmp = tempfile::tempdir().unwrap();
        // `$XDG_CONFIG_HOME` exists, `relate/extensions/` does not:
        // the ship-with-zero state (ADR-0429 §7), not an error.
        let registry = load(tmp.path()).unwrap();
        assert_eq!(registry.extension_actions().count(), 0);
    }

    #[test]
    fn discovery_reads_packages_in_name_order() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "zeta", &manifest_for("zeta", "", ""));
        install_package(&tmp, "alpha", &manifest_for("alpha", "", ""));
        let registry = load(tmp.path()).unwrap();
        let names: Vec<String> = registry
            .extension_actions()
            .map(|manifest| manifest.name.clone())
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    /// The walk stays inside the extensions directory (ADR-0429 §6):
    /// a package beside it — under the same config dir — and a manifest
    /// as a bare file inside it are not extensions.
    #[test]
    fn the_walk_reads_only_directories_under_the_extensions_dir() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "inside", &manifest_for("inside", "", ""));
        // Beside the extensions dir, under the config dir: not a package.
        let beside = tmp.path().join(CONFIG_DIR_NAME).join("outside");
        fs::create_dir_all(&beside).unwrap();
        fs::write(beside.join(MANIFEST_FILE), manifest_for("outside", "", "")).unwrap();
        // A bare file inside the extensions dir: not a package.
        fs::write(
            tmp.path()
                .join(CONFIG_DIR_NAME)
                .join(EXTENSIONS_DIR)
                .join("loose.json"),
            manifest_for("loose", "", ""),
        )
        .unwrap();
        let registry = load(tmp.path()).unwrap();
        let names: Vec<String> = registry
            .extension_actions()
            .map(|manifest| manifest.name.clone())
            .collect();
        assert_eq!(names, ["inside"]);
    }

    #[test]
    fn a_package_without_a_manifest_refuses_the_load() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(
            tmp.path()
                .join(CONFIG_DIR_NAME)
                .join(EXTENSIONS_DIR)
                .join("ghost"),
        )
        .unwrap();
        let err = refusal(load(tmp.path()));
        assert_eq!(
            err,
            "extension 'ghost': no extension.json in the package directory"
        );
    }

    #[test]
    fn a_malformed_manifest_refuses_the_load_naming_the_package() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "broken", "{ nope");
        let err = refusal(load(tmp.path()));
        assert!(
            err.starts_with("extension 'broken': invalid manifest: "),
            "{err}"
        );
    }

    /// The closed-vocabulary gate at load (ADR-0429 §3): a manifest
    /// naming a future stratum's kind is a refusal naming the package
    /// and the value — never a future-proofed install.
    #[test]
    fn an_unknown_kind_refuses_the_load_naming_the_package_and_value() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(
            &tmp,
            "future",
            &manifest_for("future", "", "").replacen("\"command\"", "\"callables\"", 1),
        );
        let err = refusal(load(tmp.path()));
        assert!(
            err.starts_with("extension 'future': invalid manifest: "),
            "{err}"
        );
        assert!(err.contains("unknown variant"), "{err}");
    }

    #[test]
    fn a_name_colliding_with_a_reserved_word_refuses_the_load() {
        for word in ["serve", "query", "run"] {
            let tmp = tempfile::tempdir().unwrap();
            install_package(&tmp, "helper", &manifest_for(word, "", ""));
            let err = refusal(load(tmp.path()));
            assert_eq!(
                err,
                format!("extension name '{word}' collides with the reserved command word '{word}'"),
                "{word} is a reserved command word (ADR-0069)"
            );
        }
    }

    #[test]
    fn a_name_colliding_with_an_installed_extension_refuses_the_load() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "alpha", &manifest_for("dup", "", ""));
        install_package(&tmp, "beta", &manifest_for("dup", "", ""));
        let err = refusal(load(tmp.path()));
        // Both sides named: the refused name and the package that
        // already installed it (the walk's sorted order makes the
        // refusal deterministic).
        assert_eq!(
            err,
            "extension name 'dup' collides with the already-installed extension (package 'alpha')"
        );
    }

    /// The set-admission predicate: the package at its own directory is
    /// no collision (a reinstall replaces it); the same manifest from
    /// another directory is.
    #[test]
    fn admission_exempts_the_package_at_its_own_directory() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "greet", &manifest_for("greet", "", ""));
        let registry = load(tmp.path()).unwrap();
        let own = registry.package("greet").expect("installed");
        assert!(registry.admit(&own.package_dir, &own.manifest).is_ok());
        let err = registry
            .admit(&tmp.path().join("elsewhere"), &own.manifest)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "extension name 'greet' collides with the already-installed extension (package \
             'greet')"
        );
    }

    #[test]
    fn an_escaping_executable_refuses_the_load() {
        // Portable escapes: an absolute path and parent-directory
        // components (the `Prefix` component of a `C:\…` path is the
        // windows spelling of the same refusal).
        for escaping in ["../evil.sh", "/absolute/path.sh", "a/../../evil.sh"] {
            let tmp = tempfile::tempdir().unwrap();
            let manifest = manifest_for("escape", "", "").replacen(
                "\"run.sh\"",
                &format!("\"{escaping}\""),
                1,
            );
            install_package(&tmp, "escape", &manifest);
            let err = refusal(load(tmp.path()));
            assert_eq!(
                err,
                format!(
                    "extension 'escape': executable path '{escaping}' escapes the package directory"
                )
            );
        }
    }

    /// An empty executable is no path at all — it would join to the
    /// package directory itself — so the load refuses it, like the install.
    #[test]
    fn an_empty_executable_refuses_the_load() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = manifest_for("blank", "", "").replacen("\"run.sh\"", "\"\"", 1);
        install_package(&tmp, "blank", &manifest);
        assert_eq!(
            refusal(load(tmp.path())),
            "extension 'blank': the manifest's executable path is empty"
        );
    }

    /// A path with no final name — what `extension check` may be handed —
    /// is the typed refusal, never a panic.
    #[test]
    fn a_path_naming_no_package_directory_is_refused() {
        for dir in [".", "..", "/", "pkg/.."] {
            let err = load_package(Path::new(dir)).expect_err(dir);
            assert!(
                matches!(&err, RegistryError::UnnamedPackage { dir: named } if named == dir),
                "{dir}: {err}"
            );
            assert_eq!(
                err.to_string(),
                format!(
                    "'{dir}' names no package directory: name the package by its directory \
                     (for example, ../my-package)"
                )
            );
        }
    }

    /// An entry whose metadata cannot be read — a dangling symlink — refuses
    /// the walk naming it, never a silently dropped package.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_package_entry_refuses_the_walk() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "greet", &manifest_for("greet", "", ""));
        let extensions = tmp.path().join(CONFIG_DIR_NAME).join(EXTENSIONS_DIR);
        std::os::unix::fs::symlink(tmp.path().join("gone"), extensions.join("dangling")).unwrap();
        let err = refusal(load(tmp.path()));
        assert!(
            err.starts_with("extension 'dangling': cannot read the package directory: "),
            "{err}"
        );
    }

    #[test]
    fn the_walk_skips_staged_siblings_of_a_crashed_install() {
        // ADR-0431 §4 step 4: a `.relate-stage-*` sibling is an
        // installer's residue, never a package — the walk skips it (a
        // staged sibling has no manifest, so reading it as a package
        // would refuse the whole load). The next install sweeps it.
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "greet", &manifest_for("greet", "", ""));
        let staged = tmp
            .path()
            .join(CONFIG_DIR_NAME)
            .join(EXTENSIONS_DIR)
            .join(".relate-stage-123-456");
        fs::create_dir_all(&staged).unwrap();
        let registry = load(tmp.path()).unwrap();
        let names: Vec<String> = registry
            .extension_actions()
            .map(|manifest| manifest.name.clone())
            .collect();
        assert_eq!(names, ["greet"]);
    }

    /// The one lookup the dispatch paths go through: an extension's
    /// mount name resolves; anything else is `None` — no built-in words
    /// exist to shadow an install.
    #[test]
    fn find_resolves_an_installed_mount_name_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "greet", &manifest_for("greet", "", ""));
        let registry = load(tmp.path()).unwrap();
        assert!(registry.find("greet").is_some());
        assert!(registry.find("bogus").is_none());
    }

    #[test]
    fn a_codec_package_loads_beside_commands_and_run_never_sees_it() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(
            &tmp,
            "names-codec",
            &codec_manifest_for("names-codec", "names", "codec.sh"),
        );
        install_package(&tmp, "greet", &manifest_for("greet", "", ""));
        let registry = load(tmp.path()).unwrap();
        assert!(registry.find("names-codec").is_none());
        assert_eq!(registry.extension_actions().count(), 1);
        assert_eq!(
            registry
                .package("names-codec")
                .and_then(|package| package.manifest.codec_format()),
            Some("names")
        );
        assert_eq!(registry.packages().len(), 2);
    }

    #[test]
    fn a_format_spelling_a_builtin_codec_refuses_the_load() {
        for (format, builtin) in [
            ("json", "json"),
            ("Markdown", "markdown"),
            ("folder", "folder"),
            ("Folder", "folder"),
            (" folder", "folder"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            install_package(
                &tmp,
                "shadow",
                &codec_manifest_for("shadow", format, "codec.sh"),
            );
            let err = load(tmp.path()).err().expect("a refusal").to_string();
            assert_eq!(
                err,
                format!(
                    "codec format '{format}' collides with the built-in snapshot codec '{builtin}'"
                )
            );
        }
    }

    #[test]
    fn two_codecs_declaring_one_format_refuse_the_load() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(
            &tmp,
            "alpha",
            &codec_manifest_for("alpha", "names", "codec.sh"),
        );
        install_package(
            &tmp,
            "beta",
            &codec_manifest_for("beta", "names", "codec.sh"),
        );
        let err = load(tmp.path()).err().expect("a refusal").to_string();
        assert_eq!(
            err,
            "codec format 'names' collides with the already-installed extension (package 'alpha')"
        );
    }

    #[test]
    fn a_codec_name_shares_the_command_namespace() {
        let tmp = tempfile::tempdir().unwrap();
        install_package(&tmp, "alpha", &manifest_for("dup", "", ""));
        install_package(
            &tmp,
            "beta",
            &codec_manifest_for("dup", "names", "codec.sh"),
        );
        let err = load(tmp.path()).err().expect("a refusal").to_string();
        assert_eq!(
            err,
            "extension name 'dup' collides with the already-installed extension (package 'alpha')"
        );
    }
}
