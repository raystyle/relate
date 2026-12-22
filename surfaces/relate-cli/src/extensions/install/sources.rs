//! The install flow's source adapters (ADR-0431 §4-§6, ADR-0449): each
//! trust tier's fetch-and-stage step. The channel verifies the signed
//! index against the pinned key, resolves the row, downloads through the
//! route machinery and checks the signed row's SHA256; the GitHub pin
//! tier resolves the tag's commit and the asset's SHA256 and compares
//! them against the per-user trust store before any fetch; the URL tier's
//! transport gate is the act's one integrity leg; the local directory
//! tier copies exactly the accounted set, and the remote loose-files tier
//! ([`install_from_url_files`], ADR-0431 §5's `--from URL`) fetches it.
//! Every adapter stages exactly the accounted set — the tarball tiers
//! through the closed member contract (`unpack`), the two loose-files
//! tiers through [`stage_accounted_set`] — and runs the same preflight
//! checks.

use std::path::Path;

use crate::extensions::github;
use crate::extensions::manifest::Manifest;
use crate::extensions::provenance::Pin;
use crate::extensions::source::{Approval, GithubSpec};
use crate::extensions::trust::TrustStore;
use crate::extensions::{channel, unpack};
use crate::release_channel::download_route::probe_route_at;
use crate::release_channel::http::{approved_transport, download_asset, AssetRequest};
use crate::release_channel::sha256_hex;

use super::checks::{check_manifest, check_source_writable, source_mode};
use super::error::InstallError;
use super::{io, GithubResolver};

/// The default source (ADR-0431 §4): fetch the channel index and its
/// signature, verify the SSHSIG against the pinned key, resolve the row
/// (name, version, platform asset — the protocol pre-check fires before
/// the download), download the tarball through the route machinery,
/// verify its SHA256 against the signed row, and unpack into staging.
/// Steps 2-4 are [`install_from_index`] over the just-verified document;
/// the split is the registry's injectable shape (the `load`/`load_with`
/// pattern) — the channel e2e stops at the signature gate (the pinned
/// release key never verifies a fixture-key signature, and the ADR pins
/// no key seam), so the post-signature steps are unit-driven with the
/// fixture index against a loopback route.
pub(super) fn install_from_channel(
    name: &str,
    version: Option<&str>,
    staged: &Path,
) -> Result<(String, Manifest), InstallError> {
    let index = channel::fetch_verified_index()?;
    let base = crate::release_channel::download_route::release_download_base()?;
    install_from_index(&index, name, version, &base, staged)
}

struct PinnedTarball<'a> {
    name: &'a str,
    repo: &'a str,
    base: &'a str,
    tag: &'a str,
    asset: &'a str,
    sha256: &'a str,
    token: Option<&'a str>,
}

pub(super) fn install_from_index(
    index: &channel::ChannelDocument,
    name: &str,
    version: Option<&str>,
    base: &str,
    staged: &Path,
) -> Result<(String, Manifest), InstallError> {
    let row = channel::resolve_row(index, name, version)?;
    let token = crate::release_channel::env_nonempty("GITHUB_TOKEN")?;
    let manifest = probe_verified_tarball(
        PinnedTarball {
            name,
            repo: crate::release_channel::REPO,
            base,
            tag: row.tag,
            asset: row.asset,
            sha256: &row.sha256,
            token: token.as_deref(),
        },
        staged,
    )?;
    Ok((row.tag.to_string(), manifest))
}

fn probe_verified_tarball(
    tarball: PinnedTarball<'_>,
    staged: &Path,
) -> Result<Manifest, InstallError> {
    let needed = [tarball.asset];
    let probe = probe_route_at(
        tarball.repo,
        tarball.base,
        tarball.tag,
        tarball.asset,
        &needed,
        tarball.token,
        Some(&format!(
            "install the package from a local directory: \
             relate extension install {} --from DIR",
            tarball.name
        )),
    )?;
    crate::print_advisory_note(probe.note.as_deref());
    let bytes = probe.probe_bytes;
    verify_checksum(tarball.asset, tarball.sha256, &bytes)?;
    unpack_and_check(tarball.name, &bytes, staged)
}

