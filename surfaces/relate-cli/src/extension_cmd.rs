//! `relate extension init|install|list|remove|check` orchestration
//! (ADR-0431 §3): the lifecycle verbs that scaffold a package, put one on
//! the machine, list what is on it (and what the signed channel offers),
//! take one off, and check a package directory against the mount's contract
//! before it is installed. `init` is dependency-free — it writes generated
//! files and nothing else ([`crate::extension_init`]); `check` is
//! dependency-free too (no store, no network); the network rides the install
//! verbs only.
//!
//! `list` and `remove` are dependency-free (the `extensions` feature):
//! they read the local registry and the provenance markers, offline,
//! never a fetch (ADR-0431 §4: the network is touched only by the
//! install verb and `list --available`). `install` and `--available`
//! ride the `extension-install` feature — the network dependencies gate
//! the install verbs only (§3).
//!
//! Exit codes follow ADR-0431 §3 (ADR-0430 §5's split): the parse's flag
//! problems and the manifest problems exit 2 through the hand-rolled
//! parser's usage-error convention; name-resolution, environment, network,
//! verification and unpack failures exit 1 through this module's error
//! returns. A build with `extensions` but without `extension-install`
//! keeps `list` and `remove` and answers `install` with the not-included
//! error for the action (§3) — one level under the command's own
//! not-included wording (ADR-0104), printed here because the action is
//! parsed but the feature is off.

use relate_formatter::sanitize_error_text;

use crate::parse_error::ParseError;

use crate::extension_init::InitSpec;
use crate::extensions::provenance::{Provenance, MARKER_FILE};
use crate::extensions::registry::PackageRegistry;
use crate::extensions::source::{
    is_full_commit_sha, Approval, GithubSpec, InstallArgs, InstallSource,
};
use crate::extensions::trust::{trust_path, TrustStore};

/// The action word the telemetry event carries (ADR-0431 §3: the `skill`
/// command's pattern — `&'static str`s, never a package name, ADR-0079
/// anonymity).
const ACTION_INIT: &str = "init";
const ACTION_INSTALL: &str = "install";
const ACTION_LIST: &str = "list";
const ACTION_REMOVE: &str = "remove";
const ACTION_CHECK: &str = "check";

/// What `relate extension` should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExtensionAction {
    /// `extension init <name> [--lang sh|py|ts|rust]` (ADR-0431 §3):
    /// scaffold a package directory from a language template. Parsed and
    /// run in every build that carries `extensions` — it needs no network
    /// and no store (ADR-0137).
    Init(InitSpec),
    /// `extension install <name> [--github REPO@TAG|@SHA] [--url URL]
    /// [--from DIR|URL] [--version V] [--force] [--re-approve |
    /// --approve SHA]`
    /// (ADR-0431 §3, ADR-0449). Parsed in every build; the install itself
    /// rides the `extension-install` feature and answers with the
    /// not-included error in a build without it (ADR-0137).
    Install(InstallArgs),
    /// `extension list [--available | --trust]` (ADR-0431 §9, ADR-0449):
    /// the installed set, offline; with `--available` (compiled with
    /// `extension-install`) the signed channel's catalog; with `--trust`
    /// the recorded GitHub pins.
    List(ListMode),
    /// `extension remove <name> [--forget-pin]` (ADR-0431 §3, ADR-0449):
    /// take one package off, optionally clearing its recorded pin.
    Remove {
        /// The mount name.
        name: String,
        /// `--forget-pin`: also clear the trust store entry — without it
        /// the pin outlives the package and a reinstall is still compared.
        forget_pin: bool,
    },
    /// `extension check <dir>` (ADR-0429 §6, ADR-0447): run a package
    /// directory through the mount's six stages — load, executable, spawn,
    /// the handshake, the tool table — without a store. Dependency-free
    /// like `list` and `remove`: no network, no store, nothing written.
    Check { dir: String },
}

/// Which question `extension list` answers: the two flags are mutually
/// exclusive at the grammar, so the mode is one value, never a bool pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListMode {
    /// No flag: the installed set, offline.
    Installed,
    /// `--available`: read the channel index (verified as the install
    /// reads it) and answer what exists to install.
    Available,
    /// `--trust`: print the recorded `--github` pins (the per-user trust
    /// store), offline.
    Trust,
}

