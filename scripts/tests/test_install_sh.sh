#!/bin/sh
# Offline, hermetic test harness for distribution/install.sh.
#
# The installer is run with HOME, TMPDIR and PATH pointed at a sandbox whose
# stub-bin/ shadows `curl` (always) and `uname` (to fix the OS/arch under
# test). The stub curl never touches the network: it logs its argv (one arg
# per line, calls separated by an =CALL= marker) and serves fixtures keyed on
# the request URL, with failure modes selected via STUB_MODE. Every URL
# outside the metadata document and the three direct-route assets hits the
# stub's unexpected-URL arm, so any GitHub API request fails the install
# loudly. The harness writes only inside the sandbox and removes it on exit,
# failure included. The fixture/stub factories and the per-case run harness
# live in scripts/tests/lib/install_sh_harness.sh, the drift guards in
# scripts/tests/lib/install_sh_drift_guards.sh; this file holds the cases.
#
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
INSTALLER="$ROOT/distribution/install.sh"

# Shared script helpers (sha256_of, for the SHA256SUMS fixture below;
# common.sh's bodies are POSIX sh, so `.` works here).
. "$ROOT/scripts/lib/common.sh"
# The shared TAP harness (LABS-622): tap_check/tap_skip/tap_done,
# assert_same, the counters, output format, and sandbox policy spelled
# once.
. "$ROOT/scripts/tests/lib/tap.sh"

tap_sandbox relate-install-sh-test

stubbin="$sandbox/stub-bin"
fixtures="$sandbox/fixtures"
itmp="$sandbox/itmp"
mkdir -p "$stubbin" "$fixtures" "$itmp"

# The harness machinery (fixtures, stubs, run helpers) comes from the
# sourced lib; the case script below owns only the assertions.
. "$ROOT/scripts/tests/lib/install_sh_harness.sh"

# --- 0. Drift guards ------------------------------------------------------------

# The guards (and the helpers they share) live in the sourced lib; they run
# here, before the fixtures below are built.
. "$ROOT/scripts/tests/lib/install_sh_drift_guards.sh"

# Build the fixtures and PATH stubs only now that their legacy-tag input is
# pinned to the guarded ceiling.
install_sh_fixtures
install_sh_stubs

# --- 1. OS/arch mapping -------------------------------------------------------
#
# Every refusal asserts the shape of the last stage it reached: the two uname
# switches are the installer's first step, so each of the three refusals below
# dies before any request and carries the preflight shape.

reset_case
install_run osarch-darwin
tap_check "Darwin/arm64: installer exits 0" "$RUN_STATUS"
grep -qF "$installer_download_base/$TEST_TAG/relate-darwin-arm64" "$RUN_LOG"
tap_check "Darwin/arm64: downloads relate-darwin-arm64 over the direct route" $?
! grep -qF "$installer_download_base/$TEST_TAG/relate-linux-amd64" "$RUN_LOG"
tap_check "Darwin/arm64: does not download the linux-amd64 asset" $?
assert_installed "Darwin/arm64: installed content is the darwin-arm64 fixture" \
	"$fixtures/relate-darwin-arm64"

reset_case_linux
# A plain supported glibc, deliberately not the boundary: the exact-floor
# arm is pinned once, in the preflight's verdict table below. The answer is
# $glibc_above_floor, derived in section 0 beside the floor it follows and
# shared with that table's above-floor row.
STUB_GLIBC_VERSION=$glibc_above_floor
install_run osarch-linux
tap_check "Linux/x86_64: installer exits 0" "$RUN_STATUS"
grep -qF "$installer_download_base/$TEST_TAG/relate-linux-amd64" "$RUN_LOG"
tap_check "Linux/x86_64: downloads relate-linux-amd64 over the direct route" $?
assert_installed "Linux/x86_64: installed content is the linux-amd64 fixture" \
	"$fixtures/relate-linux-amd64"

reset_case
STUB_UNAME_S=FreeBSD
install_run osarch-freebsd
assert_preflight_failure "unsupported OS (FreeBSD)" "unsupported OS"