/// The one checksum gate both pinned tiers apply to a fetched tarball: the
/// bytes' SHA256 must equal the signed (channel) or resolved (GitHub) value,
/// else the install stops before anything is unpacked.
fn verify_checksum(asset: &str, expected: &str, bytes: &[u8]) -> Result<(), InstallError> {
    let actual = sha256_hex(bytes);
    if actual == expected {
        Ok(())
    } else {
        Err(InstallError::Runtime(format!(
            "checksum verification failed for {asset} (expected {expected}, got {actual}); \
             not installing"
        )))
    }
}

/// The third-party tiers' one transport gate (§6, and §5's remote
/// `--from`): no signature covers a third-party fetch, so the transport
/// is the act's one leg of integrity — https, or plain http to the
/// loopback interface. The one shared predicate is
/// `release_channel::http::approved_transport`; this helper is the one
/// wording of the refusal, parameterized only by the flag the invoker
/// named, so `--url` and `--from` cannot drift apart.
fn require_approved_transport(flag: &str, url: &str) -> Result<(), InstallError> {
    if approved_transport(url) {
        Ok(())
    } else {
        Err(InstallError::Usage(format!(
            "{flag} accepts only https URLs (or plain http to the loopback \
             interface); '{url}' is neither"
        )))
    }
}

/// The explicit third-party trust act (§6): the URL names the package
/// tarball at an https source the invoker chooses — no signature exists
/// to check, so the tier's transport is the act's one leg of integrity
/// and a non-https URL is an authored refusal before any fetch. The
/// trust act is the invocation itself. Fetch, unpack under the same
/// closed member contract, run the same checks, and record the URL as
/// provenance. The loud install line at the end names the package, its
/// version, and the URL it came from.
pub(super) fn install_from_url(
    name: &str,
    url: &str,
    staged: &Path,
) -> Result<(String, Manifest), InstallError> {
    require_approved_transport("--url", url)?;
    let tarball = fetch(url, "the package tarball")?;
    let manifest = unpack_and_check(name, &tarball, staged)?;
    Ok((url.to_string(), manifest))
}

/// One staged-from source file's checks: a regular file (no symlink, the
/// package contract), not writable by group or other; returns its mode so
/// the executable's can ride to the staged copy.
fn check_source_file(path: &Path) -> Result<u32, InstallError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| InstallError::Runtime(format!("reading {} failed: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(InstallError::Runtime(format!(
            "{} is not a regular file (the package contract is regular files only)",
            path.display()
        )));
    }
    let mode = source_mode(&meta);
    check_source_writable(path, mode)?;
    Ok(mode)
}

