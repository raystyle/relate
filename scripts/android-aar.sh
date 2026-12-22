#!/usr/bin/env bash
# Assemble and publish the Android archive (ADR-0750). An AAR is a zip with a
# fixed layout, so no Gradle or Android SDK is involved: the classes are the
# Java client's own build output (never a fork), the natives are the release
# legs' libraries.
#
#   android-aar.sh assemble --natives DIR --out DIR
#       DIR/arm64-v8a/librelate_ffi.so and DIR/x86_64/librelate_ffi.so, plus
#       clients/java/target/ built (mvn package -Pcentral-publish: classes,
#       sources and javadoc jars). Writes OUT/relate-android-<v>.aar and the
#       stamped OUT/relate-android-<v>.pom, -sources.jar, -javadoc.jar.
#   android-aar.sh publish --out DIR [--dry-run]
#       Signs OUT's files, bundles them in the Central Portal layout and
#       uploads the bundle (autoPublish, like the Java jars, ADR-0630). The
#       GPG key is already imported; MAVEN_GPG_PASSPHRASE,
#       MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_TOKEN come from the env.
#       --dry-run stops after the signed bundle is built.
#
# Env: ANDROID_API (default 26, the manifest's minSdkVersion, ADR-0750 §6).
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
JAVA="$REPO/clients/java"
ANDROID_API="${ANDROID_API:-26}"
GROUP_PATH="ai/relatedb"
ARTIFACT="relate-android"
PORTAL="https://central.sonatype.com/api/v1/publisher"

# The project version: the repo's one pom reader (release-bump.sh's).
project_version() { python3 "$REPO/scripts/lib/pom.py" get "$JAVA/pom.xml"; }

# A dependency's version, matched structurally by artifactId (the pom parses
# with a default xmlns, so elements match by local name).
dep_version() {
  python3 - "$JAVA/pom.xml" "$1" <<'PY'
import sys
import xml.etree.ElementTree as ET
root = ET.parse(sys.argv[1]).getroot()
for dep in root.iterfind("./{*}dependencies/{*}dependency"):
    if dep.findtext("{*}artifactId") == sys.argv[2]:
        version = (dep.findtext("{*}version") or "").strip()
        if not version:
            sys.exit("dependency " + sys.argv[2] + " has no pinned <version>")
        print(version)
        break
else:
    sys.exit("no dependency " + sys.argv[2])
PY
}

# One checksum helper for both GNU and BSD hosts: `digest md5|sha1 FILE`.
digest() {
  python3 -c 'import hashlib,sys; print(hashlib.new(sys.argv[1], open(sys.argv[2],"rb").read()).hexdigest())' "$1" "$2"
}

# Tools both modes lean on, checked up front so a bare runner fails by name.
for tool in zip unzip python3 sed; do
  command -v "$tool" >/dev/null || { echo "android-aar.sh needs $tool on PATH" >&2; exit 1; }
done

mode="${1:-}"; shift || true
natives=""; out=""; dry=false
while [ $# -gt 0 ]; do
  case "$1" in
    --natives) natives="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --dry-run) dry=true; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$out" ] || { echo "usage: $0 assemble|publish --out DIR [--natives DIR] [--dry-run]" >&2; exit 2; }
# $out is absolute from the first use on: publish() zips the bundle from
# inside a `cd` under $out, so a relative --out would resolve the output
# zip against that subdirectory instead of the caller's working directory
# — the spelling both release workflows pass, and the one the first
# Central publish (v1.6.0) died on. One normalization at the boundary
# where the argument is consumed, replacing assemble's own, in the
# repo's canonical argument-path form.
mkdir -p "$out"; out="$(CDPATH= cd -- "$out" && pwd)"
version="$(project_version)"

