use super::fixtures::{package_artifact, package_artifact_with_extra};
use super::*;

// --- the signed channel's post-gate steps (ADR-0431 §4 steps 2-4) ---

/// The committed channel-index fixture: the document the publisher's
/// expected output is skeleton-pinned against, whose two platform rows
/// carry the greet tarball's SHA256 — the signed row the install's
/// checksum verifies against.
const CHANNEL_EXTENSIONS_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/extension/extensions.json"
));

/// The fixture signer's SSHSIG over [`CHANNEL_EXTENSIONS_JSON`] and the
/// signer's public half — the first-party chain in miniature (ADR-0431
/// §1): an SSHSIG over the exact index bytes in the release namespace,
/// by a key the verifier pins, just not *the* pinned release key (that
/// refusal is the e2e's — the ADR pins no key seam).
const CHANNEL_TEST_KEY_SIG: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/extension/extensions-test-key.sig"
));
const CHANNEL_TEST_SIGNER_PUB: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/extension/ext-sign-test.pub"
));

/// The committed package tarball the index rows checksum — the bytes the
/// loopback route serves for whichever platform row the host resolves
/// (the fixture's two rows carry this one digest).
const GREET_TARBALL: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/extension/greet-1.2.3-darwin-arm64.tar.gz"
));

/// Verify the fixture signer's SSHSIG over [`CHANNEL_EXTENSIONS_JSON`] —
/// the first-party signature gate in miniature (SSHSIG over the exact index
/// bytes, namespace `relate-release`, against a pinned fixture key).
fn assert_fixture_index_signature_verifies() {
    crate::release_channel::signing::verify_with_key(
        CHANNEL_EXTENSIONS_JSON.as_bytes(),
        CHANNEL_TEST_KEY_SIG.as_bytes(),
        CHANNEL_TEST_SIGNER_PUB,
    )
    .expect("the fixture signature verifies against the fixture signer");
}

/// One completed `install_from_index` attempt against a loopback-served
/// artifact and fresh staging dir: the outcome, the captured HTTP request
/// headers, and the staging dir so callers can inspect landed files or
/// assert staging stayed empty.
struct ChannelRun {
    outcome: Result<(String, Manifest), InstallError>,
    heads: Vec<String>,
    _world: World,
    staged: PathBuf,
}

/// Serve `served_bytes` on loopback, stage a fresh world, and drive
/// `install_from_index` for `name` against `index`.
fn run_channel_install(
    index: &crate::extensions::channel::ChannelDocument,
    name: &str,
    served_bytes: Vec<u8>,
) -> ChannelRun {
    let (fixture, port) = relate_test_support::loopback::spawn_single_response_bytes_capturing(
        "200 OK",
        served_bytes,
    );
    let base = format!("http://127.0.0.1:{port}");
    let world = World::new();
    let staged = staging_dir(&world);
    let outcome = install_from_index(index, name, None, &base, &staged);
    let heads = fixture.join();
    ChannelRun {
        outcome,
        heads,
        _world: world,
        staged,
    }
}

/// Build the channel index row for `manifest` with `sha256`, decode it,
/// serve `served_bytes` on loopback, and run `install_from_index`.
fn run_package_channel_install(
    manifest: &Manifest,
    sha256: &str,
    served_bytes: Vec<u8>,
) -> ChannelRun {
    let index =
        crate::extensions::channel::decode_index(package_index(manifest, sha256).as_bytes())
            .expect("the package index row decodes");
    run_channel_install(&index, manifest.name(), served_bytes)
}