/// The local directory trust act (§5): `--from DIR` points at an unpacked
/// package directory — the posture `pull --from FILE` pinned (ADR-0080
/// §3): whoever provisions the directory owns what is in it. The
/// manifest, protocol and collision checks run unchanged; exactly the
/// accounted files are copied into place, the executable resolving
/// inside the directory it is named in (the source directory is left
/// untouched), the provenance recorded as the local path.
///
/// The copy lands under the unpacker's landing-mode policy, not the
/// source's: the executable's mode is masked to `0755` through
/// [`unpack::apply_mode`] (ADR-0431 §2's one masking rule), and a source
/// file a group or another account can write is refused before the copy —
/// the source directory is the invoker's, but a writable-by-others
/// executable is a file a third account could swap between the checks and
/// the landing.
pub(super) fn install_from_dir(
    name: &str,
    dir: &str,
    staged: &Path,
) -> Result<(String, Manifest), InstallError> {
    let source = Path::new(dir);
    let manifest_path = source.join(relate_codec_host::registry::MANIFEST_FILE);
    let manifest_bytes = std::fs::read(&manifest_path).map_err(|e| {
        InstallError::Runtime(format!("reading {} failed: {e}", manifest_path.display()))
    })?;
    let manifest = decode_manifest(name, &manifest_bytes)?;
    check_manifest(name, &manifest)?;
    let executable = source.join(manifest.executable());
    // The accounted files are regular files — the closed contract's
    // parity (§2: regular files only), so a directly symlinked manifest
    // or executable refuses (the regular-file check), and an
    // intermediate-directory symlink refuses at the containment below.
    // The same stat carries the source mode the executable may land with
    // (the manifest's own mode never rides: it is staged with
    // `fs::write`, which creates a fresh file).
    //
    // Ownership is deliberately NOT checked against the current uid: the
    // invoker names a local directory and the host runs the child as that
    // same user, so an install grants nothing the invoker could not get by
    // executing the source file directly; and std has no portable
    // identity source in this tree to compare against. The write bits
    // below are the property that actually widens who may rewrite the
    // installed executable, so they are the one checked.
    check_source_file(&manifest_path)?;
    let executable_mode = check_source_file(&executable)?;
    // The executable must RESOLVE inside the source directory, not
    // merely be spelled inside it — a `bin` symlink pointing elsewhere
    // would otherwise carry out-of-directory content in through a
    // lexically-inside name, past the regular-file check above (the
    // file it reaches is a regular file). Canonicalize both sides and
    // contain: the executable's fully-resolved path stays under the
    // source directory's own.
    let rooted = std::fs::canonicalize(source)
        .map_err(|e| io("resolving the package directory", source, &e))?;
    let resolved = std::fs::canonicalize(&executable)
        .map_err(|e| io("resolving the executable", &executable, &e))?;
    if !resolved.starts_with(&rooted) {
        return Err(InstallError::Runtime(format!(
            "{} resolves outside the package directory (to {}); --from copies only files \
             inside the directory it is given",
            executable.display(),
            resolved.display()
        )));
    }
    // Copy exactly the accounted set through the shared staging step
    // (nothing else rides — the installed dir holds the manifest, the
    // executable, and the marker, the same invariant the unpacker
    // enforces for tarballs). The copy's mode rides through the one
    // masking policy: `fs::copy` carries the source's mode, including
    // setuid/setgid/sticky, and `apply_mode` masks it exactly as the
    // unpacker masks a tarball member's mode (ADR-0431 §2), so a `--from`
    // install and an unpacked install land the same permission shape.
    stage_accounted_set(
        staged,
        &manifest_bytes,
        manifest.executable(),
        executable_mode,
        |dest| std::fs::copy(&executable, dest).map(|_| ()),
    )?;
    Ok((dir.to_string(), manifest))
}

/// Decode a package's manifest bytes with the one refusal (ADR-0429 §6's
/// malformed-manifest text, which the registry's own strict decode
/// words): every tier's decode goes through here, so the wording has one
/// home.
fn decode_manifest(name: &str, bytes: &[u8]) -> Result<Manifest, InstallError> {
    serde_json::from_slice(bytes)
        .map_err(|e| InstallError::Usage(format!("extension '{name}': invalid manifest: {e}")))
}

/// One unsigned fetch through the route machinery (the `--url` tier's
/// wording, one policy for every third-party download): fetch `url`'s
/// bytes for `asset` — the one noun phrase the request label and the
/// failure text both spell, so the two cannot drift — and wrap a failure
/// as the runtime refusal naming the asset and the URL.
fn fetch(url: &str, asset: &str) -> Result<Vec<u8>, InstallError> {
    download_asset(AssetRequest {
        url,
        name: asset,
        token: None,
        accept: None,
    })
    .map_err(|e| {
        InstallError::Runtime(format!(
            "could not download {asset} from {url}: {}",
            e.into_channel_error()
        ))
    })
}

