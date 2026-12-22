//! The contract tests of the closed-contract tarball unpacker.

use std::io::Read;

use super::*;
use crate::extensions::testtar::{gzip, tarball};

/// Unpack `bytes` into a fresh staging dir, returning the run's error
/// or member names — the contract tests' one entry point.
fn unpack_into(bytes: &[u8]) -> Result<Vec<String>, InstallError> {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("stage");
    std::fs::create_dir(&staging).unwrap();
    unpack(bytes, &staging)
}

#[test]
fn a_contract_tarball_roundtrips_with_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("stage");
    std::fs::create_dir(&staging).unwrap();
    let manifest = br#"{"kind":"command"}"#;
    let script = b"#!/bin/sh\n";
    let bytes = tarball(&[
        ("extension.json", 0o644, manifest.as_slice()),
        ("greet.sh", 0o755, script.as_slice()),
    ]);
    let members = unpack(&bytes, &staging).unwrap();
    assert_eq!(
        members.iter().map(String::as_str).collect::<Vec<_>>(),
        ["extension.json", "greet.sh"]
    );
    assert_eq!(
        std::fs::read(staging.join("extension.json")).unwrap(),
        manifest
    );
    assert_eq!(std::fs::read(staging.join("greet.sh")).unwrap(), script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(staging.join("greet.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o755,
            "the exec bit lands from the member mode"
        );
        let mode = std::fs::metadata(staging.join("extension.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
    }
}

/// A member mode granting group or other write lands without it: no
/// install creates a file another account could change.
#[cfg(unix)]
#[test]
fn group_and_other_write_bits_never_land_from_a_member_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("stage");
    std::fs::create_dir(&staging).unwrap();
    let bytes = tarball(&[
        ("extension.json", 0o666, b"{}".as_slice()),
        ("run.sh", 0o777, b"#!/bin/sh\n".as_slice()),
        ("tool.sh", 0o4775, b"#!/bin/sh\n".as_slice()),
    ]);
    unpack(&bytes, &staging).unwrap();
    for (member, landed) in [
        ("extension.json", 0o644),
        ("run.sh", 0o755),
        ("tool.sh", 0o755),
    ] {
        let mode = std::fs::metadata(staging.join(member))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, landed, "{member} landed {mode:o}");
    }
}

#[test]
fn a_nested_executable_path_unpacks_under_its_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("stage");
    std::fs::create_dir(&staging).unwrap();
    let bytes = tarball(&[("bin/greet", 0o755, b"run\n")]);
    let members = unpack(&bytes, &staging).unwrap();
    assert_eq!(members[0], "bin/greet");
    assert!(staging.join("bin/greet").is_file());
}