impl ExtensionAction {
    /// The CLI spelling of the action (also the telemetry event value).
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            ExtensionAction::Init(_) => ACTION_INIT,
            ExtensionAction::Install(_) => ACTION_INSTALL,
            ExtensionAction::List(_) => ACTION_LIST,
            ExtensionAction::Remove { .. } => ACTION_REMOVE,
            ExtensionAction::Check { .. } => ACTION_CHECK,
        }
    }
}

/// Parse the argument tail after the `extension` verb: `init <name>
/// [--lang sh|py|ts|rust]`, `install <name> [--github REPO@TAG|@SHA]
/// [--url URL] [--from DIR|URL] [--version V] [--force] [--re-approve |
/// --approve SHA]`, `list [--available | --trust]`, `remove <name>
/// [--forget-pin]`, `check <dir>` (ADR-0431 §3, ADR-0449 — the
/// resource-action shape: exactly one positional (the name) on `init`,
/// `install` and `remove`, one (the directory) on `check`, none on `list`;
/// the action names are closed). Pure — returns the usage-error message
/// instead of exiting, so the grammar is unit-testable; the lifecycle
/// wrapper turns `Err` into the exit-2 convention.
pub(crate) fn parse_extension_args(rest: &[String]) -> Result<ExtensionAction, ParseError> {
    let Some((action_arg, rest)) = rest.split_first() else {
        return Err("extension requires an action (init, install, list, remove or check)".into());
    };
    match action_arg.as_str() {
        ACTION_INIT => crate::extension_init::parse_init_args(rest).map(ExtensionAction::Init),
        ACTION_INSTALL => parse_install(rest),
        ACTION_LIST => parse_list(rest),
        ACTION_REMOVE => parse_remove(rest),
        ACTION_CHECK => parse_check(rest),
        other => Err(ParseError::unexpected("extension", other)),
    }
}

/// One pre-approval source flag parked during `extension install` parsing:
/// one variant per source flag (`--url`, `--from`, `--github`), carrying its
/// flag spelling for once-only and pair refusals.
#[derive(Clone)]
enum SourceFlag {
    Url(String),
    From(String),
    FromUrl(String),
    Github(GithubSpec),
}

impl SourceFlag {
    fn flag(&self) -> &'static str {
        match self {
            Self::Url(_) => "--url",
            Self::From(_) | Self::FromUrl(_) => "--from",
            Self::Github(_) => "--github",
        }
    }
}

fn resolve_source(
    source: Option<SourceFlag>,
    approval: Option<Approval>,
    version: Option<String>,
) -> Result<InstallSource, ParseError> {
    let resolved = match (source, approval) {
        (Some(SourceFlag::Github(spec)), approval) => InstallSource::Github { spec, approval },
        (_, Some(_)) => {
            return Err(
                "extension install: --re-approve and --approve <commit-sha> only apply to \
                 --github installs"
                    .into(),
            );
        }
        (Some(SourceFlag::Url(url)), None) => InstallSource::Url(url),
        (Some(SourceFlag::From(dir)), None) => InstallSource::From(dir),
        (Some(SourceFlag::FromUrl(url)), None) => InstallSource::FromUrl(url),
        (None, None) => return Ok(InstallSource::Channel { version }),
    };
    if version.is_some() {
        return Err(
            "extension install: --version is not valid with --url, --from or --github \
             (the named source already determines the version)"
                .into(),
        );
    }
    Ok(resolved)
}