/// Stage one loose-files package's accounted set — the manifest and the
/// executable, nothing else — the one staging step both loose-files tiers
/// run (the local directory, ADR-0431 §5, and the remote URL, §5's remote
/// form): the manifest bytes land under the one manifest filename, the
/// executable's folder is created (the manifest's relative path decides
/// it — `check_manifest` has proven that path non-empty and inside the
/// package folder), `land_executable` writes the bytes, and the
/// executable's mode is applied through the one landing-mode policy
/// (`unpack::apply_mode`, ADR-0431 §2).
fn stage_accounted_set(
    staged: &Path,
    manifest_bytes: &[u8],
    executable: &Path,
    mode: u32,
    land_executable: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), InstallError> {
    std::fs::write(
        staged.join(relate_codec_host::registry::MANIFEST_FILE),
        manifest_bytes,
    )
    .map_err(|e| io("staging the manifest", staged, &e))?;
    let staged_executable = staged.join(executable);
    std::fs::create_dir_all(
        staged_executable
            .parent()
            .expect("the executable is a non-empty relative path"),
    )
    .map_err(|e| io("staging the executable", staged, &e))?;
    land_executable(&staged_executable).map_err(|e| io("staging the executable", staged, &e))?;
    unpack::apply_mode(&staged_executable, mode)
        .map_err(|e| io("staging the executable", staged, &e))
}

/// The remote `--from URL` install (ADR-0431 §5's remote form): the URL
/// names the manifest — or a path `extension.json` is appended to — and
/// the executable is fetched from the manifest's own folder, joined by
/// the manifest's relative `executable` path (the layout decisions are
/// [`url_layout`]'s). The tier is the third-party one (§6's posture: no
/// signature covers the fetch, so the transport gate is the act's one
/// leg of integrity), the manifest, protocol and collision checks run
/// unchanged (the escaping-executable rule refuses `..` and absolute
/// spellings *before* the executable is fetched), and there is no
/// tarball and no member-mode field, so the executable lands with the
/// fixed `755` mode through the one landing-mode policy
/// (`unpack::apply_mode`). The staged package is exactly the manifest
/// plus the executable — the same accounted set the local-directory tier
/// copies — and the provenance records the URL as the invoker named it
/// (pre-rewrite: the pasted blob URL is the act, the rewrite is
/// mechanical).
pub(super) fn install_from_url_files(
    name: &str,
    url: &str,
    staged: &Path,
) -> Result<(String, Manifest), InstallError> {
    use super::url_layout::{executable_url, github_raw_url, manifest_url};
    require_approved_transport("--from", url)?;
    let base = github_raw_url(url)?;
    let manifest_target = manifest_url(&base);
    let manifest_bytes = fetch(&manifest_target, "the package manifest")?;
    let manifest = decode_manifest(name, &manifest_bytes)?;
    check_manifest(name, &manifest)?;
    let executable_target = executable_url(&manifest_target, manifest.executable());
    let executable_bytes = fetch(&executable_target, "the executable")?;
    stage_accounted_set(
        staged,
        &manifest_bytes,
        manifest.executable(),
        0o755,
        |dest| std::fs::write(dest, &executable_bytes),
    )?;
    Ok((url.to_string(), manifest))
}

pub(super) fn install_from_github(
    name: &str,
    spec: &GithubSpec,
    approval: Option<&Approval>,
    github_route: GithubResolver<'_>,
    trust: &TrustStore,
    staged: &Path,
) -> Result<(String, Pin, Manifest), InstallError> {
    let route = github_route(&spec.repo)?;
    let resolved = github::resolve(
        &spec.repo,
        name,
        &spec.pin,
        &route.api_base,
        route.token.as_deref(),
    )?;
    let pin = resolved.pin(&spec.repo);
    compare_pin(name, trust.get(name), &pin, approval)?;

    let manifest = probe_verified_tarball(
        PinnedTarball {
            name,
            repo: &spec.repo,
            base: &route.download_base,
            tag: &pin.tag,
            asset: &resolved.asset,
            sha256: &pin.asset_sha256,
            token: route.token.as_deref(),
        },
        staged,
    )?;
    Ok((format!("{}@{}", spec.repo, pin.tag), pin, manifest))
}

