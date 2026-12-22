# The install.sh test harness's section-0 drift guards: the checks that pin
# distribution/install.sh's constants, URLs and fixtures to the files that
# own them, plus the extraction helpers they share (`quoted_literal`,
# `sh_bare_const`, `rust_str_const`, `ps_function_body`, `ps_function_names`).
# Sourced by scripts/tests/test_install_sh.sh after the sandbox and harness
# lib are set up and before the fixtures are built; it runs its `tap_check`s
# at source time, in file order, so the TAP numbering is the entry file's.
# Never executed directly.
#
# Values the entry script and the harness factories read (the complete
# list of its interface; the file is sourced, so its other scratch globals
# are visible but are not a contract):
# `$installer_download_base`, `$installer_releases_url`,
# `$installer_glibc_floor`, `$installer_glibc_advice`,
# `$installer_windows_one_liner`, `$glibc_above_floor`, `$INSTALLER_SIGNER`,
# `$LEGACY_MANIFEST_TAG`, `$PUBLISHER_FIXTURE_TAG` and `$publisher_fixture`.

# --- 0. Drift guards ------------------------------------------------------------

# The one extraction idiom for the two installers' single-quoted
# constants: the value between the quotes on the assignment line whose
# name matches $1, read from file $2. The name pattern is passed whole,
# so install.sh's `NAME='...'` and install.ps1's `$Name = '...'` share
# it. Empty when no line matches (assert_same fails on an empty operand,
# so absence cannot pass a guard vacuously).
quoted_literal() { # $1 = name pattern, $2 = file
	sed -n "s/^$1 *= *'\\(.*\\)'\$/\\1/p" "$2"
}

# The one extraction idiom for a shell script's bare constants — install.sh's
# and the release gate's alike: the unquoted value on the `NAME=value` line
# of file $2, empty when the constant is absent (an empty operand fails
# assert_same, so absence cannot pass a guard vacuously).
sh_bare_const() { # $1 = constant name, $2 = file
	sed -n "s/^$1=//p" "$2"
}

# The one extraction idiom for a Rust `const NAME: &str = "VALUE";`
# declaration (an optional `pub(crate) ` visibility prefix): the value
# with its escaped quotes unescaped, empty when the constant is absent.
# The declaration may wrap — the value then starts on the line after the
# `=`, as the Windows one-liner's does.
rust_str_const() { # $1 = constant name, $2 = file
	sed -n "/^\(pub(crate) \)\{0,1\}const $1: &str =/{
		/[;]\$/!n
		s/^.*&str = *//
		s/^ *\"\(.*\)\"[;]\$/\\1/p
	}" "$2" | sed 's/\\"/"/g'
}

# The one extraction idiom for install.sh's override seams: the env var
# name in a `VAR=${ENV:-$CONST}` assignment line, empty when the seam is
# absent.
installer_override_env() { # $1 = install.sh variable, $2 = its default constant
	sed -n "s/^$1=\${\([A-Z_]*\):-\$$2}\$/\1/p" "$INSTALLER"
}

# The one extraction idiom for the glibc promise's distro list: the
# parenthesized, comma-separated `Debian …` list that follows the floor.
# The spec states it on its own line, install.sh's advice mid-sentence, so
# the match is unanchored and both homes share this one filter; the comma
# is what tells the list apart from the spec's other parenthetical Debian
# mention. Reads a text stream on stdin and collapses repeats by value;
# empty when absent (an empty operand fails assert_same, so absence cannot
# pass a guard vacuously).
glibc_distro_list() {
	sed -n 's/.*(\(Debian[^)]*,[^)]*\)).*$/\1/p' | sort -u
}