/// The `install` grammar: one positional (the package name) and the source
/// flags — `--github`, `--url` and `--from` are mutually exclusive,
/// `--version` is invalid beside any of them, and re-approval flags require
/// `--github` (ADR-0431 §3, ADR-0449). Source flags park in [`SourceFlag`]
/// during the loop and assemble into [`InstallSource`] once in
/// [`resolve_source`].
fn parse_install(rest: &[String]) -> Result<ExtensionAction, ParseError> {
    use crate::parse_error::{flag_once, set_once};
    let mut name: Option<String> = None;
    let mut source: Option<SourceFlag> = None;
    let mut version: Option<String> = None;
    let mut approval: Option<Approval> = None;
    let mut force = false;
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => {
                let value = crate::parse_error::flag_value(
                    &mut args,
                    "--url",
                    "a value (the package tarball URL)",
                )?;
                set_source(&mut source, SourceFlag::Url(value.clone()))?;
            }
            "--from" => {
                let value = crate::parse_error::flag_value(
                    &mut args,
                    "--from",
                    "a value (a package directory, or the manifest's URL)",
                )?;
                let variant = if crate::plaintext::is_http_scheme(value) {
                    SourceFlag::FromUrl(value.clone())
                } else {
                    SourceFlag::From(value.clone())
                };
                set_source(&mut source, variant)?;
            }
            "--version" => {
                let value = crate::parse_error::flag_value(
                    &mut args,
                    "--version",
                    "a value (a channel version)",
                )?;
                set_once(
                    "extension install",
                    &mut version,
                    "--version",
                    value.clone(),
                )?;
            }
            "--github" => {
                let value = crate::parse_error::flag_value(
                    &mut args,
                    "--github",
                    "a value (owner/repo@tag or owner/repo@<full-commit-sha>)",
                )?;
                let spec = GithubSpec::parse(value)
                    .map_err(|message| ParseError::from(format!("extension install: {message}")))?;
                set_source(&mut source, SourceFlag::Github(spec))?;
            }
            "--re-approve" => set_approval(&mut approval, Approval::ReApprove)?,
            "--approve" => {
                let value = crate::parse_error::flag_value(
                    &mut args,
                    "--approve",
                    "a value (the full 40-hex commit sha to re-approve)",
                )?;
                if !is_full_commit_sha(value) {
                    return Err(
                        "extension install --approve requires a full 40-hex commit sha".into(),
                    );
                }
                set_approval(&mut approval, Approval::Approve(value.to_ascii_lowercase()))?;
            }
            "--force" => {
                flag_once("extension install", "--force", &mut force)?;
            }
            other => {
                if name.is_none() {
                    name = Some(other.to_string());
                } else {
                    return Err(ParseError::unexpected("extension install", other));
                }
            }
        }
    }
    let source = resolve_source(source, approval, version)?;
    let Some(name) = name else {
        return Err("extension install requires a package name".into());
    };
    Ok(ExtensionAction::Install(InstallArgs {
        name,
        source,
        force,
    }))
}

/// The `--re-approve` / `--approve` mutual-exclusion text, one spelling:
/// the two flags are one [`Approval`] choice, so the parking helper words
/// its refusal from here.
const APPROVAL_EXCLUSIVE: &str = "extension install: --re-approve and --approve are mutually \
                                 exclusive (both re-approve a resolved pin)";

/// Park one re-approval flag's [`Approval`] — the same park-or-refuse
/// policy as [`set_source`], over the approval vocabulary: an empty slot
/// takes the value, the same choice twice is the once-only refusal, the
/// other choice the mutual-exclusion refusal.
fn set_approval(slot: &mut Option<Approval>, value: Approval) -> Result<(), ParseError> {
    match park(slot, value) {
        Ok(()) => Ok(()),
        Err((held, incoming)) => {
            let held_flag = held.flag();
            let flag = incoming.flag();
            if held_flag == flag {
                Err(crate::parse_error::repeat_error("extension install", flag))
            } else {
                Err(APPROVAL_EXCLUSIVE.into())
            }
        }
    }
}

/// The one park-or-refuse step the grammar's two typed slots share (the
/// source slot and the approval slot): an empty slot takes the value; a
/// slot already holding one hands both values back, and the caller words
/// the refusal from its own flag vocabulary (the same flag twice is the
/// once-only error, two flags the pair error) — the decision lives here
/// once, the texts stay with the flags.
fn park<T: Clone>(slot: &mut Option<T>, value: T) -> Result<(), (T, T)> {
    match slot {
        None => {
            *slot = Some(value);
            Ok(())
        }
        Some(held) => Err((held.clone(), value)),
    }
}

/// Park one source flag's typed variant in the install grammar's one
/// source slot (ADR-0431 §3): a source flag arriving when the slot
/// already holds refuses — the same flag twice is the once-only
/// refusal, a different source flag the pair refusal, each with the
/// grammar's one spelling of that text. This is the source flags' own
/// parking policy (the `--url`/`--from`/`--github` set); the other
/// value flags park through [`set_once`].
fn set_source(slot: &mut Option<SourceFlag>, variant: SourceFlag) -> Result<(), ParseError> {
    match park(slot, variant) {
        Ok(()) => Ok(()),
        Err((held, incoming)) => {
            let held_flag = held.flag();
            let flag = incoming.flag();
            if held_flag == flag {
                return Err(crate::parse_error::repeat_error("extension install", flag));
            }
            let github_pair =
                matches!(held, SourceFlag::Github(_)) || matches!(incoming, SourceFlag::Github(_));
            let text = if github_pair {
                "extension install: --github is mutually exclusive with --url and --from \
                 (each names the install source)"
            } else {
                "extension install: --url and --from are mutually exclusive (they both name \
                 the install source)"
            };
            Err(text.into())
        }
    }
}