# Windows' POSIX-style shells get the PowerShell installer's one-liner
# (ADR-0586) instead of `unsupported OS`, and nothing is downloaded.
for windows_uname in MINGW64_NT-10.0-22631 MSYS_NT-10.0-19045 CYGWIN_NT-10.0-26100; do
	reset_case
	STUB_UNAME_S=$windows_uname
	install_run "osarch-$windows_uname"
	assert_preflight_failure "Windows shell ($windows_uname)" \
		"$installer_windows_one_liner"
	! grep -q "unsupported OS" "$RUN_ERR"
	tap_check "Windows shell ($windows_uname): not reported as an unsupported OS" $?
done

reset_case
STUB_UNAME_M=i386
install_run osarch-i386
assert_preflight_failure "unsupported arch (i386)" "unsupported architecture"

# Piped execution says so once, on stderr, and still installs; a run from a
# file stays quiet.
reset_case
RUN_VIA_PIPE=1
install_run piped
tap_check "piped run: installer exits 0" "$RUN_STATUS"
grep -qF "running from a pipe" "$RUN_ERR"
tap_check "piped run: says it ran before it could be read, and where to review it" $?
reset_case
install_run from-file
! grep -qF "running from a pipe" "$RUN_ERR"
tap_check "run from a file: no piped-execution note" $?

# --- 1'. Linux glibc preflight (REL8-1841) --------------------------------------
#
# The Linux binary is a glibc build with the documented floor, so a
# below-floor or non-glibc system is refused with the alternatives, before
# any request — instead of installing a binary the dynamic loader refuses
# at exec. The floor itself is one value across the installer, the release
# gate and the spec (guarded in section 0), so every needle names it
# through $installer_glibc_floor, never by its literal.
#
# One row per verdict arm of version_cmp and per probe-failure shape:
# getconf's answer, ldd's first line (either empty = that probe fails), the
# expected verdict (install or refuse — its own column, never inferred from
# the needle), and on a refusal row the stderr needle. Both refusals carry
# the alternatives, so the refusal arm greps the owned $installer_glibc_advice
# rather than re-splitting its text. The table is
# unquoted so $installer_glibc_floor expands in it. Two rows carry their
# weight beyond the arm they cover: `malformed-token` (a leading dot) and
# `bare-integer` are the shapes the first implementation's comparison read
# as "at least the floor" — install instead of refuse — so they pin the
# fix, not just the current behavior. A blank or malformed row is not
# skipped: it reaches the `*)` arm below and fails with the row named, so
# an authoring slip reds the suite instead of silently shrinking it. The
# row count is asserted after the table for the same reason from the other
# side: a lost table (a truncated heredoc, a botched terminator edit) runs
# zero iterations, and the TAP plan being dynamic would hide it.
glibc_rows=0
while IFS='|' read -r glibc_case getconf_answer ldd_line verdict needle; do
	# Row shape first, before the installer runs: the sibling Windows
	# constants table validates every column up front for the same reason —
	# a row missing its case name or verdict is an authoring slip, and it
	# should red the suite without spending an installer pass on it. A
	# verdict that is neither install nor refuse still falls to the `*)`
	# arm below.
	if [ -z "$glibc_case" ] || [ -z "$verdict" ]; then
		tap_check "glibc preflight table: a row needs a case name and a verdict (got '$glibc_case|$verdict')" 1
		continue
	fi
	glibc_rows=$((glibc_rows + 1))
	reset_case_linux
	STUB_GLIBC_VERSION=$getconf_answer
	STUB_LDD_LINE="$ldd_line"
	install_run "glibc-$glibc_case"
	case "$verdict" in
	install)
		tap_check "Linux glibc $glibc_case: installer exits 0" "$RUN_STATUS"
		assert_installed "Linux glibc $glibc_case: installs the linux-amd64 fixture" \
			"$fixtures/relate-linux-amd64"
		;;
	refuse)
		assert_preflight_failure "Linux glibc $glibc_case" "$needle"
		grep -qF "$installer_glibc_advice" "$RUN_ERR"
		tap_check "Linux glibc $glibc_case: the refusal names the alternatives" $?
		;;
	*)
		tap_check "Linux glibc $glibc_case: the table's verdict column is install or refuse (got '$verdict')" 1
		;;
	esac