/// The pin comparison (ADR-0449): a first install (no recorded pin) is
/// approved by the invocation itself; the same pin reinstall proceeds
/// silently; any difference — a moved tag, a changed asset, another
/// repository — refuses unless the invocation re-approves it, and
/// `--approve <sha>` accepts only a pin that resolves to exactly that
/// commit.
pub(super) fn compare_pin(
    name: &str,
    recorded: Option<&Pin>,
    resolved: &Pin,
    approval: Option<&Approval>,
) -> Result<(), InstallError> {
    // The approval decides first, one exhaustive match over the choice:
    // `--approve` names the commit the pin must resolve to (a mismatch
    // refuses before any "unchanged" shortcut, so a wrong approval never
    // passes silently; a match accepts whatever the store held), and
    // `--re-approve` accepts whatever the pin resolves to now.
    // The rules, each with its own case and one exit: `--approve` names the
    // commit the pin must resolve to (checked before any "unchanged"
    // shortcut, so a wrong approval never passes silently); a matching
    // approval or a `--re-approve` accepts whatever the store held; with
    // nothing approved, a first install is approved by the invocation
    // itself, an unchanged pin passes, and a moved pin refuses.
    let refusal = match (approval, recorded) {
        (Some(Approval::Approve(approved)), _) if approved != &resolved.commit => Some(format!(
            "extension '{name}' resolves to commit {}, not the approved commit {approved}; \
             nothing installed",
            resolved.commit
        )),
        (Some(Approval::Approve(_) | Approval::ReApprove), _) => None,
        (None, None) => None,
        (None, Some(recorded)) if recorded == resolved => None,
        (None, Some(recorded)) => Some(format!(
            "extension '{name}' is pinned to {}@{} (commit {}, asset sha256 {}); {}@{} now \
             resolves to commit {}, asset sha256 {}; refusing before any fetch — re-approve \
             with --re-approve or --approve <commit-sha>",
            recorded.repo,
            recorded.tag,
            recorded.commit,
            recorded.asset_sha256,
            resolved.repo,
            resolved.tag,
            resolved.commit,
            resolved.asset_sha256
        )),
    };
    refusal.map_or(Ok(()), |detail| Err(InstallError::Runtime(detail)))
}

/// Unpack a tarball into `staged` and run the staged-package checks
/// (§4 steps 4-5): the closed member contract, then the manifest decode,
/// the escaping-executable rule, the member accounting, the manifest's
/// name agreement, and the protocol the host speaks — every ADR-0429
/// load refusal plus the protocol check (§8) at install time, so an
/// install that would fail at load fails here. Returns the decoded
/// manifest (the caller reads the version from it for the loud line).
fn unpack_and_check(name: &str, tarball: &[u8], staged: &Path) -> Result<Manifest, InstallError> {
    let members = unpack::unpack(tarball, staged)?;
    let manifest_name = relate_codec_host::registry::MANIFEST_FILE;
    let manifest_bytes = std::fs::read(staged.join(manifest_name)).map_err(|e| {
        InstallError::Runtime(format!(
            "the package tarball does not carry a readable {manifest_name}: {e}"
        ))
    })?;
    let manifest = decode_manifest(name, &manifest_bytes)?;
    check_manifest(name, &manifest)?;
    // The member accounting (§2): exactly the files the manifest accounts
    // for — `extension.json` and the executable — nothing else, in any
    // order.
    let mut accounted = vec![
        relate_codec_host::registry::MANIFEST_FILE.to_string(),
        manifest.executable().display().to_string(),
    ];
    let mut carried: Vec<String> = members;
    accounted.sort();
    carried.sort();
    if carried != accounted {
        return Err(InstallError::Runtime(format!(
            "the tarball's members ({}) are not the package the manifest accounts for ({})",
            carried.join(", "),
            accounted.join(", ")
        )));
    }
    Ok(manifest)
}