# The pinned SIGNING_KEY in install.sh must match the canonical public key
# committed at distribution/release-signing-key.pub; a release that rotates one
# without the other breaks verification for every user.
pinned_key=$(quoted_literal SIGNING_KEY "$INSTALLER")
pub_key=$(sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' \
	"$ROOT/distribution/release-signing-key.pub")
assert_same "drift guard: install.sh's pinned SIGNING_KEY matches distribution/release-signing-key.pub" \
	"$pinned_key" "$pub_key"

# The ADR-0457 wire contract exists in four spellings: the release producer's
# printf, manifest.rs's constants, install.sh's copy, and this harness's
# fixture writer. The prefix is the grammar itself (one space after the colon
# is load-bearing), so all four must carry the identical literal; the ceiling
# must agree too, or the two parsers accept different legacy windows.
manifest_rs="$ROOT/surfaces/relate-cli/src/upgrade_cmd/manifest.rs"
installer_ceiling=$(sh_bare_const LEGACY_MANIFEST_CEILING "$INSTALLER")
rust_ceiling=$(sed -n 's/^const LEGACY_MANIFEST_CEILING: (u64, u64, u64) = (\([0-9][0-9]*\), \([0-9][0-9]*\), \([0-9][0-9]*\));$/\1.\2.\3/p' \
	"$manifest_rs")
assert_same "drift guard: install.sh's LEGACY_MANIFEST_CEILING matches manifest.rs (ADR-0457)" \
	"$installer_ceiling" "$rust_ceiling"

# Prefix parity: the producer's printf, install.sh's assignment and the
# harness fixture writer's constant must all equal the literal manifest.rs
# carries, and install.sh's case pattern must match the header through that
# one variable rather than a re-spelled literal.
installer_prefix=$(quoted_literal SUMS_VERSION_PREFIX "$INSTALLER")
rust_prefix=$(rust_str_const SUMS_VERSION_PREFIX "$manifest_rs")
release_prefix=$(sed -n "s/^[[:space:]]*printf '\(.*\)%s\\\\n'.*> SHA256SUMS\$/\1/p" \
	"$ROOT/.github/workflows/release.yml")
assert_same "drift guard: the ADR-0457 sums header prefix is one literal in install.sh, manifest.rs, release.yml and the harness fixture" \
	"$installer_prefix" "$rust_prefix" "$release_prefix" "$SUMS_VERSION_PREFIX"
grep -qF 'case "$first_line" in' "$INSTALLER" &&
	grep -qF '"$SUMS_VERSION_PREFIX"*)' "$INSTALLER"
tap_check "drift guard: install.sh matches the header through the shared prefix" $?

# The installer resolves its release tag from the same releases.json the
# CLI's upgrade reads (ADR-0571): one canonical URL, spelled once per
# side — install.sh's assignment and releases_json.rs's RELEASES_JSON_URL
# constant — held equal here so the two consumers cannot drift onto
# different metadata sources.
releases_rs="$ROOT/surfaces/relate-cli/src/upgrade_cmd/releases_json.rs"
installer_releases_url=$(quoted_literal RELEASES_JSON_URL "$INSTALLER")
rust_releases_url=$(rust_str_const RELEASES_JSON_URL "$releases_rs")
assert_same "drift guard: install.sh's RELEASES_JSON_URL matches releases_json.rs (ADR-0571)" \
	"$installer_releases_url" "$rust_releases_url"

# The override env var is the other half of that seam (ADR-0571):
# releases_json.rs reads it through RELEASES_JSON_URL_ENV and install.sh
# references it on the metadata_url line — one spelling, held equal here
# so the two consumers cannot drift onto different seam names.
rust_releases_env=$(rust_str_const RELEASES_JSON_URL_ENV "$releases_rs")
installer_releases_env=$(installer_override_env metadata_url RELEASES_JSON_URL)
assert_same "drift guard: install.sh's override env var matches releases_json.rs (ADR-0571)" \
	"$rust_releases_env" "$installer_releases_env"

# The GitHub API is gone from the installer entirely (ADR-0585): the
# public repository serves every asset over the direct route, and the
# anonymous API's shared-IP 60/hour limit is the failure that broke the
# one-liner (ADR-0358's own finding). No spelling of an API request may
# return — not the base URL, not the per-tag, asset or latest endpoints.
! grep -qE "$github_api_route_re" "$INSTALLER"
tap_check "drift guard: install.sh consults no GitHub API endpoint (ADR-0585)" $?

# The installer's direct-route download base is the base the CLI's
# upgrade reads (ADR-0585): one canonical URL, spelled once per side —
# install.sh's DOWNLOAD_BASE assignment, and download_route.rs's
# canonical_download_base_for composed over release_channel's REPO
# constant — held equal here so the two consumers cannot drift onto
# different download routes or different repositories. The slug comes
# from the CLI side, so a repository move there breaks this guard until
# the installer's base follows.
route_rs="$ROOT/surfaces/relate-cli/src/release_channel/download_route.rs"
channel_rs="$ROOT/surfaces/relate-cli/src/release_channel/mod.rs"
repo_slug=$(rust_str_const REPO "$channel_rs")
installer_download_base=$(quoted_literal DOWNLOAD_BASE "$INSTALLER")
rust_base_template=$(sed -n 's|.*format!("\([^"]*\)/{repo}/releases/download").*|\1|p' "$route_rs")
assert_same "drift guard: install.sh's DOWNLOAD_BASE matches download_route.rs's canonical base (ADR-0585)" \
	"$installer_download_base" "$rust_base_template/$repo_slug/releases/download"

# The override env var is the other half of that seam: download_route.rs
# reads it through DOWNLOAD_URL_ENV and install.sh references it on the
# download_base line — one spelling, held equal here so the two
# consumers cannot drift onto different seam names.
rust_download_env=$(rust_str_const DOWNLOAD_URL_ENV "$route_rs")
installer_download_env=$(installer_override_env download_base DOWNLOAD_BASE)
assert_same "drift guard: install.sh's override env var matches download_route.rs (ADR-0585)" \
	"$rust_download_env" "$installer_download_env"

# The PowerShell installer (ADR-0586) carries its own copy of every
# constant above; its behavior is exercised by
# scripts/tests/test_install_ps1.ps1 on the Windows lane, and its copies are
# held to install.sh's and the CLI's here, on every host, so a rotation or a
# URL move cannot leave the Windows installer behind.
PS_INSTALLER="$ROOT/distribution/install.ps1"
grep -qF "Get-RelateHttpsSeam -Name '$rust_releases_env'" "$PS_INSTALLER" &&
	grep -qF "Get-RelateHttpsSeam -Name '$rust_download_env'" "$PS_INSTALLER"
tap_check "drift guard: install.ps1 reads the two override seams install.sh and the CLI read, through its https gate" $?
! grep -qE "$github_api_route_re" "$PS_INSTALLER"
tap_check "drift guard: install.ps1 consults no GitHub API endpoint (ADR-0585)" $?
# Windows PowerShell 5.1 decodes a BOM-less script as ANSI (`irm | iex`
# and `-File` alike), so a UTF-8 multi-byte character turns into other
# characters, a smart quote among them, which PowerShell treats as a string
# delimiter. The installer stays pure ASCII.
! LC_ALL=C grep -q "$(printf '[\200-\377]')" "$PS_INSTALLER"
tap_check "drift guard: install.ps1 is pure ASCII (Windows PowerShell 5.1 reads it as ANSI)" $?

# The signer identity and namespace is one value per installer: install.sh's
# SIGNER, which the real-roundtrip machinery signs under; its PowerShell
# copies are held to it by the Windows constants table below.
INSTALLER_SIGNER=$(quoted_literal SIGNER "$INSTALLER")

# The Chocolatey template (ADR-0659) carries the release URL and the Windows
# asset the installers use, and the shared package-managed marker. Its own
# behavior runs on Windows alone (the publish-registries job), but its copies
# are held to install.sh's and the shared vocabulary here, on every host, so
# a URL move or an asset rename cannot strand the channel.
CHOCO_TEMPLATE="$ROOT/distribution/chocolatey/tools/chocolateyinstall.ps1"
installer_asset_prefix=$(sh_bare_const ASSET_PREFIX "$INSTALLER")

# Every PowerShell constant the two Windows homes carry is one row: the
# constant's name, the homes that carry it (p = install.ps1,
# c = the Chocolatey template), the value it must equal — a variable or a
# command substitution, expanded once when the table is read — and the
# label, the only per-row text. The loop is this family's one guard shape:
# what was one shape typed out once per (constant, file) pair is now one
# model of "a constant with homes". The name pattern is built as a bracket
# expression (`[$]Name`), the escape-free way to match a literal dollar in
# a BRE. A row missing its property, homes or label, and a home letter that
# names no file, red the suite instead of being skipped (`expected` needs no
# check of its own: assert_same rejects an empty operand). What the table
# asserts is counted, not what it reads: the counter ticks once per home
# actually checked, so a row that reaches no home cannot inflate it, and a
# lost table cannot run vacuously.
windows_const_checks=0
while IFS='|' read -r prop homes expected label; do
	if [ -z "$prop" ] || [ -z "$homes" ] || [ -z "$label" ]; then
		tap_check "Windows constants table: a row needs a property, a home and a label (got '$prop|$homes|$label')" 1
		continue
	fi
	for home in $homes; do
		case $home in
		p) windows_home=$PS_INSTALLER; home_name=install.ps1 ;;
		c) windows_home=$CHOCO_TEMPLATE; home_name='the Chocolatey template' ;;
		*)
			tap_check "Windows constants table: unknown home '$home' for \$$prop reds the suite" 1
			continue
			;;
		esac
		windows_const_checks=$((windows_const_checks + 1))
		assert_same "drift guard: $label ($home_name)" \
			"$(quoted_literal "[$]$prop" "$windows_home")" "$expected"
	done