#[test]
fn a_first_party_style_signed_index_installs_the_package_behind_the_gate() {
    // The signature gate is the one step this driver cannot cross for
    // real — the pinned release key never verifies a fixture-key
    // signature and the ADR pins no key seam (the e2e pins that refusal
    // end to end). So the fixture signer's pair carries the same
    // verification shape here (SSHSIG over the exact index bytes,
    // namespace relate-release — the TEST_SIGNER pattern), and the
    // install runs the real steps behind the gate: resolve the host
    // platform's row, download through the route machinery, verify the
    // SHA256 against the signed row, unpack into staging.
    assert_fixture_index_signature_verifies();

    let index = crate::extensions::channel::with_this_host(
        crate::extensions::channel::decode_index(CHANNEL_EXTENSIONS_JSON.as_bytes())
            .expect("the fixture index decodes"),
    );
    let run = run_channel_install(&index, "greet", GREET_TARBALL.to_vec());
    let (source, manifest) = run.outcome.expect("the install lands");
    assert_eq!(source, "relate-extensions-greet-1.2.3");
    // The staged package holds exactly the accounted set, the executable
    // with its exec bit from the member mode (§2).
    assert!(run.staged.join("extension.json").is_file());
    assert!(run.staged.join("greet.sh").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(run.staged.join("greet.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "the executable keeps its exec bit: {mode:o}"
        );
    }
    // The manifest's own version — the loud line reads it back.
    assert_eq!(manifest.version(), "1.2.3");

    // One request: the direct-route download of the host platform's
    // tarball, at the tag/asset path the route builds (§4 step 3 riding
    // ADR-0358's probe machinery).
    assert_eq!(run.heads.len(), 1, "{:?}", run.heads);
    assert!(
        run.heads[0].starts_with(&format!(
            "GET /relate-extensions-greet-1.2.3/greet-1.2.3-{}-{}.tar.gz HTTP/1.1\r\n",
            host().os,
            host().arch
        )),
        "unexpected request: {:?}",
        run.heads[0]
    );
}

#[test]
fn a_tampered_tarball_refuses_at_the_signed_row_checksum() {
    // The signed row's SHA256 is the tarball's authentication (§4 step 3):
    // bytes that do not match refuse with the pinned checksum line before
    // anything unpacks, and nothing lands. (The member-contract refusals
    // of the same unpacker are the `--url` e2e's tampered-tarball test;
    // this is the channel's own gate, in front of the unpack.)
    let index = crate::extensions::channel::with_this_host(
        crate::extensions::channel::decode_index(CHANNEL_EXTENSIONS_JSON.as_bytes())
            .expect("the fixture index decodes"),
    );
    let run = run_channel_install(&index, "greet", b"tampered bytes".to_vec());
    let err = run
        .outcome
        .expect_err("a tampered tarball refuses at the signed row's checksum");
    assert_eq!(err.exit_code(), 1, "{}", err.stderr_message());
    assert_eq!(
        err.stderr_message(),
        format!(
            "Error: extension install: checksum verification failed for greet-1.2.3-{}-{}.tar.gz \
             (expected af7ccfe3866c7dfeef5c75a438d586ce2490fdbb23c3c3ce288d5798610775ad, got {}); \
             not installing",
            host().os,
            host().arch,
            crate::release_channel::sha256_hex(b"tampered bytes")
        )
    );
    // Nothing unpacked into staging: the checksum fires before the unpack.
    assert!(std::fs::read_dir(&run.staged).unwrap().next().is_none());
    assert_eq!(run.heads.len(), 1, "{:?}", run.heads);
}

// --- the walkthrough's own package through the signed channel (LABS-552) ---

/// The git-to-graph crate's committed package manifest — the first-party
/// package the walkthrough installs (LABS-552: `extension install
/// git-to-graph` installs it from the signed channel), included from its
/// live bytes so the driver tracks the crate, never a frozen fixture copy.
const GIT_TO_GRAPH_MANIFEST: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../extensions/relate-git-to-graph/package/extension.json"
));

/// The storage-codec-structured crate's committed package manifest — the
/// first-party folder codec (`kind: codec`, `protocol: relate-codec/1`),
/// included from its live bytes so the driver tracks the crate, never a
/// frozen fixture copy.
const STORAGE_CODEC_STRUCTURED_MANIFEST: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../extensions/relate-storage-codec-structured/package/extension.json"
));

