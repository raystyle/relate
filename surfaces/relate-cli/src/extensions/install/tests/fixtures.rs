//! Shared package-artifact builders (decoding manifests and packing
//! tarballs) and the GitHub tier's fixture data (ADR-0449: loopback API
//! response documents and commit consts). The flow drivers (`install_from`,
//! `install_from_remote`, `install_github`) live with `World` in
//! `tests/mod.rs`.

use super::*;
use crate::extensions::source::{GithubPin, GithubSpec};
use relate_test_support::loopback::spawn_scripted_responses_capturing;

/// The two commits the fixture releases resolve to.
pub(super) const COMMIT_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const COMMIT_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The fixture release tag and the host platform's package asset name.
pub(super) const GITHUB_TAG: &str = "v1.2.3";

pub(super) fn github_asset() -> String {
    format!("greet-1.2.3-{}-{}.tar.gz", host().os, host().arch)
}

/// The pack stage's tarball for a package (ADR-0431 §2, the release
/// workflow's pack step in miniature): decode `manifest_text` once and pack
/// its bytes plus the executable member its `executable` names (with the
/// exec bit the contract lands) and any `extra` test members, returning the
/// decoded [`Manifest`] beside the tarball bytes so the text and decode
/// cannot disagree.
pub(super) fn package_artifact_with_extra(
    manifest_text: &str,
    executable_payload: &[u8],
    extra: &[(&str, u32, &[u8])],
) -> (Manifest, Vec<u8>) {
    let manifest: Manifest =
        serde_json::from_str(manifest_text).expect("the package manifest decodes");
    let executable = manifest
        .executable()
        .to_str()
        .expect("the manifest's executable is UTF-8");
    let mut members = vec![
        ("extension.json", 0o644, manifest_text.as_bytes()),
        (executable, 0o755, executable_payload),
    ];
    members.extend_from_slice(extra);
    let bytes = crate::extensions::testtar::tarball(&members);
    (manifest, bytes)
}

/// [`package_artifact_with_extra`] for an ordinary, accounted-members-only
/// package tarball.
pub(super) fn package_artifact(
    manifest_text: &str,
    executable_payload: &[u8],
) -> (Manifest, Vec<u8>) {
    package_artifact_with_extra(manifest_text, executable_payload, &[])
}

/// The greet package artifact (manifest + executable) the GitHub release
/// serves. `payload` varies the executable's bytes, so a test can move
/// the asset's digest without touching the manifest.
pub(super) fn github_artifact_with(payload: &[u8]) -> Vec<u8> {
    package_artifact(&manifest_text("greet", "1.2.3"), payload).1
}

pub(super) fn github_artifact() -> Vec<u8> {
    github_artifact_with(b"#!/bin/sh\n")
}

/// A commit lookup document.
pub(super) fn commit_doc(sha: &str) -> String {
    format!(r#"{{"sha":"{sha}","commit":{{"message":"release"}}}}"#)
}

/// A release document carrying the host platform's greet asset with
/// `digest` (the `sha256:` value GitHub records).
pub(super) fn release_doc(tag: &str, digest: &str) -> String {
    format!(
        r#"{{"tag_name":"{tag}","name":"{tag}","assets":[{{"id":7,"name":"{}","size":4096,"digest":"sha256:{digest}"}}]}}"#,
        github_asset()
    )
}

/// A `--github` spec pinning `owner/repo` at `tag`.
pub(super) fn spec(tag: &str) -> GithubSpec {
    GithubSpec {
        repo: "owner/repo".to_string(),
        pin: GithubPin::Tag(tag.to_string()),
    }
}

pub(super) fn base(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// The API fixture for one resolution: the commit lookup and the release
/// lookup, in the order `resolve_tag` fetches them.
pub(super) fn tag_api(
    commit: &str,
    digest: &str,
) -> (relate_test_support::loopback::CapturingFixture, u16) {
    spawn_scripted_responses_capturing(
        "200 OK",
        vec![commit_doc(commit), release_doc(GITHUB_TAG, digest)],
    )
}