done <<TABLE
RelateSigningKey|p c|$pub_key|the pinned signing key matches distribution/release-signing-key.pub
RelateSumsVersionPrefix|p c|$rust_prefix|the sums header prefix matches manifest.rs (ADR-0457)
RelateLegacyManifestCeiling|p c|$rust_ceiling|the legacy ceiling matches manifest.rs (ADR-0457)
RelateReleasesJsonUrl|p|$rust_releases_url|the releases.json URL matches releases_json.rs (ADR-0571)
RelateDownloadBase|p|$installer_download_base|the download base matches install.sh's (ADR-0585)
RelateSigner|p c|$INSTALLER_SIGNER|the signer matches install.sh's SIGNER (ADR-0115)
RelateReleaseUrl|c|$installer_download_base|the release base matches install.sh's DOWNLOAD_BASE
RelateAsset|c|$installer_asset_prefix-windows-amd64.exe|the Windows asset is the shared relate-windows-amd64.exe
RelatePackageMarker|p c|$(sh_bare_const MARKER_NAME "$INSTALLER")|the package-managed marker matches install.sh's MARKER_NAME
RelateTagPattern|c|$(quoted_literal '[$]RelateTagPattern' "$PS_INSTALLER")|the vX.Y.Z tag grammar is install.ps1's one literal
TABLE
[ "$windows_const_checks" -gt 0 ]
tap_check "drift guard: the Windows constants table checked at least one home" $?

