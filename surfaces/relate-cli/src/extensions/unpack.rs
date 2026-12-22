//! The closed unpack contract (ADR-0431 §2): the distribution artifact is a
//! gzip'd tarball holding exactly the package directory — `extension.json`
//! and the executable, regular files only. The member contract is closed
//! and enforced here: no symlinks, no hardlinks, no device nodes, no
//! directories, no pax/gnu extension members, no paths that escape the
//! package directory, no duplicate members — each is a loud refusal
//! (ADR-0429 §2's escaping-executable rule extended to every member),
//! never a skipped entry. The executable lands with its exec bit from the
//! member's mode field.
//!
//! Decompression is `flate2` with the pure-Rust `miniz_oxide` backend —
//! already a workspace dependency (ADR-0385) — and the ustar reader is
//! this in-tree reader for this closed contract (ADR-0431 rejected the
//! `tar` crate: a general reader accepts the members the contract
//! forbids, and the refusal list is the security property).
//!
//! What the unpacker does NOT check is member accounting — that the
//! files unpacked are exactly the set the manifest accounts for. The
//! manifest is inside the tarball, so accounting runs one step later, at
//! the install's staged-package check ([`super::install`]).

use std::path::Path;

use relate_wire::read_cap::{read_capped, CappedRead};

use super::install::error::InstallError;

/// The tar header block size, in bytes (ustar). `pub(crate)` for the
/// test-only tarball builder (`testtar`), which packs fixture archives
/// against the same block fact the reader parses by.
pub(crate) const HEADER_BYTES: usize = 512;

/// The closed member cap (ADR-0431 §2's "exactly the package directory"):
/// a tarball with more members than this refuses before writing them,
/// long before the manifest accounting runs — an unpack cap in the
/// ADR-0377 spirit, a named bound on what an untrusted artifact can make
/// the installer write.
const MAX_MEMBERS: usize = 16;

/// The total unpacked-byte cap: the download is capped at 512 MiB
/// (the shared HTTP client), and the decompressed stream is capped at
/// the same bound **at the read** — [`unpack`] reads the gzip stream
/// through [`read_capped`](relate_wire::read_cap::read_capped), so
/// the decompression allocates at most this bound while the data still
/// arrives and a compressed bomb refuses at the read, before any
/// member parses — never at the filesystem.
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;

/// Unpack `gzip_bytes` (the whole downloaded tarball) into `target` under
/// the closed contract, returning the member names in archive order.
/// `target` must exist and be empty — the installer stages into a fresh
/// sibling directory and renames it into place (ADR-0431 §4 step 4), so
/// a partial unpack never lands at the package path.
pub(crate) fn unpack(gzip_bytes: &[u8], target: &Path) -> Result<Vec<String>, InstallError> {
    // The decompression itself is the allocation site: the stream reads
    // through the one bounded read, so an archive that would unpack past
    // the cap costs one byte past it instead of the stream it carries —
    // the cap is enforced while the data still arrives, never after the
    // whole stream sits in memory.
    let archive = flate2::read::GzDecoder::new(gzip_bytes);
    let tar = match read_capped(archive, MAX_UNPACKED_BYTES) {
        Ok(CappedRead::Complete(tar)) => tar,
        Ok(CappedRead::Exceeded) => {
            return Err(InstallError::Runtime(format!(
                "the tarball decompresses past the {MAX_UNPACKED_BYTES}-byte cap (a compressed \
                 bomb refuses here, not at the filesystem)"
            )));
        }
        // The archive-level gzip refusal names the archive, not a member.
        Err(e) => {
            return Err(InstallError::Runtime(format!(
                "the tarball is not valid gzip: {e}"
            )));
        }
    };
    unpack_ustar(&tar, target)
}