/// The `list` grammar: no positional; `--available` once (ADR-0431 §9)
/// or `--trust` once (ADR-0449) — the two flags ask different questions
/// and are mutually exclusive. Parsed in every build (ADR-0137); the
/// channel listing `--available` asks for rides `extension-install` and
/// answers with the not-included error in a build without it, while
/// `--trust` is dependency-free.
fn parse_list(rest: &[String]) -> Result<ExtensionAction, ParseError> {
    use crate::parse_error::flag_once;
    let mut available = false;
    let mut trust = false;
    for arg in rest {
        match arg.as_str() {
            "--available" => flag_once("extension list", "--available", &mut available)?,
            "--trust" => flag_once("extension list", "--trust", &mut trust)?,
            other => return Err(ParseError::unexpected("extension list", other)),
        }
    }
    let mode = match (available, trust) {
        (false, false) => ListMode::Installed,
        (true, false) => ListMode::Available,
        (false, true) => ListMode::Trust,
        (true, true) => {
            return Err(
                "extension list: --trust and --available ask different questions (recorded \
                 pins vs the channel catalog)"
                    .into(),
            )
        }
    };
    Ok(ExtensionAction::List(mode))
}

/// The `remove` grammar: exactly one positional (the package name) and
/// `--forget-pin` (ADR-0449) — `remove` carries no `--force`: a foreign
/// or unknown directory is a refusal naming what it found (ADR-0431 §3).
fn parse_remove(rest: &[String]) -> Result<ExtensionAction, ParseError> {
    use crate::parse_error::flag_once;
    let mut name: Option<String> = None;
    let mut forget_pin = false;
    for arg in rest {
        match arg.as_str() {
            "--forget-pin" => flag_once("extension remove", "--forget-pin", &mut forget_pin)?,
            other if name.is_none() => name = Some(other.to_string()),
            other => return Err(ParseError::unexpected("extension remove", other)),
        }
    }
    let Some(name) = name else {
        return Err("extension remove requires a package name".into());
    };
    Ok(ExtensionAction::Remove { name, forget_pin })
}

/// The `check` grammar: exactly one positional (the package directory) and
/// no flags — the verb reads a directory and opens no store, so there is no
/// store flag to accept: `-d`/`--database` is an unexpected argument here,
/// never a path to check a package against. Parsed in every build
/// (ADR-0137); the verb itself is dependency-free, like `list` and
/// `remove`.
fn parse_check(rest: &[String]) -> Result<ExtensionAction, ParseError> {
    let mut dir: Option<String> = None;
    for arg in rest {
        if dir.is_none() && !arg.starts_with('-') {
            dir = Some(arg.clone());
        } else {
            return Err(ParseError::unexpected("extension check", arg));
        }
    }
    let Some(dir) = dir else {
        return Err("extension check requires a package directory".into());
    };
    Ok(ExtensionAction::Check { dir })
}

/// Run the parsed `extension` command and return the process exit code
/// (the pattern every lifecycle command module follows). Runtime
/// failures print one line through the shared sanitizer and exit 1;
/// the install's exit-2 class
/// ([`crate::extensions::install::error::InstallError`])
/// carries its own code.
pub(crate) fn run(action: ExtensionAction) -> i32 {
    match action {
        ExtensionAction::Init(spec) => crate::extension_init::run(spec),
        ExtensionAction::Install(spec) => run_install_action(spec),
        ExtensionAction::List(mode) => run_list(mode),
        ExtensionAction::Remove { name, forget_pin } => run_remove(&name, forget_pin),
        ExtensionAction::Check { dir } => run_check(&dir),
    }
}