# The one extraction idiom for a PowerShell function: the lines from
# `function $1 {` through its column-0 closing brace, empty when the function
# is absent (assert_same fails on an empty operand, so a missing copy cannot
# pass vacuously).
ps_function_body() { # $1 = function name, $2 = file
	sed -n "/^function $1 {$/,/^}$/p" "$2"
}

# The one normalization of the two copies' naming differences, so a shared
# body compares equal: the refusal helper (install.ps1's Stop-RelateInstall,
# the template's Stop-RelateChocolateyInstall) and the script label each copy
# prefixes a warning with both fold to one token.
normalize_shared() {
	sed -e 's/Stop-RelateChocolateyInstall /Stop-Relate /g' \
		-e 's/Stop-RelateInstall /Stop-Relate /g' \
		-e 's/chocolateyinstall\.ps1: /SCRIPT: /g' \
		-e 's/install\.ps1: /SCRIPT: /g'
}

# The function names a PowerShell file declares: one sed idiom over both
# copies, so the shared set below is derived, never a hand-kept list.
ps_function_names() { # $1 = file
	sed -n 's/^function \([A-Za-z0-9-]*\) {.*/\1/p' "$1"
}

# A Chocolatey package is installed from the community repository and cannot
# source install.ps1, so its template carries its own copy of every helper it
# shares with the one-liner. The intersection of the two files' declared
# function names is the shared set: each is one body here, on every host, so
# a fix to either copy cannot strand the other, and a helper added to both
# copies joins the guard the moment it lands in both.
choco_functions=$(ps_function_names "$CHOCO_TEMPLATE")
shared_functions=
for shared_function in $(ps_function_names "$PS_INSTALLER"); do
	if printf '%s\n' "$choco_functions" | grep -qx "$shared_function"; then
		shared_functions="$shared_functions $shared_function"
	fi
done
# Guard the guard: an empty intersection would make the loop below vacuous.
[ -n "$shared_functions" ]
tap_check "drift guard: install.ps1 and the Chocolatey template share at least one helper" $?
for shared_function in $shared_functions; do
	assert_same "drift guard: $shared_function is one body in install.ps1 and the Chocolatey template" \
		"$(ps_function_body "$shared_function" "$PS_INSTALLER" | normalize_shared)" \
		"$(ps_function_body "$shared_function" "$CHOCO_TEMPLATE" | normalize_shared)"
done

# The Windows one-liner is spelled in three places — install.sh's pointer
# for Git Bash/MSYS/Cygwin, the CLI's Windows upgrade refusal, and
# install.ps1's own header — and must be one string.
installer_windows_one_liner=$(quoted_literal WINDOWS_INSTALL_ONE_LINER "$INSTALLER")
rust_windows_one_liner=$(rust_str_const WINDOWS_INSTALL_ONE_LINER \
	"$ROOT/surfaces/relate-cli/src/upgrade_cmd/mod.rs")