/// The in-tree ustar reader: 512-byte header blocks, each member's
/// payload padded to a block boundary, the end marker an all-zero block
/// with nothing but zero padding after it. Everything outside the
/// contract — a non-regular typeflag, an escaping or duplicate name, a
/// bad header checksum, a short payload, trailing data after the end
/// block — is a typed refusal.
fn unpack_ustar(tar: &[u8], target: &Path) -> Result<Vec<String>, InstallError> {
    let mut members = Vec::new();
    let mut offset = 0usize;
    while offset + HEADER_BYTES <= tar.len() {
        let header = &tar[offset..offset + HEADER_BYTES];
        offset += HEADER_BYTES;
        // The end: the first all-zero block; only zero bytes may follow
        // (checked after the loop — trailing non-zero data refuses).
        if header.iter().all(|b| *b == 0) {
            return finish(tar, offset, members);
        }
        let member = parse_header(header)?;
        // The attacker-controlled size is bounded in u64 before any
        // usize narrowing: a declared size past the bytes the capped
        // stream actually holds refuses here, and the narrowing below
        // is total — no offset arithmetic can overflow on a hostile
        // declared size.
        let remaining = tar.len() - offset;
        if member.size > remaining as u64 {
            return Err(InstallError::Runtime(format!(
                "the tarball ends inside member '{}' ({} bytes declared, {remaining} left)",
                member.name, member.size
            )));
        }
        let size = member.size as usize;
        let payload = &tar[offset..offset + size];
        offset += round_up_to_block(size);
        if members.len() >= MAX_MEMBERS {
            return Err(InstallError::Runtime(format!(
                "the tarball carries more than {MAX_MEMBERS} members (the package contract is \
                 extension.json plus the executable)"
            )));
        }
        // The members list itself is the duplicate table — one list, the
        // archive order, and the duplicate refusal that consults it.
        if members.contains(&member.name) {
            return Err(InstallError::Runtime(format!(
                "the tarball carries a duplicate member '{}'",
                member.name
            )));
        }
        let path = target.join(&member.name);
        // The escaping rule, one canonical helper: the extensions root's
        // lexical package-dir containment (ADR-0429 §2) extended to every
        // member (ADR-0431 §2) — an absolute, rooted, prefixed, or
        // parent-hopping name refuses here.
        if relate_codec_host::registry::escapes_package_dir(Path::new(&member.name)) {
            return Err(InstallError::Runtime(format!(
                "the tarball member '{}' escapes the package directory",
                member.name
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| member_refusal(&member.name, &e.to_string()))?;
        }
        std::fs::write(&path, payload).map_err(|e| member_refusal(&member.name, &e.to_string()))?;
        apply_mode(&path, member.mode).map_err(|e| member_refusal(&member.name, &e.to_string()))?;
        members.push(member.name);
    }
    Err(InstallError::Runtime(
        "the tarball has no end-of-archive marker (it is truncated)".to_string(),
    ))
}

/// The loop's tail after the end marker: nothing but zero padding may
/// follow it — anything else is data the contract does not account for.
fn finish(tar: &[u8], offset: usize, members: Vec<String>) -> Result<Vec<String>, InstallError> {
    if tar[offset..].iter().any(|b| *b != 0) {
        return Err(InstallError::Runtime(
            "the tarball carries data after its end-of-archive marker".to_string(),
        ));
    }
    Ok(members)
}

/// A parsed ustar header, already reduced to the closed contract's three
/// decisions: the name, the regular-file size, and the mode the unpacked
/// file takes.
struct ParsedHeader {
    name: String,
    size: u64,
    mode: u32,
}

/// Parse and validate one 512-byte ustar header against the closed
/// contract. The typeflag must be a regular file (`'0'` or NUL); the
/// checksum must match (computed with the checksum field read as
/// spaces, [`ustar_checksum`]); pax/gnu extension members are refused —
/// a general reader's acceptance of them is exactly what the contract
/// forbids (ADR-0431's rejection of the `tar` crate).
fn parse_header(header: &[u8]) -> Result<ParsedHeader, InstallError> {
    let name_field = member_name(&header[0..100])?;
    let prefix_field = member_name(&header[345..500])?;
    let size = parse_octal(&header[124..136])?;
    let mode = parse_mode(&header[100..108])?;
    let typeflag = header[156];
    let name = if prefix_field.is_empty() {
        name_field
    } else {
        format!("{prefix_field}/{name_field}")
    };
    if name.is_empty() {
        return Err(InstallError::Runtime(
            "the tarball carries a member with an empty name".to_string(),
        ));
    }
    // The closed member contract: regular files only. Directory entries,
    // symlinks, hardlinks, devices, fifos, and every extension member
    // (pax 'x'/'g', GNU 'L'/'K', …) refuse with the member named.
    if !matches!(typeflag, b'0' | 0) {
        return Err(InstallError::Runtime(format!(
            "the tarball member '{}' is not a regular file (type flag '{}')",
            name, typeflag as char
        )));
    }
    // The header checksum: the stored sum with the checksum field read as
    // spaces must match the stored value — a corrupted or hand-crafted
    // header refuses here, before its size or name is trusted further.
    let stored = parse_octal(&header[148..156])?;
    let actual = ustar_checksum(header);
    if actual != stored {
        return Err(InstallError::Runtime(format!(
            "the tarball member '{name}' has a bad header checksum (stored {stored}, computed {actual})"
        )));
    }
    Ok(ParsedHeader { name, size, mode })
}

/// The canonical ustar header checksum: the byte sum of the whole
/// 512-byte block with the checksum field itself (bytes 148..156) read
/// as spaces — the one computation the reader verifies by
/// ([`parse_header`]), the fixture encoder stamps
/// ([`set_ustar_checksum`], `testtar`), and the splice test helper
/// restamps after a patch. The e2e layer's twin lives in
/// `tests/support/extensions.rs` (a test target cannot reach the crate).
fn ustar_checksum(block: &[u8]) -> u64 {
    block
        .iter()
        .enumerate()
        .map(|(i, b)| u64::from(if (148..156).contains(&i) { 0x20 } else { *b }))
        .sum()
}

/// Stamp a header block's checksum field from [`ustar_checksum`]: the
/// producer's half of the one canonical rule — the fixture encoder
/// (`testtar`) and the splice test helper write what the reader
/// verifies, never a second hand-rolled sum. Test-only consumers, so
/// the stamp rides the test cfg they do.
#[cfg(test)]
pub(crate) fn set_ustar_checksum(block: &mut [u8]) {
    let sum = ustar_checksum(block);
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// A member's on-disk failure: names the member and the cause.
fn member_refusal(name: &str, cause: &str) -> InstallError {
    InstallError::Runtime(format!(
        "unpacking the tarball member '{name}' failed: {cause}"
    ))
}

/// A NUL- or space-terminated header field's bytes — real `tar(1)`
/// terminates its fields with either byte (the ustar spec allows both),
/// so the field ends at the first of them. The shared trim: the name
/// decode and the octal parse both read through it.
fn trimmed_field(field: &[u8]) -> &[u8] {
    let end = field
        .iter()
        .position(|b| *b == 0 || *b == b' ')
        .unwrap_or(field.len());
    &field[..end]
}

/// A header's name (or prefix) field as a member name: the trimmed
/// bytes decoded strictly — the closed contract's member names are
/// UTF-8, and a name that is not refuses with the pinned text. There is
/// no lossy fabrication of an untrusted name: `from_utf8_lossy` would
/// hand the escaping and duplicate checks a name the archive never
/// carried.
fn member_name(field: &[u8]) -> Result<String, InstallError> {
    let bytes = trimmed_field(field);
    std::str::from_utf8(bytes)
        .map(|name| name.to_string())
        .map_err(|_| {
            InstallError::Runtime(
                "the tarball carries a member whose name is not valid UTF-8".to_string(),
            )
        })
}

/// An octal header field (leading spaces or NULs tolerated, GNU base-256
/// refused — the closed contract's tarballs are octal).
fn parse_octal(field: &[u8]) -> Result<u64, InstallError> {
    // An octal field is ASCII by definition: bytes that are not even
    // UTF-8 refuse without echoing their value back.
    let Ok(text) = std::str::from_utf8(trimmed_field(field)) else {
        return Err(InstallError::Runtime(
            "the tarball carries a non-octal header field (a field that is not valid UTF-8)"
                .to_string(),
        ));
    };
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| {
        InstallError::Runtime(format!(
            "the tarball carries a non-octal header field ('{text}')"
        ))
    })
}

/// The member's mode field as the `u32` the landing policy takes. The
/// conversion is explicit and fail-closed rather than a bare `as`, as the
/// header is attacker-controlled — but note the guard is UNREACHABLE
/// today: the field is always the 8-byte header slice, whose largest
/// octal value (0o77777777 = 16,777,215) always fits `u32`. It exists as
/// the guard for a future widening of the field or the octal parser; a
/// widening that made it live would need its own test then.
fn parse_mode(field: &[u8]) -> Result<u32, InstallError> {
    let mode = parse_octal(field)?;
    u32::try_from(mode).map_err(|_| {
        InstallError::Runtime(format!(
            "the tarball carries a member mode field outside the 32-bit range ({mode})"
        ))
    })
}

/// The member count is padded to the block size after the payload.
/// `pub(crate)` for the test-only tarball builder (`testtar`), which
/// pads with the same rule the reader skips by.
pub(crate) fn round_up_to_block(size: usize) -> usize {
    size.div_ceil(HEADER_BYTES) * HEADER_BYTES
}

/// The unpacked file's permissions from the member's mode field, masked to
/// the rwx bits less group and other write — setuid/setgid/sticky never
/// ride from an archive (the executable's exec bit is the one bit the
/// contract cares about, ADR-0431 §2), and no install lands a file another
/// account could change (a codec's launch refuses such an executable).
/// The failure is the member's refusal, not a silent
/// permission drift: a chmod that fails propagates to the caller, which
/// words it through [`member_refusal`]. `pub(crate)` so the `--from`
/// install copies its executable under the same one masking policy.
#[cfg(unix)]
pub(crate) fn apply_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o755))
}

/// Non-unix builds ignore the mode field (there is no exec bit to land).
#[cfg(not(unix))]
pub(crate) fn apply_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests;
