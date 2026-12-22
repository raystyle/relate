//! The per-user config directory every Relate host reads its extensions
//! from (ADR-0079 §3, ADR-0545 §6, ADR-0429 §6): `$XDG_CONFIG_HOME/relate/`
//! when `$XDG_CONFIG_HOME` names a base, else `~/.config/relate/`, else
//! `%APPDATA%\relate\`, finally `%USERPROFILE%\.config\relate\` — the one
//! resolution the CLI's config-dir walks and every codec host's registry
//! share, so an extension the CLI installs is the one every surface finds.
//!
//! A base is set, non-empty, absolute and free of `..` (CWE-22): a value
//! resolved against the current working directory would make the registry
//! cwd-dependent — the drive-by-execution guard undone. A base that is
//! itself a symlink is resolved to its target, which must pass the same
//! rules; a dangling or unreadable link names no base. Only the base itself
//! is resolved: links earlier in the path (macOS `/var`, an automounted
//! `/home`) are ordinary and are left as written.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};

/// The config directory's name under whichever base resolves.
pub const CONFIG_DIR_NAME: &str = "relate";

/// The traversal rule every base shares: no `..` component. One check, so
/// the `$HOME` tier and the absolute tiers cannot disagree on it.
fn free_of_traversal(path: &Path) -> bool {
    !path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
}

/// The one base read every tier shares: set, non-empty, absolute, and free
/// of `..`. A relative value never names a base, because a base resolved
/// against the current working directory (or, on Windows, the current
/// drive) would make every consumer cwd-dependent; a Windows host's native
/// `%APPDATA%` / `%USERPROFILE%` values are absolute by construction. A
/// base that is itself a symlink resolves to its canonical target, which
/// must pass the same checks; a dangling link, or a base whose kind cannot
/// be read (permission denied, I/O error), names no base. A base that does
/// not exist yet is kept as written: a config directory is created on
/// demand.
pub fn absolute_base(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<PathBuf> {
    let passes = |path: &Path| path.is_absolute() && free_of_traversal(path);
    let path = PathBuf::from(env(key).filter(|value| !value.is_empty())?);
    if !passes(&path) {
        return None;
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = without_verbatim_prefix(std::fs::canonicalize(&path).ok()?);
            passes(&target).then_some(target)
        }
        Ok(_) => Some(path),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(path),
        Err(_) => None,
    }
}

/// `canonicalize` on Windows answers in the verbatim form; a resolved base
/// reads like any other path once the verbatim prefix is rebuilt in its
/// plain spelling: a verbatim disk (`\\?\C:\…`) becomes `C:\…`, a verbatim
/// UNC share (`\\?\UNC\server\share\…`) becomes `\\server\share\…`. Every
/// other path, including the other verbatim forms (a volume GUID), has no
/// plain spelling and is kept as is; it is still a valid path. Off Windows
/// no path carries a prefix, so this is the identity.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    let mut plain = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => OsString::from(format!("{}:", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => {
            let mut unc = OsString::from(r"\\");
            unc.push(server);
            unc.push(r"\");
            unc.push(share);
            unc
        }
        _ => return path,
    };
    plain.push(r"\");
    if components.clone().next() == Some(Component::RootDir) {
        components.next();
    }
    PathBuf::from(plain).join(components.as_path())
}

/// The config directory read through `env`: `$XDG_CONFIG_HOME/relate/`,
/// else `~/.config/relate/`, else `%APPDATA%\relate\`, else
/// `%USERPROFILE%\.config\relate\`. `None` when no base resolves. The
/// Windows bases resolve only when the POSIX pair does not, so a
/// POSIX-style shell on Windows keeps the `~/.config` path.
pub fn config_dir_with(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(xdg) = absolute_base(env, "XDG_CONFIG_HOME") {
        return Some(xdg.join(CONFIG_DIR_NAME));
    }
    if let Some(home) = absolute_base(env, "HOME") {
        return Some(home.join(".config").join(CONFIG_DIR_NAME));
    }
    if let Some(appdata) = absolute_base(env, "APPDATA") {
        return Some(appdata.join(CONFIG_DIR_NAME));
    }
    absolute_base(env, "USERPROFILE").map(|profile| profile.join(".config").join(CONFIG_DIR_NAME))
}

/// [`config_dir_with`] over the process environment; a variable that is
/// not valid UTF-8 names no base.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_with(&|key| std::env::var(key).ok())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The verbatim prefixes `canonicalize` answers in on Windows rebuild
    /// to their plain spelling; a verbatim form with no plain spelling, and
    /// a path already plain, are kept as they are.
    #[test]
    fn a_verbatim_prefix_rebuilds_to_its_plain_spelling() {
        for (verbatim, plain) in [
            (r"\\?\C:\Users\u", r"C:\Users\u"),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\server\share\home\u", r"\\server\share\home\u"),
            (r"\\?\UNC\server\share", r"\\server\share\"),
            (r"\\?\Volume{0000}\u", r"\\?\Volume{0000}\u"),
            (r"C:\Users\u", r"C:\Users\u"),
        ] {
            assert_eq!(
                without_verbatim_prefix(PathBuf::from(verbatim)),
                PathBuf::from(plain),
                "{verbatim}"
            );
        }
    }
}
