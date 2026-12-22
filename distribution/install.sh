#!/bin/sh
# relate installer:
#   curl -sSfL https://relatedb.ai/install.sh | bash
set -eu

ASSET_PREFIX=relate
BIN_NAME=relate

# Pinned release signing public key (ADR-0115). Verification never fetches the
# key from the release. The signer identity and the SSH signature namespace are
# both `relate-release`; changing either, or this key, requires a new ADR.
SIGNING_KEY='ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHgv/GHY5mtv/HopH/J/T7KrTT7eOVFEG2ueT4iRKwbK relate-release'

# The signer identity in allowed_signers and the SSH signature namespace: one
# value at all three sites, pinned to install.ps1's $RelateSigner by the
# harness's section-0 guard.
SIGNER='relate-release'

die() {
	echo "install.sh: $1" >&2
	exit 1
}

# The install directory is $HOME/.local/bin, so $HOME must name one: set and
# absolute. An unset, empty or relative HOME would install somewhere that
# depends on the directory the pipe ran in.
case "${HOME:-}" in
/*) ;;
*) die "HOME must be an absolute directory to install into \$HOME/.local/bin (got: '${HOME:-}')" ;;
esac
INSTALL_DIR="$HOME/.local/bin"

# The ADR-0457 signed-manifest version header. The prefix is byte-identical
# to `upgrade_cmd/manifest.rs`'s SUMS_VERSION_PREFIX and is matched literally
# (quoted expansion) in both spots below; the harness's section-0 guards hold
# the three copies together.
SUMS_VERSION_PREFIX='# relate-release-version: '

# The last release published before the signed SHA256SUMS version header
# existed (ADR-0457). A headerless manifest is accepted only at or below it.
LEGACY_MANIFEST_CEILING=0.14.0

# The Linux glibc floor the release promises (docs/api/cli/spec.md,
# "Platform requirements"), the same value scripts/check-glibc-floor.sh
# enforces per release artifact and the APT/RPM builders declare. The
# harness's section-0 guard holds the three copies together.
GLIBC_FLOOR=2.34

# What both glibc refusals offer: the distro floor the promise names and
# the two ways around an unsupported system. One string, so a change to
# either lands in both messages.
GLIBC_ADVICE='(Debian 12+, Ubuntu 22.04+, Fedora 35+, RHEL 9+, Amazon Linux 2023). Build from source (https://github.com/relatedb/relate) or use the Python wheel: pip install relate-db'

# The release-metadata URL (ADR-0250 §1): the static releases.json on the
# project file host, the same document the CLI's upgrade reads.
# RELATE_RELEASES_JSON_URL overrides it at install time (the same dev/test
# seam); unset or empty means this canonical URL. The literal is pinned to
# releases_json.rs's RELEASES_JSON_URL constant by the harness's section-0
# guard.
RELEASES_JSON_URL='https://relatedb.ai/releases.json'

# The direct release-asset download route (ADR-0585): the browser
# download URL base. The repository is public, so the route answers
# unauthenticated. RELATE_RELEASE_DOWNLOAD_URL overrides it at install
# time (the same dev/test seam the CLI's upgrade reads); unset or empty
# means this canonical base. The literal — slug and route — is pinned to
# the CLI side's constants (download_route.rs's canonical base,
# release_channel's REPO) by the harness's section-0 guard.
DOWNLOAD_BASE='https://github.com/relatedb/relate/releases/download'

# The package-managed marker: a package that ships relate writes
# `.relate-package-managed` beside the real binary, in JSON
# `{"manager": "<id>", "upgrade": "<command>"}`. `relate upgrade` reads it and
# refuses to replace the install; this script reads it the same way, so a
# curl|sh install never overwrites a package's binary.
MARKER_NAME=.relate-package-managed

# The JSON string value of key $2 in file $1: empty when the key is absent.
# The marker is one small object written by a package recipe (never nested),
# so the scan takes the first `"key": "value"` pair; a backslash escape is
# unwrapped one character, and an unterminated value prints nothing.
marker_value() { # $1 = file, $2 = key
	awk -v key="$2" '
	BEGIN { pat = "\"" key "\"[[:space:]]*:[[:space:]]*\"" }
	match($0, pat) {
		rest = substr($0, RSTART + RLENGTH)
		value = ""
		while (rest != "") {
			c = substr(rest, 1, 1)
			rest = substr(rest, 2)
			if (c == "\\" && rest != "") {
				c = substr(rest, 1, 1)
				rest = substr(rest, 2)
			} else if (c == "\"") {
				print value
				exit
			}
			value = value c
		}
	}
	' "$1"
}

# Refuse when $INSTALL_DIR/$BIN_NAME is owned by a package manager: the real
# file's directory carries the marker. The install path is usually the
# package's PATH symlink into its own directory, so the link chain is
# followed first (a relative target is rebased on the link's directory); no
# marker at the real path means an unmanaged install, which this script
# replaces exactly as it always did.
refuse_package_managed() {
	pm_target=$INSTALL_DIR/$BIN_NAME
	[ -e "$pm_target" ] || [ -L "$pm_target" ] || return 0
	pm_real=$pm_target
	pm_hops=0
	while [ -L "$pm_real" ] && [ "$pm_hops" -lt 40 ]; do
		pm_link=$(readlink "$pm_real") || break
		case "$pm_link" in
		/*) pm_real=$pm_link ;;
		*) pm_real=$(dirname "$pm_real")/$pm_link ;;
		esac
		pm_hops=$((pm_hops + 1))
	done
	pm_dir=$(CDPATH= cd -P "$(dirname "$pm_real")" 2>/dev/null && pwd -P) || return 0
	pm_marker=$pm_dir/$MARKER_NAME
	[ -e "$pm_marker" ] || [ -L "$pm_marker" ] || return 0
	if [ -L "$pm_marker" ] || [ ! -f "$pm_marker" ]; then
		die "relate is package-managed; marker $pm_marker is unreadable/invalid: not a regular file"
	fi
	pm_manager=$(marker_value "$pm_marker" manager)
	pm_upgrade=$(marker_value "$pm_marker" upgrade)
	if [ -z "$pm_manager" ] || [ -z "$pm_upgrade" ]; then
		die "relate is package-managed; marker $pm_marker is unreadable/invalid: manager and upgrade must be non-empty strings"
	fi
	die "relate was installed by $pm_manager; upgrade it with: $pm_upgrade"
}

# The one dotted-version comparison: components of any count (glibc
# reports X.Y, release tags X.Y.Z), compared component-wise over the
# longer operand, a missing component counting as 0. The verdict is the
# caller's to map. Its statuses are clear of awk's own (1 = usage,
# 2 = fatal) and of latest_tag_of's (10/11/12, which that function owns
# for null/no-tag/bad-shape): 0 = the operands are equal, 20 = $1 is
# below $2, 21 = $1 is above $2, 22 = either operand is not
# digits-and-dots.
version_cmp() {
	awk -v a="$1" -v b="$2" 'BEGIN {
		na = split(a, A, "."); nb = split(b, B, ".");
		if (na < 1 || nb < 1) exit 22;
		for (i = 1; i <= na || i <= nb; i++) {
			x = (i <= na) ? A[i] : "0";
			y = (i <= nb) ? B[i] : "0";
			if (x !~ /^[0-9]+$/ || y !~ /^[0-9]+$/) exit 22;
			if (x + 0 > y + 0) exit 21;
			if (x + 0 < y + 0) exit 20;
		}
		exit 0;
	}'
}

# The one decoder of version_cmp's statuses: sets $verdict to the named
# outcome — equal, below, above or invalid — and dies on any status the
# comparator does not define, so the numeric protocol and that guard exist
# once and every call site states only which named outcomes it accepts.
version_verdict() { # $1, $2 = the operands
	verdict=0
	version_cmp "$1" "$2" || verdict=$?
	case "$verdict" in
	0) verdict=equal ;;
	20) verdict=below ;;
	21) verdict=above ;;
	22) verdict=invalid ;;
	*) die "internal error: version_cmp exited with unexpected status $verdict" ;;
	esac
}

# Piped (`curl ... | bash`), this script runs before anyone has read it, and
# the shell's own name stands in $0 instead of a script path. Say so once,
# with where the inspect-then-run steps live; a run from a file stays quiet.
case "$0" in
*.sh) ;;
*) echo "install.sh: running from a pipe, so this installer ran before you could read it; to review it first, see https://github.com/relatedb/relate#install" >&2 ;;
esac

# Windows installs through the PowerShell installer (ADR-0586): one install
# location and one PATH update for every Windows shell, including the
# POSIX-style ones (Git Bash, MSYS2, Cygwin) this script would otherwise run
# under. Nothing is downloaded on that arm; the pointer names the command.
WINDOWS_INSTALL_ONE_LINER='powershell -ExecutionPolicy ByPass -c "irm https://relatedb.ai/install.ps1 | iex"'

case "$(uname -s)" in
Darwin) os=darwin ;;
Linux) os=linux ;;
MINGW* | MSYS* | CYGWIN*)
	die "on Windows (Git Bash, MSYS2 or Cygwin), install with the PowerShell installer instead: $WINDOWS_INSTALL_ONE_LINER"
	;;
*)
	die "unsupported OS: $(uname -s). Supported: Darwin, Linux."
	;;
esac

case "$(uname -m)" in
x86_64 | amd64) arch=amd64 ;;
arm64 | aarch64) arch=arm64 ;;
*)
	die "unsupported architecture: $(uname -m). Supported: amd64, arm64."
	;;
esac

# Raw binaries, no archive concatenation: relate publishes
# relate-<os>-<arch>. Named here, above the preflight, because both glibc
# refusals name the artifact they refuse to install.
asset="${ASSET_PREFIX}-${os}-${arch}"

# The Linux preflight gate: the binary is a glibc build with the
# $GLIBC_FLOOR symbol floor, so a musl or older-glibc system cannot run it
# (the dynamic loader refuses at exec — the failure REL8-1841 reported).
# getconf names the running glibc directly; ldd's first --version line is
# the fallback for systems without getconf. An invalid verdict — empty, or
# a foreign token like musl's first line — is its own refusal, never
# compared against the floor.
refuse_unsupported_glibc() {
	glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk 'NR==1 {print $2}') || glibc=''
	[ -n "$glibc" ] ||
		glibc=$(ldd --version 2>/dev/null | awk 'NR==1 {print $NF}') || glibc=''
	version_verdict "$glibc" "$GLIBC_FLOOR"
	case "$verdict" in
	equal | above) ;;
	below)
		die "glibc $glibc is older than the $GLIBC_FLOOR $asset requires $GLIBC_ADVICE"
		;;
	invalid)
		die "this Linux is not glibc-based (glibc version not determined), but $asset needs glibc $GLIBC_FLOOR or newer $GLIBC_ADVICE"
		;;
	esac
}

if [ "$os" = linux ]; then
	refuse_unsupported_glibc
fi

command -v curl >/dev/null 2>&1 ||
	die "curl is required. Install it and retry."

command -v ssh-keygen >/dev/null 2>&1 ||
	die "ssh-keygen (openssh-client) is required to verify release signatures; install openssh-client and retry."

# All preflight gates passed; the package-managed refusal needs no network,
# and it must land before the first request (see refuse_package_managed).
refuse_package_managed

tmp=$(mktemp -d)
tmp_out=""
trap 'rm -rf "$tmp"; [ -z "$tmp_out" ] || rm -f "$tmp_out"' EXIT

# curl|sh: no script path on disk, so all state lives in $tmp.
#
# The one transport (ADR-0585): every request — the releases.json document
# and the three assets (the manifest, its signature, the binary), which come
# from the direct browser download route the public repository serves
# unauthenticated — goes through fetch_url. No GitHub API request is made
# anywhere in this script: anonymous API requests are limited to 60/hour per
# IP, and shared egress addresses (VPNs, corporate NAT, Cloudflare WARP)
# routinely exhaust that quota — the failure that broke the one-liner while
# the installer still resolved assets through the API. The status is read
# from curl's -w report, so any non-2xx answer dies with the request and the
# code — the same pinned status text the CLI's release channel carries. The
# requests are TLS-only twice over (CWE-295): the curl protocol pins keep
# every hop — the initial request and each redirect to the asset CDN — on
# https, and no Authorization header is sent (no token is read, and curl
# would forward a custom header across a cross-host redirect). On failure it
# returns non-zero with the authored cause in $fetch_error, and each caller
# dies with its own sentence around that cause.
fetch_url() { # $1 = URL, $2 = destination
	fetch_error=""
	status=$(curl --proto '=https' --proto-redir '=https' -sSL \
		-o "$2" -w '%{http_code}' "$1") || {
		fetch_error="failed to fetch $1; check the connection and retry"
		return 1
	}
	case "$status" in
	2??) return 0 ;;
	*)
		fetch_error="GET $1: http status: $status"
		return 1
		;;
	esac
}

# One release asset over the direct route.
direct_get() { # $1 = asset name, $2 = destination
	fetch_url "$download_base/$tag/$1" "$2" || die "$fetch_error"
}

# The one https:// gate both override seams take, before any request.
require_https() { # $1 = seam name, $2 = value
	case "$2" in
	https://*) ;;
	*) die "$1 must be an https:// URL (got: $2)" ;;
	esac
}

# Dependency-free parse of the releases.json document (ADR-0250 §2),
# reduced to the one field the installer consumes: the latest release's
# tag. The publisher serializes the document with jq's default
# pretty-print (one key per line, two-space indents), so the top-level
# `latest` value is either null on the `"latest":` line or an object
# whose keys are the four-space-indented lines before its closing
# brace; a deeper-indented "tag" (the prerelease slot, the releases
# window) never matches. The parser owns its three outcomes, so the
# caller never matches a sentinel value: exit 0 prints the latest.tag
# on stdout, validated as vX.Y.Z; exit 10 = latest is null; exit 11 = no
# readable latest.tag; exit 12 = a latest.tag outside the vX.Y.Z shape,
# printed on stdout for the caller's message. The failure codes sit
# clear of awk's own statuses (1 = usage, 2 = fatal error), so an awk
# failure never reads as an outcome. No outcome ever falls back to a
# guessed tag.
latest_tag_of() {
	awk '
		BEGIN { status = 11 }
		!latest && /^  "latest"[[:space:]]*:[[:space:]]*null/ {
			status = 10
			exit
		}
		!latest && /^  "latest"[[:space:]]*:[[:space:]]*\{/ {
			latest = 1
			next
		}
		latest && /^  \}/ { exit }
		latest && match($0, /^    "tag"[[:space:]]*:[[:space:]]*"[^"]*"/) {
			s = substr($0, RSTART, RLENGTH)
			sub(/^    "tag"[[:space:]]*:[[:space:]]*"/, "", s)
			sub(/"$/, "", s)
			if (s != "") {
				if (s ~ /^v[0-9]+\.[0-9]+\.[0-9]+$/) {
					status = 0
				} else {
					status = 12
				}
				print s
				exit
			}
		}
		END { exit status }
	'
}

# The release tag comes from releases.json — the same document the
# CLI's upgrade resolves through (ADR-0250) — never from the GitHub
# API's latest-release endpoint: that endpoint returns the newest full
# release of any name, and the extension channel publishes its own
# releases into this repository (relate-extensions-<name>-<X.Y.Z>,
# ADR-0431), so after an extension release the endpoint names no
# product release at all. releases.json's latest is the newest stable
# core release by construction (ADR-0250 §2, §6), so it is the one
# source that cannot select an extension release. The request carries
# no Authorization header: the file is public and lives on a different
# origin than the asset downloads (ADR-0250 §5).
metadata_url=${RELATE_RELEASES_JSON_URL:-$RELEASES_JSON_URL}
# The asset-download base resolves beside the metadata seam, so both
# seams' contracts are checked before the first request. The https://
# gate (CWE-295) is deliberately narrower than the
# seam's canonical predicate on the CLI side (release_channel http.rs's
# approved_transport, which admits plain http on the loopback interface
# for dev/test fixtures): the installer is the end-user curl|sh surface,
# its own test rig drives the seam without real HTTP, and every download
# request is additionally protocol-pinned across redirects — so the
# narrowing is a decision recorded in ADR-0585, not an accident. A
# mis-set override dies here, before any network hop.
download_base=${RELATE_RELEASE_DOWNLOAD_URL:-$DOWNLOAD_BASE}
require_https RELATE_RELEASE_DOWNLOAD_URL "$download_base"
# The metadata seam takes the same gate (ADR-0586): releases.json selects
# the release and is never trusted, but a plaintext fetch would still let an
# on-path attacker steer which signed release installs, so it is TLS-only
# too, through the one transport like every asset.
require_https RELATE_RELEASES_JSON_URL "$metadata_url"
metadata_fail="could not read the release list from $metadata_url"
fetch_url "$metadata_url" "$tmp/releases.json" ||
	die "$metadata_fail: the fetch failed: $fetch_error"

# latest_tag_of owns the outcomes (its comment above): $tag is assigned
# only the validated vX.Y.Z spelling, and each failure status maps to
# its authored message here.
latest_status=0
latest_tag=$(latest_tag_of <"$tmp/releases.json") ||
	latest_status=$?
case "$latest_status" in
0) tag=$latest_tag ;;
10) die "$metadata_fail: latest is null: no stable release is published" ;;
11) die "$metadata_fail: the document is malformed: no latest.tag" ;;
12) die "$metadata_fail: latest.tag '$latest_tag' is not a vX.Y.Z release tag" ;;
*) die "internal error: latest_tag_of exited with unexpected status $latest_status" ;;
esac

echo "Installing relate $tag ($os/$arch) to $INSTALL_DIR"

# Cheap first: the manifest and its signature are small; the binary is
# the large download and must not start until the manifest is
# authenticated below (ADR-0115).
direct_get SHA256SUMS "$tmp/SHA256SUMS"
direct_get SHA256SUMS.sig "$tmp/SHA256SUMS.sig"

# Authenticate the manifest before trusting any checksum it carries (ADR-0115).
# The pinned key is written in the identity form ssh-keygen's allowed_signers
# expects, and SHA256SUMS is fed on stdin. Fail closed: a missing, invalid or
# wrong-key signature installs nothing — and never downloads the binary.
printf '%s %s\n' "$SIGNER" "$SIGNING_KEY" >"$tmp/allowed_signers"
ssh-keygen -Y verify -f "$tmp/allowed_signers" -I "$SIGNER" \
	-n "$SIGNER" -s "$tmp/SHA256SUMS.sig" <"$tmp/SHA256SUMS" ||
	die "SHA256SUMS signature verification failed for $tag; installing nothing"

# Bind the authenticated manifest to the release the metadata resolved
# (ADR-0457): the version header is inside the signed bytes, so a validly
# signed older manifest cannot be replayed for a newer tag. The prefix
# comes from the one constant above, whose literal the Rust side also
# pins: any other spelling — no space after the colon, a tab, a later
# line — is a headerless legacy manifest. A present-but-empty header is
# a publish bug and fails hard.
first_line=$(head -n 1 "$tmp/SHA256SUMS")
case "$first_line" in
"$SUMS_VERSION_PREFIX"*)
	sums_version=${first_line#"$SUMS_VERSION_PREFIX"}
	sums_version=$(printf '%s\n' "$sums_version" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
	[ -n "$sums_version" ] ||
		die "SHA256SUMS from $tag carries an empty version header; installing nothing"
	[ "$sums_version" = "$tag" ] ||
		die "SHA256SUMS is for $sums_version, not the requested release $tag; installing nothing"
	;;
*)
	version_verdict "${tag#v}" "$LEGACY_MANIFEST_CEILING"
	case "$verdict" in
	equal | below)
		echo "install.sh: warning: SHA256SUMS from $tag has no signed version header (legacy manifest, accepted only at or below v$LEGACY_MANIFEST_CEILING)" >&2
		;;
	above | invalid)
		# Above the ceiling, or not a version at all (which the tag
		# grammar upstream already rejects) — both refuse, fail-closed.
		die "SHA256SUMS from $tag has no signed version header; refusing to install a manifest whose version is not authenticated (legacy manifests are accepted only at or below v$LEGACY_MANIFEST_CEILING); installing nothing"
		;;
	esac
	;;
esac

# The manifest is authenticated; only now is the binary download worth
# paying for.
direct_get "$asset" "$tmp/$asset"
# SHA256SUMS lines are "<64-hex>  <name>" (shasum -a 256, two spaces, no
# binary-mode asterisk).
expected=$(grep -E "^[0-9a-fA-F]{64}[[:space:]]+\*?${asset}\$" "$tmp/SHA256SUMS" |
	head -n 1 | awk '{print $1}')
[ -n "$expected" ] ||
	die "SHA256SUMS from $tag has no entry for $asset"

printf '%s  %s\n' "$expected" "$asset" | (
	cd "$tmp" &&
		if command -v sha256sum >/dev/null 2>&1; then
			sha256sum -c -
		else
			shasum -a 256 -c -
		fi
) || die "checksum verification failed for $asset; installing nothing"

# Atomic install: stage the verified binary at a temp name inside INSTALL_DIR
# (same filesystem) and rename it into place, so an interrupted install never
# leaves a partial binary at the final path. The EXIT trap removes the temp
# name on failure.
mkdir -p "$INSTALL_DIR"
tmp_out=$(mktemp "$INSTALL_DIR/.$BIN_NAME.XXXXXX")
cp "$tmp/$asset" "$tmp_out"
chmod +x "$tmp_out"
mv "$tmp_out" "$INSTALL_DIR/$BIN_NAME"
tmp_out=""

case ":$PATH:" in
*":$INSTALL_DIR:"*) ;;
*)
	echo "NOTE: $INSTALL_DIR is not in your PATH." >&2
	echo "Add it to your shell profile, e.g.:" >&2
	echo "  export PATH=\"$INSTALL_DIR:\$PATH\"" >&2
	;;
esac

echo "Installed relate $tag at $INSTALL_DIR/$BIN_NAME"