#[test]
fn each_contract_violation_refuses_naming_the_member() {
    let tmp = tempfile::tempdir().unwrap();
    for (i, (case, bytes, needle)) in [
        (
            "a symlink member",
            splice_first_header(tarball(&[("extension.json", 0o644, b"{}")]), |h| {
                h[156] = b'2'
            }),
            "is not a regular file (type flag '2')",
        ),
        (
            "a directory member",
            splice_first_header(tarball(&[("payload/", 0o755, b"")]), |h| h[156] = b'5'),
            "is not a regular file (type flag '5')",
        ),
        (
            "a pax extension member",
            splice_first_header(tarball(&[("PaxHeaders/0/x", 0o644, b"")]), |h| {
                h[156] = b'x'
            }),
            "is not a regular file (type flag 'x')",
        ),
        (
            "an escaping member",
            tarball(&[("../evil.sh", 0o755, b"x")]),
            "member '../evil.sh' escapes the package directory",
        ),
        (
            "an absolute member",
            tarball(&[("/absolute.sh", 0o755, b"x")]),
            "member '/absolute.sh' escapes the package directory",
        ),
        (
            "a duplicate member",
            tarball(&[
                ("extension.json", 0o644, b"{}"),
                ("extension.json", 0o644, b"{}"),
            ]),
            "a duplicate member 'extension.json'",
        ),
        (
            "data after the end marker",
            {
                // The junk lands inside the tar stream, after the two
                // zero blocks — not after the gzip member.
                let bytes = tarball(&[("extension.json", 0o644, b"{}")]);
                let mut gz = flate2::read::GzDecoder::new(bytes.as_slice());
                let mut tar = Vec::new();
                gz.read_to_end(&mut tar).unwrap();
                tar.extend_from_slice(b"trailing junk");
                gzip(&tar)
            },
            "data after its end-of-archive marker",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let staging = tmp.path().join(format!("stage{i}"));
        std::fs::create_dir(&staging).unwrap();
        let err = unpack(&bytes, &staging).unwrap_err();
        assert!(err.to_string().contains(needle), "case {case}: {err}");
        // A mid-archive refusal (duplicate, trailing data) can leave
        // already-written members in the staged dir — it is scratch by
        // design: the installer removes the staged sibling on every
        // error path, so nothing lands at the package target (pinned
        // by `extensions::install`'s no-residue test). The pre-write
        // refusals (type, escape) write nothing at all.
    }
}

#[test]
fn a_truncated_or_corrupt_archive_refuses() {
    let tmp = tempfile::tempdir().unwrap();
    // Truncated payload.
    let full = tarball(&[("extension.json", 0o644, b"{\"kind\":\"command\"}")]);
    let mut cut = full.clone();
    cut.truncate(full.len() - 20);
    let staging = tmp.path().join("stage1");
    std::fs::create_dir(&staging).unwrap();
    // The gzip layer refuses a truncated stream (or the tar layer does,
    // for a truncation that still decodes); either way it is one
    // refusal, never a partial member.
    assert!(unpack(&cut, &staging).is_err());
    // A bad header checksum: flip a name byte after checksumming.
    let mut tar = {
        let mut gz = flate2::read::GzDecoder::new(full.as_slice());
        let mut t = Vec::new();
        gz.read_to_end(&mut t).unwrap();
        t
    };
    tar[3] ^= 0x20; // a name bit the checksum no longer covers
    let corrupt = gzip(&tar);
    let staging = tmp.path().join("stage2");
    std::fs::create_dir(&staging).unwrap();
    let err = unpack(&corrupt, &staging).unwrap_err();
    assert!(
        err.to_string().contains("bad header checksum"),
        "{}",
        err.to_string()
    );
    // Not gzip at all.
    let staging = tmp.path().join("stage3");
    std::fs::create_dir(&staging).unwrap();
    let err = unpack(b"not a tarball", &staging).unwrap_err();
    assert!(
        err.to_string().contains("is not valid gzip"),
        "{}",
        err.to_string()
    );
}

/// The unpack cap: a tarball of more than [`MAX_MEMBERS`] members
/// refuses naming the cap.
#[test]
fn the_member_count_is_capped() {
    let members: Vec<(&str, u32, &[u8])> = (0..MAX_MEMBERS + 1)
        .map(|i| {
            let name: &'static str = Box::leak(format!("m{i}").into_boxed_str());
            (name, 0o644, b"x" as &[u8])
        })
        .collect();
    let bytes = tarball(&members);
    let err = unpack_into(&bytes).unwrap_err();
    assert!(
        err.to_string()
            .contains(&format!("more than {MAX_MEMBERS} members")),
        "{}",
        err.to_string()
    );
}

#[test]
fn the_unpack_helper_reads_names_back() {
    let bytes = tarball(&[("extension.json", 0o644, b"{}")]);
    assert_eq!(
        unpack_into(&bytes).unwrap(),
        vec!["extension.json".to_string()]
    );
}

/// The decompression bomb: an archive that unpacks past
/// [`MAX_UNPACKED_BYTES`] refuses at the read itself — the stream
/// reads through the bounded read, so the refusal fires while the
/// data still arrives (one byte past the cap is all it costs), never
/// after the whole stream sits in memory and never at the
/// filesystem. The bomb is `MAX_UNPACKED_BYTES + 1` zero bytes,
/// ~500 KiB compressed: the smallest honest bomb that crosses the
/// cap.
#[test]
#[expect(clippy::large_stack_arrays, reason = "fixed buffer by design")]
fn a_decompression_bomb_refuses_at_the_read() {
    use std::io::Write as _;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let zeros = [0u8; 64 * 1024];
    let mut left = MAX_UNPACKED_BYTES + 1;
    while left > 0 {
        let take = (left.min(zeros.len() as u64)) as usize;
        gz.write_all(&zeros[..take]).unwrap();
        left -= take as u64;
    }
    let bomb = gz.finish().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join("stage");
    std::fs::create_dir(&staging).unwrap();
    let err = unpack(&bomb, &staging).unwrap_err();
    assert!(
        err.to_string().contains(&format!(
            "decompresses past the {MAX_UNPACKED_BYTES}-byte cap"
        )),
        "{}",
        err
    );
    // Nothing landed: no member ever parsed — the cap is upstream of
    // the member loop.
    assert!(std::fs::read_dir(&staging).unwrap().next().is_none());
}

/// The attacker-controlled member size is bounded in u64 before any
/// usize narrowing: a header declaring more bytes than the capped
/// stream holds refuses naming the declared value, and the refusal
/// compares the u64 the header carried — no truncation to the
/// platform's usize happens on the way to the refusal.
#[test]
fn a_declared_size_past_the_streams_own_bytes_refuses_naming_it() {
    // 0o77777777777 is the most an 11-digit octal size field can
    // declare: ~8.6 GB, far past a tarball the read cap allows.
    const DECLARED: u64 = 0o77777777777;
    let bytes = splice_first_header(tarball(&[("extension.json", 0o644, b"{}")]), |h| {
        h[124..136].copy_from_slice(format!("{DECLARED:011o}\0").as_bytes())
    });
    let err = unpack_into(&bytes).unwrap_err();
    assert!(
        err.to_string().contains(&format!(
            "the tarball ends inside member 'extension.json' ({DECLARED} bytes declared"
        )),
        "{err}"
    );
}

/// The closed contract's member names are UTF-8, strictly: a name
/// that is not refuses with the pinned text — no lossy fabrication
/// the escaping and duplicate checks could be fed through.
#[test]
fn a_non_utf8_member_name_refuses() {
    let bytes = splice_first_header(tarball(&[("extension.json", 0o644, b"{}")]), |h| {
        h[3] = 0xFF; // a name byte that is not valid UTF-8
    });
    let err = unpack_into(&bytes).unwrap_err();
    assert!(
        err.to_string()
            .contains("the tarball carries a member whose name is not valid UTF-8"),
        "{err}"
    );
}

/// A chmod failure is the member's refusal, never a silent
/// permission drift: the file exists, but the path to it lost its
/// search permission — `apply_mode` propagates the io error the
/// member loop words through `member_refusal`.
#[cfg(unix)]
#[test]
fn a_mode_failure_propagates_as_the_members_refusal() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("nosearch");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("x"), b"m").unwrap();
    // A directory with no search permission: the write above is done,
    // and a chmod through this path needs the search bit it lacks.
    // Root-tolerant: CI containers run as root, which ignores
    // permission bits — the chmod then succeeds, and the refusal
    // this test drives cannot be produced there.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o600)).unwrap();
    if let Err(err) = apply_mode(&dir.join("x"), 0o755) {
        assert_eq!(
            err.kind(),
            std::io::ErrorKind::PermissionDenied,
            "a real chmod failure: {err}"
        );
    }
    // Restore so the tempdir's cleanup can walk back through.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The committed `greet-1.2.3-darwin-arm64.tar.gz` fixture — real
