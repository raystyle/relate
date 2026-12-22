#!/bin/sh
# Hermetic suite for the Android AAR publisher (scripts/android-aar.sh):
# publish builds the Central Portal bundle from inside a `cd` under the
# --out directory, so a caller passing a relative --out — the spelling
# both release.yml and publish-registries.yml use — must still get its
# bundle zip beside the artifacts (the v1.6.0 Central publish died on
# the opposite: the output zip resolved against $out/bundle). AAR
# assembly needs the Java client's build output, so this suite covers
# publish against fixture artifacts; the assembled layout is exercised
# by the emulator smoke lane.
#
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)

. "$ROOT/scripts/tests/lib/tap.sh"

# publish signs with gpg and packs with zip; a host without either (or
# the shared readers, or bash — the publisher is a bash script and the
# release workflows invoke it as `bash`) skips the whole suite under its
# own name.
missing=''
for tool in gpg zip unzip python3 bash; do
	command -v "$tool" >/dev/null 2>&1 || missing="${missing:+$missing, }$tool"
done
if [ -n "$missing" ]; then
	tap_skip "Android AAR publisher suite" "$missing not available"
	tap_done
	exit 0
fi

tap_sandbox android-aar

# The sandbox repository: the publisher plus the pom machinery it
# resolves against, and a minimal pom — publish reads only the project
# version from it.
repo="$sandbox/repo"
mkdir -p "$repo/scripts/lib" "$repo/clients/java"
cp "$ROOT/scripts/android-aar.sh" "$repo/scripts/"
cp "$ROOT/scripts/lib/pom.py" "$ROOT/scripts/lib/version_element.py" \
	"$ROOT/scripts/lib/atomic_write.py" "$repo/scripts/lib/"
cat >"$repo/clients/java/pom.xml" <<'POM'
<project>
	<modelVersion>4.0.0</modelVersion>
	<groupId>ai.relatedb</groupId>
	<artifactId>relate</artifactId>
	<version>1.6.0</version>
</project>
POM
version=$(python3 "$repo/scripts/lib/pom.py" get "$repo/clients/java/pom.xml")
tap_check "the fixture pom reads" $?

out="$sandbox/out"
work="$sandbox/work"
mkdir -p "$out" "$work"

# Fixture assembled output: publish requires the four artifacts and only
# reads their bytes for signing and checksums.
for f in relate-android-$version.aar relate-android-$version.pom \
	relate-android-$version-sources.jar relate-android-$version-javadoc.jar; do
	printf 'fixture %s\n' "$f" >"$out/$f"
done

# The fixture signing key in its own home: the same gpg code path the
# release runs, never the production key. The passphrase is the fixture
# key's own — publish requires a non-empty one by design.
passphrase='relate-aar-fixture'
gnupg="$sandbox/gnupg"
mkdir -m 700 "$gnupg"
gpg --homedir "$gnupg" --batch --passphrase "$passphrase" --pinentry-mode loopback \
	--quick-generate-key 'relate-android-aar-test-fixture' rsa2048 sign never \
	>/dev/null 2>&1
tap_check "the fixture keypair generates" $?

# The regression: a RELATIVE --out, invoked from a working directory
# that is not the out directory. Dry-run: the signed bundle is built,
# nothing is uploaded. The subshell keeps the cwd change from leaking
# past the invocation, and the publisher runs under `bash` — it is a
# bash script (trap RETURN, pipefail), and CI's /bin/sh is dash, which
# dies at `set -euo pipefail`; the release workflows spell it `bash`
# too.
(
	cd "$work"
	GNUPGHOME="$gnupg" MAVEN_GPG_PASSPHRASE="$passphrase" \
		bash "$repo/scripts/android-aar.sh" publish --out ../out --dry-run \
		>"$sandbox/publish.out" 2>"$sandbox/publish.err"
)
tap_check "publish bundles a relative --out" $?

[ -s "$out/bundle.zip" ]
tap_check "the bundle zip exists beside the artifacts" $?

unzip -l "$out/bundle.zip" >"$sandbox/bundle.list" 2>/dev/null
tap_check "the bundle lists" $?
for entry in \
	"ai/relatedb/relate-android/$version/relate-android-$version.aar" \
	"ai/relatedb/relate-android/$version/relate-android-$version.pom" \
	"ai/relatedb/relate-android/$version/relate-android-$version.aar.asc"; do
	grep -Fq "$entry" "$sandbox/bundle.list"
	tap_check "the bundle carries $entry" $?
done

tap_done