done <<TABLE
below-floor|2.31||refuse|older than the $installer_glibc_floor relate-linux-amd64 requires
exact-floor|$installer_glibc_floor||install|
above-floor|$glibc_above_floor||install|
musl||musl libc (x86_64)|refuse|not glibc-based
ldd-below-floor||ldd (Ubuntu GLIBC 2.31-0ubuntu3.1) 2.31|refuse|older than the $installer_glibc_floor
ldd-at-floor||ldd (Ubuntu GLIBC $installer_glibc_floor-0ubuntu3.1) $installer_glibc_floor|install|
undetermined|||refuse|not glibc-based
malformed-token||ldd (Ubuntu GLIBC .35-0ubuntu3.1) .35|refuse|not glibc-based
bare-integer||ldd (Ubuntu GLIBC 2-0ubuntu3.1) 2|refuse|older than the $installer_glibc_floor
TABLE
[ "$glibc_rows" -gt 0 ]
tap_check "drift guard: the glibc preflight table has rows" $?

# --- 2. The direct route and GITHUB_TOKEN --------------------------------------
#
# Every asset comes from the direct browser route and no GitHub API request
# is made (ADR-0585) — the anonymous API's shared-IP rate limit is the
# failure this shape removes. GITHUB_TOKEN is not read at all.

reset_case
install_run token-unset
tap_check "token unset: installer exits 0" "$RUN_STATUS"
! grep -q "Authorization" "$RUN_LOG"
tap_check "token unset: no Authorization header in any curl call" $?
assert_all_assets_downloaded "token unset"

reset_case
GITHUB_TOKEN=test-token
install_run token-set
tap_check "token set: installer exits 0 — the token is not read" "$RUN_STATUS"
! grep -q "Authorization" "$RUN_LOG"
tap_check "token set: no Authorization header anywhere (GITHUB_TOKEN never rides a request)" $?
assert_installed "token set: installs the fixture binary" "$fixtures/relate-darwin-arm64"

# --- 2a. Direct-route failures --------------------------------------------------
#
# Every case asserts through the harness lib's failure-assertion helpers
# and keeps only what is specific to it beside the call.

reset_case
STUB_MODE=sums_404
install_run sums-404
assert_manifest_failure \
	"manifest 404" \
	"GET $installer_download_base/$TEST_TAG/SHA256SUMS: http status: 404"

reset_case
STUB_MODE=sums_403
install_run sums-403
assert_manifest_failure \
	"manifest 403 (rate-limit shape)" \
	"GET $installer_download_base/$TEST_TAG/SHA256SUMS: http status: 403"
! grep -qF "private" "$RUN_ERR"
tap_check "manifest 403 (rate-limit shape): no private-repository advice — that is not the failure" $?

reset_case
STUB_MODE=sig_404
install_run sig-404
assert_verify_failure \
	"signature 404" \
	"GET $installer_download_base/$TEST_TAG/SHA256SUMS.sig: http status: 404"

reset_case
STUB_MODE=binary_404
install_run binary-404
assert_download_failure \
	"binary 404" \
	"GET $installer_download_base/$TEST_TAG/relate-darwin-arm64: http status: 404"
assert_all_assets_downloaded "binary 404"

# --- 2b. Download-base override (RELATE_RELEASE_DOWNLOAD_URL) --------------------

reset_case
RELATE_RELEASE_DOWNLOAD_URL=https://mirror.test/releases/download
install_run download-url-override
tap_check "download URL override: installer exits 0" "$RUN_STATUS"
grep -qF "https://mirror.test/releases/download/$TEST_TAG/SHA256SUMS" "$RUN_LOG"
tap_check "download URL override: every asset is fetched from the override base" $?
! grep -qF "$installer_download_base" "$RUN_LOG"
tap_check "download URL override: the canonical base is not fetched" $?

reset_case
RELATE_RELEASE_DOWNLOAD_URL=http://mirror.test/releases/download
install_run download-url-override-http
assert_preflight_failure \
	"download URL override, http scheme" \
	"RELATE_RELEASE_DOWNLOAD_URL must be an https:// URL"

reset_case
RELATE_RELEASE_DOWNLOAD_URL=http://127.0.0.1:9/releases/download
install_run download-url-override-loopback
assert_preflight_failure \
	"download URL override, loopback http (the CLI seam's dev carve-out)" \
	"RELATE_RELEASE_DOWNLOAD_URL must be an https:// URL"