/// The channel index row the release pipeline derives from a crate's
/// manifest: delegates to [`crate::extensions::testkit::channel_index_json`]
/// for the host platform's row with the given artifact's SHA256.
fn package_index(manifest: &Manifest, sha256: &str) -> String {
    crate::extensions::testkit::channel_index_json(
        manifest.name(),
        &[(manifest.version(), manifest.payload().protocol(), sha256)],
    )
}

/// Drive one first-party package through the post-signature channel install
/// steps (ADR-0431 §4 steps 2–4), assert provenance, staged manifest bytes,
/// exec bit and request path, and return the landed [`Manifest`] for
/// kind-specific assertions.
fn assert_first_party_channel_install(manifest_text: &str) -> Manifest {
    let (manifest, artifact) = package_artifact(manifest_text, b"#!/bin/sh\n");
    let name = manifest.name();
    let sha256 = crate::release_channel::sha256_hex(&artifact);
    let run = run_package_channel_install(&manifest, &sha256, artifact);
    let (source, landed) = run.outcome.expect("the channel install lands");

    assert_eq!(
        source,
        format!("relate-extensions-{name}-{}", manifest.version())
    );
    // The staged package is the crate's own manifest plus the executable
    // member its `executable` names, the exec bit preserved (§2).
    assert_eq!(
        std::fs::read(run.staged.join("extension.json")).unwrap(),
        manifest_text.as_bytes(),
        "the crate's committed manifest must land byte for byte"
    );
    assert_eq!(landed.name(), name);
    assert_eq!(landed.version(), manifest.version());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(run.staged.join(landed.executable()))
            .unwrap()
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "the executable keeps its exec bit: {mode:o}"
        );
    }

    // One request: the direct-route download of the host platform's
    // tarball, at the tag/asset path the route builds.
    assert_eq!(run.heads.len(), 1, "{:?}", run.heads);
    let host = host();
    assert!(
        run.heads[0].starts_with(&format!(
            "GET /relate-extensions-{name}-{v}/{name}-{v}-{os}-{arch}.tar.gz HTTP/1.1\r\n",
            v = manifest.version(),
            os = host.os,
            arch = host.arch
        )),
        "unexpected request: {:?}",
        run.heads[0]
    );
    landed
}

/// The walkthrough's channel variant behind the signature gate: the
/// channel e2e stops at the gate (the pinned release key never verifies a
/// fixture-key signature, and the ADR pins no key seam), so the real
/// steps behind it run here over the first-party package itself — the
/// index row the publisher would derive from the crate's manifest, the
/// tarball the pack stage packs, the route download, the signed-row
/// checksum, the unpack — the greet fixture above pins the machinery;
/// this pins the product flowing through it.
#[test]
fn the_walkthroughs_package_installs_from_the_first_party_channel_index() {
    assert_fixture_index_signature_verifies();

    let landed = assert_first_party_channel_install(GIT_TO_GRAPH_MANIFEST);
    assert_eq!(landed.name(), "git-to-graph");
}

/// Bytes swapped after the index was signed refuse at the signed row's
/// checksum (§4 step 3) before anything unpacks into staging.
#[test]
fn the_walkthroughs_tampered_bytes_refuse_at_the_signed_row_checksum() {
    let host = host();
    let (manifest, good) = package_artifact(GIT_TO_GRAPH_MANIFEST, b"#!/bin/sh\n");
    let good_sha = crate::release_channel::sha256_hex(&good);
    let run = run_package_channel_install(&manifest, &good_sha, b"tampered bytes".to_vec());
    let err = run
        .outcome
        .expect_err("swapped bytes refuse at the signed row's checksum");
    assert_eq!(err.exit_code(), 1, "{}", err.stderr_message());
    assert_eq!(
        err.stderr_message(),
        format!(
            "Error: extension install: checksum verification failed for git-to-graph-{v}-{os}-{arch}.tar.gz \
             (expected {good_sha}, got {got}); not installing",
            v = manifest.version(),
            os = host.os,
            arch = host.arch,
            got = crate::release_channel::sha256_hex(b"tampered bytes")
        )
    );
    // The checksum fires before the unpack: staging stays empty.
    assert!(std::fs::read_dir(&run.staged).unwrap().next().is_none());
    assert_eq!(run.heads.len(), 1);
}