/// The install itself, in the build that carries it: a straight hand-off
/// of the parse's typed [`InstallArgs`] — the grammar boundary already
/// decided the source, nothing is re-derived (or copied) here.
#[cfg(feature = "extension-install")]
fn run_install_action(args: InstallArgs) -> i32 {
    match crate::extensions::install::run_install(&args) {
        Ok(()) => 0,
        Err(err) => {
            crate::print_error(err.stderr_message());
            err.exit_code()
        }
    }
}

/// The not-included error for the action (ADR-0431 §3) in the build
/// without `extension-install`: the command is compiled in, the action's
/// feature is not — the same shape as the command-level wording
/// (ADR-0104), naming the feature that carries it.
#[cfg(not(feature = "extension-install"))]
fn run_install_action(_args: InstallArgs) -> i32 {
    crate::print_error(
        "Error: the 'extension install' action is not included in this build of \
         relate (enable the \"extension-install\" feature)",
    );
    2
}

/// `extension list` (ADR-0431 §9, ADR-0449): the installed set — name,
/// version, tier, source — from the local registry and markers: offline,
/// dependency-free, never a fetch. Zero installed extensions prints
/// nothing (exit 0). `--available` (the `extension-install` build) answers
/// the other question — what exists to install — from the verified
/// channel index, hidden packages staying hidden in no listing, and
/// `--trust` prints the recorded `--github` pins (name, repo, tag,
/// commit, asset SHA256) from the per-user trust store.
fn run_list(mode: ListMode) -> i32 {
    // The recorded pins are the trust store's rows — offline and
    // dependency-free in every `extensions` build (ADR-0449).
    match mode {
        ListMode::Installed => print_rows(installed_rows()),
        ListMode::Trust => print_rows(trust_rows()),
        ListMode::Available => run_list_available(),
    }
}

/// Print the rows (exit 0) or the listing's failure (exit 1).
fn print_rows(rows: Result<Vec<String>, String>) -> i32 {
    match rows {
        Ok(rows) => {
            for row in rows {
                println!("{row}");
            }
            0
        }
        Err(err) => {
            crate::print_error(format!("Error: extension list: {err}"));
            1
        }
    }
}

/// `extension list --available`: the channel listing rides the feature.
#[cfg(feature = "extension-install")]
fn run_list_available() -> i32 {
    print_rows(available_rows())
}

/// A build without the feature answers the parsed flag with the
/// not-included error (ADR-0137), never a silent fallback to the
/// installed set.
#[cfg(not(feature = "extension-install"))]
fn run_list_available() -> i32 {
    crate::print_error(
        "Error: the 'extension list --available' listing is not included in this build \
         of relate (enable the \"extension-install\" feature)",
    );
    2
}

/// The channel catalog's rows (§9), `extension list --available`.
#[cfg(feature = "extension-install")]
fn available_rows() -> Result<Vec<String>, String> {
    let index =
        crate::extensions::channel::fetch_verified_index().map_err(|err| err.to_string())?;
    let registry = PackageRegistry::load().map_err(|err| err.to_string())?;
    let installed = |name: &str| registry.package(name).is_some();
    Ok(crate::extensions::channel::available_rows(
        &index, &installed,
    ))
}

/// The installed set's rows (ADR-0431 §9): the registry's load-order
/// walk, one row per package from its manifest and marker. A broken
/// installed set or a broken marker is the refusal naming the offender
/// (the registry's own pinned texts) — never a partial listing.
fn installed_rows() -> Result<Vec<String>, String> {
    let registry = PackageRegistry::load().map_err(|err| err.to_string())?;
    registry.packages().iter().map(list_row).collect()
}

/// The recorded pins' rows (ADR-0449): one line per trust-store entry —
/// name, repo, tag, commit, asset SHA256 — for `extension list --trust`.
/// Offline and dependency-free in every `extensions` build; no config dir
/// resolving is the same environment failure the install verbs answer.
fn trust_rows() -> Result<Vec<String>, String> {
    let Some(config_dir) = crate::config_dir::config_dir() else {
        return Err(crate::config_dir::no_config_dir_text());
    };
    let store = TrustStore::load(&trust_path(&config_dir)).map_err(|e| e.to_string())?;
    Ok(store
        .rows()
        .map(|(name, pin)| {
            format!(
                "{} {} {} {} {}",
                sanitize_error_text(name),
                sanitize_error_text(&pin.repo),
                sanitize_error_text(&pin.tag),
                sanitize_error_text(&pin.commit),
                sanitize_error_text(&pin.asset_sha256)
            )
        })
        .collect())
}