reset_case
RELATE_RELEASE_DOWNLOAD_URL=
install_run download-url-override-empty
tap_check "download URL override, empty value: installer exits 0" "$RUN_STATUS"
grep -qF "$installer_download_base/$TEST_TAG/SHA256SUMS" "$RUN_LOG"
tap_check "download URL override, empty value: the canonical base is fetched (empty means default)" $?

# --- 3. Happy path ------------------------------------------------------------

reset_case
install_run happy
tap_check "happy path: installer exits 0" "$RUN_STATUS"
[ -f "$RUN_HOME/.local/bin/relate" ]
tap_check "happy path: \$HOME/.local/bin/relate exists" $?
[ -x "$RUN_HOME/.local/bin/relate" ]
tap_check "happy path: installed file is executable" $?
assert_installed "happy path: installed content matches the fixture" "$fixtures/relate-darwin-arm64"
[ "$(ls -A "$RUN_HOME/.local/bin")" = "relate" ]
tap_check "happy path: bin dir holds exactly the installed binary (no temp leftovers)" $?
grep -q '^-Y$' "$RUN_KEYGEN_LOG" && grep -q '^verify$' "$RUN_KEYGEN_LOG" &&
	grep -qxF "$INSTALLER_SIGNER" "$RUN_KEYGEN_LOG"
tap_check "happy path: ssh-keygen -Y verify ran under the relate-release identity" $?
call_is_before "releases/download/$TEST_TAG/SHA256SUMS.sig\$" "releases/download/$TEST_TAG/relate-darwin-arm64\$"
tap_check "happy path: SHA256SUMS.sig is downloaded before the binary asset" $?

# --- 3a. Release resolution (releases.json, ADR-0571) ---------------------------

# The committed publisher fixture — the document publish-releases-json.sh's
# own suite compares its output against — served byte-for-byte as the
# metadata document (publisher_doc mode, with the matching manifest
# variant): the end-to-end pin that the serialization the producer writes
# is the grammar latest_tag_of reads. When the two drift apart, this is
# the case that fails. The direct route must be asked for exactly the
# tag the document names.
reset_case
STUB_MODE=publisher_doc
install_run publisher-fixture
tap_check "publisher fixture as releases.json: installer exits 0" "$RUN_STATUS"
grep -qF "$installer_download_base/$PUBLISHER_FIXTURE_TAG/SHA256SUMS" "$RUN_LOG"
tap_check "publisher fixture as releases.json: the direct route is asked for the fixture's latest tag" $?
assert_installed "publisher fixture as releases.json: installs that release's product binary" \
	"$fixtures/relate-darwin-arm64"

reset_case
RELATE_RELEASES_JSON_URL=https://example.test/releases.json
install_run releases-url-override
tap_check "metadata URL override: installer exits 0" "$RUN_STATUS"
grep -qF "https://example.test/releases.json" "$RUN_LOG"
tap_check "metadata URL override: the override URL is fetched" $?
! grep -qF "$installer_releases_url" "$RUN_LOG"
tap_check "metadata URL override: the canonical URL is not fetched" $?

# The metadata seam is TLS-only like the download base (ADR-0586): a
# plaintext override dies before any request, and the canonical fetch is
# protocol-pinned across redirects.
reset_case
RELATE_RELEASES_JSON_URL=http://example.test/releases.json
install_run releases-url-override-http
assert_preflight_failure "metadata URL override, plain http" \
	"RELATE_RELEASES_JSON_URL must be an https:// URL"

reset_case
install_run releases-fetch-pinned
curl_call_args 'releases\.json$' | grep -qF -- "--proto-redir"
tap_check "metadata fetch: protocol-pinned to https across redirects" $?

# The install directory comes from HOME, so an empty or relative HOME dies
# before any request instead of installing relative to the working directory.
for bad_home in relhome ''; do
	reset_case
	RUN_HOME_ENV=$bad_home
	install_run "home-${bad_home:-empty}"
	assert_preflight_failure "HOME '$bad_home'" "HOME must be an absolute directory"
done

reset_case
RELATE_RELEASES_JSON_URL=
install_run releases-url-override-empty
tap_check "metadata URL override, empty value: installer exits 0" "$RUN_STATUS"
grep -qF "$installer_releases_url" "$RUN_LOG"
tap_check "metadata URL override, empty value: the canonical URL is fetched (empty means default)" $?