assert_same "drift guard: the Windows install one-liner is one string in install.sh and upgrade_cmd (ADR-0586)" \
	"$installer_windows_one_liner" "$rust_windows_one_liner"
grep -qF "#   $installer_windows_one_liner" "$PS_INSTALLER"
tap_check "drift guard: install.ps1's header documents the same one-liner" $?

# The Linux glibc floor is one promise in three homes (REL8-1841):
# install.sh's preflight constant, the release gate's documented floor
# (scripts/check-glibc-floor.sh), and the CLI spec's Platform requirements.
# A bump that moves one home and not the others makes the installer refuse
# systems the release supports, or ship a promise the gate rejects.
installer_glibc_floor=$(sh_bare_const GLIBC_FLOOR "$INSTALLER")
gate_glibc_floor=$(sh_bare_const floor_version "$ROOT/scripts/check-glibc-floor.sh")
# The installer's floor stated as a value the preflight tests: one above it,
# for the cases and the table's above-floor row to share, so neither can
# drift. Derived by bumping the floor's major component alone — it stays
# above the floor whatever a bump makes it (a hand-picked ceiling like 9.9
# would silently flip both rows to refusals the day the floor passed it) and
# assumes nothing about the floor's component count.
glibc_above_floor=$(($(printf '%s' "$installer_glibc_floor" | cut -d. -f1) + 1)).0
# Every spelling of the floor in the spec, not the first of one grammar: the
# promise sentence ("glibc X.Y or newer") and the `GLIBC_X.Y` symbol-version
# token the cap and the gate sentences use are the same fact. Collapsing by
# value means identical restatements pass and a divergent one fails the
# guard, where a first-match pick would silently ignore it.
spec_glibc_floors=$({
	sed -n 's/^.*glibc \([0-9][0-9]*\.[0-9][0-9]*\) or newer.*$/\1/p' "$ROOT/docs/api/cli/spec.md"
	grep -o 'GLIBC_[0-9][0-9]*\.[0-9][0-9]*' "$ROOT/docs/api/cli/spec.md" | sed 's/^GLIBC_//'
} | sort -u)
# All three homes in one call: assert_same is variadic by contract, and it
# rejects an empty operand, so a home that lost its floor fails here rather
# than needing a precondition of its own.
assert_same "drift guard: the glibc floor is one value in install.sh, check-glibc-floor.sh and the CLI spec (REL8-1841)" \
	"$installer_glibc_floor" "$gate_glibc_floor" "$spec_glibc_floors"
# The floor's promise is a number AND the distro list beside it, and the
# installer's advice repeats both: the number is guarded above, the list
# here. Both homes go through the one distro-list extraction and are
# compared by equality, so a distro added to one home and not the other
# fails the guard in either direction — containment alone would pass an
# extra entry in the installer. The subject is the GLIBC_ADVICE constant
# both refusals emit, never the whole file, so a comment mention cannot
# pass it; and a reworded list, or a home that lost its list, fails the
# equality rather than passing vacuously.
spec_distro_floor=$(glibc_distro_list < "$ROOT/docs/api/cli/spec.md")
installer_glibc_advice=$(quoted_literal GLIBC_ADVICE "$INSTALLER")
installer_distro_floor=$(printf '%s\n' "$installer_glibc_advice" | glibc_distro_list)
assert_same "drift guard: the installer's glibc advice names the same distro floor as the spec" \
	"$spec_distro_floor" "$installer_distro_floor"

# The legacy-tag fixture (built below) derives from the ceiling the guard
# just extracted, so a constant change cannot leave the fixture on a stale
# hardcoded tag.
LEGACY_MANIFEST_TAG="v$rust_ceiling"

# The publisher-fixture documents (built below) name the committed
# publisher fixture's latest.tag — derived here from that fixture rather
# than hand-spelled, so regenerating it with a newer release moves the
# tag with it. The sed range is latest_tag_of's own grammar: the
# top-level latest object's four-space-indented tag line, closed at the
# object's two-space brace before the prerelease slot's tag. A null
# latest matches nothing, failing the non-empty guard below.
publisher_fixture="$ROOT/.github/scripts/tests/fixtures/publish-releases-json-expected.json"
PUBLISHER_FIXTURE_TAG=$(sed -n '/^  "latest": [{]$/,/^  [}]/ s/^    "tag": "\(.*\)",$/\1/p' \
	"$publisher_fixture")
[ -n "$PUBLISHER_FIXTURE_TAG" ]
tap_check "drift guard: the publisher fixture carries a latest.tag the installer fixtures follow" $?