/// A checksum-matching smuggled member refuses at member accounting (§2),
/// naming the smuggled member.
#[test]
fn the_walkthroughs_smuggled_member_refuses_at_the_accounting() {
    let (manifest, smuggled) = package_artifact_with_extra(
        GIT_TO_GRAPH_MANIFEST,
        b"#!/bin/sh\n",
        &[("smuggled.txt", 0o644, b"stolen".as_slice())],
    );
    let executable = manifest
        .executable()
        .to_str()
        .expect("the manifest's executable is UTF-8");
    let smuggled_sha = crate::release_channel::sha256_hex(&smuggled);
    let run = run_package_channel_install(&manifest, &smuggled_sha, smuggled);
    let err = run
        .outcome
        .expect_err("a smuggled member refuses at the accounting");
    assert_eq!(err.exit_code(), 1, "{}", err.stderr_message());
    assert_eq!(
        err.stderr_message(),
        format!(
            "Error: extension install: the tarball's members (extension.json, {executable}, \
             smuggled.txt) are not the package the manifest accounts for (extension.json, \
             {executable})"
        )
    );
    assert_eq!(run.heads.len(), 1);
}

/// First-party folder codecs (`kind: codec`, `protocol: relate-codec/1`)
/// ride the same signed channel as command packages: `resolve_row` admits
/// `relate-codec/1` pre-download, and post-unpack `check_manifest` confirms
/// the decoded `CodecManifest` speaks `relate-codec/1`.
#[test]
fn a_first_party_codec_package_installs_from_the_channel_index() {
    let landed = assert_first_party_channel_install(STORAGE_CODEC_STRUCTURED_MANIFEST);
    assert_eq!(landed.name(), "storage-codec-structured");
    assert_eq!(
        landed.payload().protocol(),
        relate_wire::codec::CODEC_PROTOCOL
    );
    assert_eq!(landed.codec_format(), Some("structured"));
}

/// Because the channel index carries `protocol` without `kind`, a package
/// whose manifest declares the other kind's protocol passes pre-download
/// row resolution — and must still be refused post-unpack by
/// `check_manifest` (exit 2, naming the protocol its kind actually serves).
#[test]
fn a_channel_package_declaring_the_other_kinds_protocol_refuses_after_unpack() {
    for source_manifest in [STORAGE_CODEC_STRUCTURED_MANIFEST, GIT_TO_GRAPH_MANIFEST] {
        let source: Manifest =
            serde_json::from_str(source_manifest).expect("the crate's committed manifest decodes");
        let name = source.name();
        let from_protocol = source.payload().served_protocol();
        let other_protocols: Vec<&str> = Manifest::SERVED_PROTOCOLS
            .iter()
            .copied()
            .filter(|&protocol| protocol != from_protocol)
            .collect();
        assert!(!other_protocols.is_empty(), "{name}");

        for to_protocol in other_protocols {
            let mismatched_text = source_manifest.replacen(from_protocol, to_protocol, 1);
            assert_ne!(mismatched_text, source_manifest, "{name}");
            let (manifest, artifact) = package_artifact(&mismatched_text, b"#!/bin/sh\n");
            let sha256 = crate::release_channel::sha256_hex(&artifact);
            let run = run_package_channel_install(&manifest, &sha256, artifact);
            let err = run
                .outcome
                .expect_err("a kind/protocol mismatch must refuse after unpack");
            assert_eq!(err.exit_code(), 2, "{name}: {}", err.stderr_message());
            assert_eq!(
                err.stderr_message(),
                format!(
                    "Error: extension install: package '{name}' {} speaks protocol '{to_protocol}', \
                     but this host speaks '{from_protocol}'",
                    manifest.version(),
                )
            );
            assert_eq!(run.heads.len(), 1, "{name}");
        }
    }
}
