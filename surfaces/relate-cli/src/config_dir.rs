//! The CLI's config directory (ADR-0079 §3, extended by ADR-0545 §6):
//! `$XDG_CONFIG_HOME/relate/` when `$XDG_CONFIG_HOME` is set, non-empty,
//! and absolute, else `~/.config/relate/`, else — the Windows bases —
//! `%APPDATA%\relate\`, finally `%USERPROFILE%\.config\relate\` — the
//! one resolution every config-dir walk shares: telemetry's state,
//! opt-out, and spool files (ADR-0079, ADR-0545) and the extension
//! registry's discovery directory (ADR-0429 §6). The two consumers
//! walked their own copy of this rule before the extension program
//! needed a third; the fact now lives in `relate_codec_host::config_dir`,
//! once, where every surface's codec registry reads it too.

use std::path::PathBuf;

pub(crate) use relate_codec_host::config_dir::config_dir_with;

/// The config directory: `$XDG_CONFIG_HOME/relate/` when
/// `$XDG_CONFIG_HOME` is set, non-empty, and absolute, else
/// `~/.config/relate/`, else `%APPDATA%\relate\`, else
/// `%USERPROFILE%\.config\relate\`. `None` when no base resolves.
///
/// A relative `$XDG_CONFIG_HOME` (or any other base, through the shared
/// `absolute_base` rule), or any base holding a `..` component, is treated
/// as unset, exactly like an empty one: a config dir resolved against the
/// current working directory would make every consumer of this rule cwd-dependent —
/// for the registry's walk that is the drive-by-execution guard undone
/// (ADR-0429 §6: the grammar is a property of the machine, never of the
/// directory the command runs in), so a relative value never names a
/// base.
///
/// The Windows bases resolve only when the POSIX pair does not: stock
/// Windows sets neither `$XDG_CONFIG_HOME` nor `$HOME`, so before
/// ADR-0545 every walk here returned `None` there — telemetry ran
/// stateless (a fresh per-process install ID, a first-run notice that
/// never persisted) and the registry discovered nothing. A POSIX-style
/// shell on Windows (which sets `$HOME`) keeps the `~/.config` path and
/// its existing state; `%APPDATA%` is the Windows-native per-user
/// config root, with `%USERPROFILE%` covering environments that clear
/// it.
///
/// The real-env twin of [`config_dir_with`], called by the telemetry
/// surfaces (`telemetry_cmd`'s runs, the handle's event walks), the
/// feedback verbs (ADR-0588) and the registry's real-env entry
/// (`PackageRegistry::load` in `extensions::registry`, ADR-0429 §6).
pub(crate) fn config_dir() -> Option<PathBuf> {
    config_dir_with(&crate::env::real_env)
}

/// The user-facing hint for the unresolved-base error, stated once
/// beside the resolution it names so the advertised bases cannot drift
/// from the chain. Consumed by the `telemetry` command and the
/// extension surfaces' no-base refusals.
pub(crate) const NO_BASE_HINT: &str = "set $XDG_CONFIG_HOME, $HOME, $APPDATA, or $USERPROFILE";

/// The unresolved-base failure text the extension surfaces return as an
/// `Err` (the install, list and remove verbs): one spelling beside the
/// hint it carries.
#[cfg(feature = "extensions")]
pub(crate) fn no_config_dir_text() -> String {
    format!("no config directory resolves: {NO_BASE_HINT}")
}

/// The unresolved-base refusal, printed and answered with exit 1: one
/// message and one exit code for every config writer, `command` naming the
/// verb whose write could not start (e.g. `telemetry`, `feedback enable`).
pub(crate) fn no_base(command: &str) -> i32 {
    crate::print_error(format!(
        "Error: {command}: cannot resolve a config directory ({NO_BASE_HINT})"
    ));
    1
}