# --- 3b. Signature verification ------------------------------------------------

reset_case
STUB_MODE=sig_invalid
install_run sig-invalid
assert_verify_failure \
	"verify failure" \
	"signature verification failed"

# --- 3b'. Signed version binding (ADR-0457) ------------------------------------

reset_case
STUB_MODE=sums_no_version
install_run sums-no-version
assert_verify_failure \
	"no version header above the legacy ceiling" \
	"has no signed version header"

reset_case
STUB_MODE=sums_wrong_version
install_run sums-wrong-version
assert_verify_failure \
	"mismatched version header" \
	"SHA256SUMS is for $SUMS_WRONG_TAG, not the requested release $TEST_TAG"

reset_case
STUB_MODE=sums_empty_version
install_run sums-empty-version
assert_verify_failure \
	"empty version header" \
	"carries an empty version header"

reset_case
STUB_MODE=sums_no_space_header
install_run sums-no-space-header
assert_verify_failure \
	"no-space header spelling" \
	"has no signed version header"

reset_case
STUB_MODE=sums_extra_space_header
install_run sums-extra-space-header
tap_check "extra-space header value: installer exits 0 (both parsers trim)" "$RUN_STATUS"
assert_installed "extra-space header value: installs the fixture binary" "$fixtures/relate-darwin-arm64"

reset_case
STUB_MODE=legacy_tag
install_run legacy-tag
tap_check "headerless manifest at/below the legacy ceiling: installer exits 0" "$RUN_STATUS"
grep -q "legacy manifest" "$RUN_ERR"
tap_check "headerless manifest at/below the legacy ceiling: warns about the legacy manifest" $?
assert_installed "headerless manifest at/below the legacy ceiling: installs the fixture binary" \
	"$fixtures/relate-darwin-arm64"

reset_case
RUN_PATH="$nosshbin"
install_run no-ssh-keygen
assert_preflight_failure "ssh-keygen absent" "openssh-client"

# --- 3c. Real ssh-keygen roundtrip ---------------------------------------------
# The keypair, signing and patched-installer machinery lives in the harness
# (build_real_roundtrip_fixtures); these cases only assert over its result.
# The seven checks' descriptions are spelled once, as the named d_ variables
# below; the one probe branch drives both arms off them: the run arm asserts
# under each by name, the skip arm skips the same seven, passed explicitly.

d_patched="real ssh-keygen: patched copy differs only in the SIGNING_KEY line"
d_exit0="real ssh-keygen: installer exits 0 with a real signature"
d_content="real ssh-keygen: installed content matches the fixture"
d_stub_unused="real ssh-keygen: stub ssh-keygen was not invoked"
d_wrong_dies="real ssh-keygen, wrong signer key: installer dies non-zero"
d_wrong_msg="real ssh-keygen, wrong signer key: error mentions signature verification"
d_wrong_nothing="real ssh-keygen, wrong signer key: nothing installed"

if build_real_roundtrip_fixtures; then
	# Case 1: the patched copy differs from the shipped installer in
	# exactly the SIGNING_KEY line.
	[ "$(diff "$INSTALLER" "$patched_installer" | grep -c '^[<>]')" -eq 2 ]
	tap_check "$d_patched" $?
	# Case 2: a real signature verifies and installs.
	real_install_run real-sig-ok "$real_fixtures"
	tap_check "$d_exit0" "$RUN_STATUS"
	assert_installed "$d_content" "$fixtures/relate-darwin-arm64"
	[ ! -s "$RUN_KEYGEN_LOG" ]
	tap_check "$d_stub_unused" $?
	# Case 3: the second key's own fixture tree fails closed —
	# verification against the first key must reject its
	# differently-signed manifest.
	real_install_run real-sig-wrong-key "$wrong_fixtures"
	[ "$RUN_STATUS" -ne 0 ]
	tap_check "$d_wrong_dies" $?
	grep -q "signature verification failed" "$RUN_ERR"
	tap_check "$d_wrong_msg" $?
	[ ! -e "$RUN_HOME/.local/bin/relate" ]
	tap_check "$d_wrong_nothing" $?