assemble() {
  [ -n "$natives" ] || { echo "assemble needs --natives" >&2; exit 2; }
  local classes="$JAVA/target/classes" work stage
  [ -d "$classes/ai" ] || { echo "build the Java client first: mvn -f clients/java/pom.xml package" >&2; exit 1; }
  for abi in arm64-v8a x86_64; do
    [ -s "$natives/$abi/librelate_ffi.so" ] || { echo "missing $natives/$abi/librelate_ffi.so" >&2; exit 1; }
    python3 "$REPO/scripts/check_elf_alignment.py" "$natives/$abi/librelate_ffi.so" >&2
  done
  for kind in sources javadoc; do
    [ -s "$JAVA/target/relate-$version-$kind.jar" ] \
      || { echo "missing clients/java/target/relate-$version-$kind.jar (build with the sources and javadoc goals)" >&2; exit 1; }
  done
  # A sources jar carries Java, never the staged natives (the v1.6.0 jars
  # shipped ~160 MB of them); the pom's maven-source-plugin config keeps them
  # out and this refuses a regression before anything is published.
  listing="$(unzip -Z1 "$JAVA/target/relate-$version-sources.jar")" \
    || { echo "cannot list relate-$version-sources.jar" >&2; exit 1; }
  if grep -q '^native/' <<<"$listing"; then
    echo "relate-$version-sources.jar contains native/ files; check maven-source-plugin excludeResources" >&2
    exit 1
  fi
  work="$(mktemp -d)"
  trap 'rm -rf "$work"' RETURN
  mkdir -p "$work/aar/jni" "$work/stage"
  stage="$work/stage"
  # The same compiled classes as the JVM jars, minus the desktop natives.
  ( cd "$classes" && zip -qr "$work/aar/classes.jar" . -x 'native/*' )
  sed "s/@MIN_SDK@/$ANDROID_API/" "$JAVA/android/AndroidManifest.xml" > "$work/aar/AndroidManifest.xml"
  : > "$work/aar/R.txt"
  for abi in arm64-v8a x86_64; do
    mkdir -p "$work/aar/jni/$abi"
    cp "$natives/$abi/librelate_ffi.so" "$work/aar/jni/$abi/"
  done
  # Compressed: the consuming app's Gradle plugin repackages jni/ into the APK
  # with its own compression and 16 KB alignment, so the archive's own
  # compression only shrinks the download.
  ( cd "$work/aar" && zip -q -X -r "$stage/$ARTIFACT-$version.aar" AndroidManifest.xml classes.jar R.txt jni )
  # Resolved into variables first: a failing reader inside a sed argument
  # would have its exit status discarded.
  local jna_version jackson_version
  jna_version="$(dep_version jna)"
  jackson_version="$(dep_version jackson-databind)"
  sed -e "s/@VERSION@/$version/" \
      -e "s/@JNA_VERSION@/$jna_version/" \
      -e "s/@JACKSON_VERSION@/$jackson_version/" \
      "$JAVA/android/relate-android.pom" > "$stage/$ARTIFACT-$version.pom"
  # A renamed or misspelled placeholder must not publish as a literal.
  if grep -q '@[A-Z_]*@' "$stage/$ARTIFACT-$version.pom" "$work/aar/AndroidManifest.xml"; then
    echo "unresolved @PLACEHOLDER@ in the stamped pom or manifest" >&2
    exit 1
  fi
  for kind in sources javadoc; do
    cp "$JAVA/target/relate-$version-$kind.jar" "$stage/$ARTIFACT-$version-$kind.jar"
  done
  # The whole set lands together, last: --out holds the previous complete
  # set or this one, never a mix.
  mv -f "$stage"/* "$out/"
  unzip -l "$out/$ARTIFACT-$version.aar" >&2
  echo "$out/$ARTIFACT-$version.aar"
}

publish() {
  local dir="$out/bundle/$GROUP_PATH/$ARTIFACT/$version" f
  for tool in gpg curl base64; do
    command -v "$tool" >/dev/null || { echo "publish needs $tool on PATH" >&2; exit 1; }
  done
  rm -rf "$out/bundle" "$out/bundle.zip"
  mkdir -p "$dir"
  for f in "$out/$ARTIFACT-$version"{.aar,.pom,-sources.jar,-javadoc.jar}; do
    [ -s "$f" ] || { echo "missing $f (run assemble)" >&2; exit 1; }
    cp "$f" "$dir/"
  done
  for f in "$dir"/*; do
    printf '%s' "${MAVEN_GPG_PASSPHRASE:?}" | gpg --batch --yes --pinentry-mode loopback \
      --passphrase-fd 0 --armor --detach-sign -o "$f.asc" "$f"
  done
  for f in "$dir"/*; do
    case "$f" in *.md5|*.sha1|*.asc) continue ;; esac
    digest md5 "$f" > "$f.md5"
    digest sha1 "$f" > "$f.sha1"
  done
  ( cd "$out/bundle" && zip -q -r "$out/bundle.zip" . )
  echo "bundle: $out/bundle.zip" >&2
  if $dry; then echo "dry run: nothing uploaded" >&2; return 0; fi

  local token id state i
  token="$(printf '%s:%s' "${MAVEN_CENTRAL_USERNAME:?}" "${MAVEN_CENTRAL_TOKEN:?}" | base64 | tr -d '\n')"
  id="$(curl -fsS -X POST -H "Authorization: Bearer $token" \
    -F "bundle=@$out/bundle.zip" \
    "$PORTAL/upload?name=$ARTIFACT-$version&publishingType=AUTOMATIC")"
  echo "deployment $id" >&2
  # Timeboxed: ~15 minutes, polling to the terminal PUBLISHED state so a
  # deployment that fails after validation still fails the job (ADR-0630).
  for i in $(seq 1 90); do
    state="$(curl -fsS -X POST -H "Authorization: Bearer $token" "$PORTAL/status?id=$id" \
      | python3 -c 'import json,sys; print(json.load(sys.stdin)["deploymentState"])')"
    echo "state: $state" >&2
    case "$state" in
      PUBLISHED) return 0 ;;
      FAILED) echo "Central rejected the deployment $id" >&2; exit 1 ;;
    esac
    sleep 10
  done
  echo "timed out waiting for Central to validate $id" >&2
  exit 1
}

case "$mode" in
  assemble) assemble ;;
  publish) publish ;;
  *) echo "usage: $0 assemble|publish ..." >&2; exit 2 ;;
esac