/// The one line `extension list` prints per installed package (ADR-0431
/// §9): name, version, tier, source — from the local registry and
/// markers, offline. An unmarked package (no marker) lists the copied-in
/// state honestly; a broken marker is the caller's refusal (the error
/// text names the file), never a silent unmarked row.
///
/// Every package-authored fragment — the manifest's name and version,
/// the marker's source — passes through the shared sanitizer on its way
/// into the row, the `print_error` doctrine applied to the listing: a
/// package can never forge a second line or control characters into the
/// verb's output.
fn list_row(package: &crate::extensions::registry::PackageEntry) -> Result<String, String> {
    use crate::extensions::provenance::tier_label;
    let source = match Provenance::read(&package.package_dir).map_err(|e| e.to_string())? {
        Some(provenance) => format!(
            "{} {}",
            tier_label(Some(provenance.tier())),
            sanitize_error_text(provenance.source())
        ),
        None => tier_label(None).to_string(),
    };
    Ok(format!(
        "{} {} {}",
        sanitize_error_text(package.manifest.name()),
        sanitize_error_text(package.manifest.version()),
        source
    ))
}

/// `extension remove <name>` (ADR-0431 §3): the registry resolves the
/// name (a mount name is the one key the dispatch paths resolve,
/// ADR-0429); the marker is required — a foreign or unknown directory is
/// a refusal naming what it found, and there is no `--force`.
fn run_remove(name: &str, forget_pin: bool) -> i32 {
    match remove(name, forget_pin) {
        Ok(()) => 0,
        Err(err) => {
            crate::print_error(format!("Error: extension remove: {err}"));
            1
        }
    }
}

/// The remove flow: resolve `name` through the registry, require the
/// provenance marker, remove the package directory.
fn remove(name: &str, forget_pin: bool) -> Result<(), String> {
    let registry = PackageRegistry::load().map_err(|err| err.to_string())?;
    let Some(package) = registry.package(name) else {
        return Err(format!(
            "no installed extension '{name}' (relate extension list prints the installed set)"
        ));
    };
    let package_dir = &package.package_dir;
    let provenance = Provenance::read(package_dir).map_err(|e| e.to_string())?;
    if provenance.is_none() {
        return Err(format!(
            "refusing to remove {}: no {} marker present (the directory was not installed by \
             relate; remove it manually)",
            package_dir.display(),
            MARKER_FILE
        ));
    }
    // A pin clear is loaded before the package goes, so a malformed trust
    // store refuses while nothing has been removed yet. Without
    // --forget-pin the recorded pin outlives the package (ADR-0449: a
    // reinstall is still compared against it).
    let forget = if forget_pin {
        let Some(config_dir) = crate::config_dir::config_dir() else {
            return Err(crate::config_dir::no_config_dir_text());
        };
        let mut store = TrustStore::load(&trust_path(&config_dir)).map_err(|e| e.to_string())?;
        let cleared = store.remove(name).is_some();
        Some((store, cleared))
    } else {
        None
    };
    std::fs::remove_dir_all(package_dir)
        .map_err(|e| format!("removing {}: {e}", package_dir.display()))?;
    println!("removed extension {name} ({})", package_dir.display());
    if let Some((store, cleared)) = forget {
        store.write().map_err(|e| {
            format!(
                "the package was removed but writing the extension trust store failed \
                     (the recorded pin is still held): {e}"
            )
        })?;
        if cleared {
            println!("forgot the recorded pin for {}", sanitize_error_text(name));
        }
    }
    Ok(())
}

/// `extension check <dir>` (ADR-0429 §6, ADR-0447): the package check. One
/// report line per stage on stdout — the report is the verb's output, not a
/// diagnostic stream — with the failing stage's line naming the stage and
/// its refusal; the exit code is ADR-0430 §5's split for that stage's class
/// (2 for the package's declaration and contents, 1 for what it does when
/// run, 0 for a clean check). The verb is a read of the package directory:
/// it opens no store, writes nothing, and runs no tool.
fn run_check(dir: &str) -> i32 {
    use crate::extensions::check::check;
    use crate::extensions::protocol::READ_DEADLINE;
    let report = check(std::path::Path::new(dir), READ_DEADLINE);
    for line in &report.lines {
        println!("{line}");
    }
    report.exit_code()
}

#[cfg(test)]
mod tests;