else
	skip_real_case "$d_patched" "$d_exit0" "$d_content" "$d_stub_unused" \
		"$d_wrong_dies" "$d_wrong_msg" "$d_wrong_nothing"
fi

# --- 4. Checksum failure --------------------------------------------------------

reset_case
STUB_MODE=corrupt
install_run checksum-fail
assert_download_failure "checksum fail" "checksum verification failed"

# --- 5. Resolution failure ------------------------------------------------------

# Every case asserts through assert_resolution_failure, beside its stage
# siblings in the harness lib, and keeps only what is specific to it
# beside the call.

reset_case
STUB_MODE=metadata_unreachable
install_run metadata-unreachable
assert_resolution_failure \
	"metadata unreachable" \
	"could not read the release list from $installer_releases_url"
! grep -q "GITHUB_TOKEN" "$RUN_ERR"
tap_check "metadata unreachable: no GITHUB_TOKEN hint (no token can help fetch the website file)" $?
[ "$(grep -c 'could not read the release list from' "$INSTALLER")" -eq 1 ]
tap_check "metadata unreachable: the message text appears exactly once in install.sh" $?

reset_case
STUB_MODE=releases_malformed
install_run releases-malformed
assert_resolution_failure \
	"malformed releases.json" \
	"could not read the release list from $installer_releases_url: the document is malformed"

reset_case
STUB_MODE=releases_null_latest
install_run releases-null-latest
assert_resolution_failure \
	"null latest" \
	"latest is null: no stable release is published"

reset_case
STUB_MODE=releases_bad_tag
install_run releases-bad-tag
assert_resolution_failure \
	"latest.tag outside the vX.Y.Z shape" \
	"is not a vX.Y.Z release tag"

# --- 5a. A package-managed install is never overwritten -------------------------

# The marker `relate upgrade` reads: a package writes it beside the real
# binary and exposes that binary on PATH, so the install path is a symlink
# into the package's own directory. The refusal body is the CLI's own
# sentence, so the two consumers cannot advise different commands.

# The sentences and the declaring marker's fields come from the one fixture
# the CLI's own test and install.ps1's test read too.
pm_refusals=$ROOT/scripts/tests/fixtures/package-managed/refusal.txt
pm_fixture() { sh_bare_const "$1" "$pm_refusals"; }

reset_case
package_managed_fixture "" \
	"{\"manager\": \"$(pm_fixture manager)\", \"upgrade\": \"$(pm_fixture upgrade)\"}"
install_run package-managed
assert_install_failure "package-managed (symlinked install path)" \
	"$(pm_fixture declared)"
[ -L "$pm_home/.local/bin/relate" ]
tap_check "package-managed: the package's symlink is untouched" $?
! grep -q 'releases.json' "$RUN_LOG"
tap_check "package-managed: refused before any request" $?

reset_case
package_managed_fixture "-malformed" '{"manager": "homebrew"}'
install_run package-managed-malformed
assert_install_failure "package-managed (malformed marker)" \
	"$(pm_fixture malformed_prefix)"
grep -qF "unreadable/invalid" "$RUN_ERR"
tap_check "package-managed (malformed marker): the refusal names the marker's fault" $?

reset_case
pm_home="$sandbox/home-unmanaged-existing"
mkdir -p "$pm_home/.local/bin"
printf 'old binary\n' >"$pm_home/.local/bin/relate"
install_run unmanaged-existing
tap_check "unmanaged existing install: installer exits 0" "$RUN_STATUS"
assert_installed "unmanaged existing install: installed content matches the fixture" \
	"$fixtures/relate-darwin-arm64"

# --- 6. Cleanliness -------------------------------------------------------------

# The installer consults no GitHub API endpoint (ADR-0585): the section-0
# static guard pins its spelling and the stub's unexpected-URL arm fails any
# API request loudly, so one assertion over every case's curl log covers the
# whole run instead of a per-case repeat.
! grep -qE "$github_api_route_re" "$sandbox"/curl-*.log
tap_check "no case made a GitHub API request (ADR-0585)" $?

[ -z "$(ls -A "$itmp")" ]
tap_check "cleanliness: installer temp dirs removed (TMPDIR empty after all runs)" $?

# --- summary --------------------------------------------------------------------

tap_done