/// `tar(1)` output in the closed contract's shape (two regular
/// members, ustar, no pax/dir entries), the same fixture
/// `tests/e2e_extensions.rs` serves to the real binary: the in-tree
/// reader must accept what a real producer writes, not only its own
/// encoder's bytes.
#[test]
fn the_committed_tarball_fixture_unpacks() {
    // include_bytes: file-relative at compile time, like the releases
    // fixture the upgrade tests read.
    const FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/extension/greet-1.2.3-darwin-arm64.tar.gz");
    assert_eq!(
        unpack_into(FIXTURE).unwrap(),
        vec!["extension.json".to_string(), "greet.sh".to_string()]
    );
    #[cfg(unix)]
    {
        // The executable lands with its exec bit from the member mode.
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("stage");
        std::fs::create_dir(&staging).unwrap();
        unpack(FIXTURE, &staging).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(staging.join("greet.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}

/// Test-only: patch the first member's header block inside a built
/// tarball — the one splice helper for every test that corrupts a
/// member (a flipped type flag, a rewritten size, a non-UTF-8 name
/// byte), restamped through the canonical checksum helper the
/// reader verifies by.
fn splice_first_header(bytes: Vec<u8>, patch: impl FnOnce(&mut [u8])) -> Vec<u8> {
    // Re-build through the raw tar: decode gzip, patch the first
    // header, restamp its checksum, re-encode.
    let mut gz = flate2::read::GzDecoder::new(bytes.as_slice());
    let mut tar = Vec::new();
    gz.read_to_end(&mut tar).unwrap();
    patch(&mut tar[..HEADER_BYTES]);
    set_ustar_checksum(&mut tar[..HEADER_BYTES]);
    gzip(&tar)
}