/// Resolve the config directory a stateful command lives in and run it
/// there, or answer the unresolved-base refusal ([`no_base`], exit 1):
/// the one resolve-or-refuse for every config-dir verb.
pub(crate) fn with_config_dir(command: &str, run: impl FnOnce(&std::path::Path) -> i32) -> i32 {
    match config_dir() {
        Some(dir) => run(&dir),
        None => no_base(command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_dir::host_absolute;
    use crate::telemetry::env_of;

    #[test]
    fn config_dir_prefers_xdg_config_home() {
        let dir = config_dir_with(&env_of(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")]));
        assert_eq!(dir, Some(PathBuf::from("/xdg/relate")));
    }

    #[test]
    fn config_dir_falls_back_to_home_dot_config() {
        let dir = config_dir_with(&env_of(&[("HOME", "/home/u")]));
        assert_eq!(dir, Some(PathBuf::from("/home/u/.config/relate")));
        // Empty XDG is treated as unset.
        let dir = config_dir_with(&env_of(&[("XDG_CONFIG_HOME", ""), ("HOME", "/home/u")]));
        assert_eq!(dir, Some(PathBuf::from("/home/u/.config/relate")));
    }

    #[test]
    fn config_dir_none_without_any_base() {
        assert_eq!(config_dir_with(&env_of(&[])), None);
    }

    #[test]
    fn a_relative_xdg_config_home_is_treated_as_unset() {
        // A relative value never names a base: a config dir resolved
        // against the current working directory would make the registry's
        // walk cwd-dependent — the drive-by-execution guard undone
        // (ADR-0429 §6) — so it resolves exactly like an empty one: the
        // $HOME fallback decides, and with nothing else to resolve there
        // is no config dir at all (the consumer's own authored refusal —
        // the install's "no config directory resolves").
        let dir = config_dir_with(&env_of(&[
            ("XDG_CONFIG_HOME", "relconf"),
            ("HOME", "/home/u"),
        ]));
        assert_eq!(dir, Some(PathBuf::from("/home/u/.config/relate")));
        assert_eq!(
            config_dir_with(&env_of(&[("XDG_CONFIG_HOME", "relconf")])),
            None
        );
    }

    #[test]
    fn appdata_resolves_when_the_posix_pair_is_absent() {
        // Stock Windows sets neither XDG nor HOME, so APPDATA — the
        // Windows-native per-user config root — is the first base that
        // can resolve (ADR-0545 §6). The value must be absolute on the
        // host running the test: Windows wants a drive prefix, everything
        // else a leading slash (a real Windows host supplies the former
        // natively).
        let appdata = host_absolute("appdata");
        let dir = config_dir_with(&env_of(&[("APPDATA", appdata.as_str())]));
        assert_eq!(dir, Some(PathBuf::from(appdata).join("relate")));
    }

    #[test]
    fn a_traversing_base_falls_through_to_the_next_tier() {
        // CWE-22: a `..` component disqualifies a base (the shared
        // home_dir rule), so APPDATA's traversing value yields to
        // USERPROFILE instead of steering the config dir elsewhere.
        let appdata = host_absolute("appdata/../windows");
        let profile = host_absolute("users/u");
        let pairs = [
            ("APPDATA", appdata.as_str()),
            ("USERPROFILE", profile.as_str()),
        ];
        assert_eq!(
            config_dir_with(&env_of(&pairs)),
            Some(
                PathBuf::from(profile.as_str())
                    .join(".config")
                    .join("relate")
            )
        );
    }

    #[test]
    fn userprofile_dot_config_is_the_last_resort() {
        let profile = host_absolute("users/u");
        let dir = config_dir_with(&env_of(&[("USERPROFILE", profile.as_str())]));
        assert_eq!(
            dir,
            Some(
                PathBuf::from(profile.as_str())
                    .join(".config")
                    .join("relate")
            )
        );
        // An empty APPDATA is treated as unset, exactly like an empty XDG.
        let dir = config_dir_with(&env_of(&[
            ("APPDATA", ""),
            ("USERPROFILE", profile.as_str()),
        ]));
        assert_eq!(
            dir,
            Some(
                PathBuf::from(profile.as_str())
                    .join(".config")
                    .join("relate")
            )
        );
    }

    #[test]
    fn home_still_wins_over_the_windows_bases() {
        // A POSIX-style shell on Windows sets HOME: its existing
        // ~/.config/relate state must not move under APPDATA.
        let appdata = host_absolute("appdata");
        let profile = host_absolute("users/u");
        let dir = config_dir_with(&env_of(&[
            ("HOME", "/home/u"),
            ("APPDATA", appdata.as_str()),
            ("USERPROFILE", profile.as_str()),
        ]));
        assert_eq!(dir, Some(PathBuf::from("/home/u/.config/relate")));
    }

    #[test]
    fn a_relative_windows_base_never_names_a_base() {
        // The absolute gate on the new bases: a relative value would make
        // the config dir cwd-dependent (the module doc's rule), so it is
        // treated as unset and resolution falls through — to nothing,
        // when no other base is set.
        assert_eq!(
            config_dir_with(&env_of(&[("APPDATA", "relappdata")])),
            None,
            "a relative APPDATA must not resolve"
        );
        assert_eq!(
            config_dir_with(&env_of(&[("USERPROFILE", "relprofile")])),
            None,
            "a relative USERPROFILE must not resolve"
        );
    }
}
