#!/usr/bin/env bash
# Emulator smoke for the Android archive (ADR-0750): run the packaged client
# classes and the x86_64 library on a booted emulator through `app_process`
# and execute a query (docs/api/java/examples BundledNative, the same
# example the JVM jars' integration test runs). Needs adb, the SDK's d8, and
# a built AAR from android-aar.sh.
#
# usage: android-smoke.sh AAR
# Env: ANDROID_HOME (SDK root with build-tools and a platform), as on CI.
set -euo pipefail

aar="$(cd "$(dirname "${1:?usage: $0 AAR}")" && pwd)/$(basename "$1")"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
JAVA="$REPO/clients/java"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

d8="$(find "${ANDROID_HOME:?}/build-tools" -name d8 -type f | sort | tail -1)"
android_jar="$(find "$ANDROID_HOME/platforms" -name android.jar | sort | tail -1)"

# The AAR's own classes and library, plus the example (test classes) and
# JNA's and Jackson's Android-usable pieces.
unzip -q "$aar" -d "$work/aar"
# The API level the AAR declares, so the dex is built for what ships.
min_sdk="$(sed -n 's/.*android:minSdkVersion="\([0-9]*\)".*/\1/p' "$work/aar/AndroidManifest.xml")"
[ -n "$min_sdk" ] || { echo "no minSdkVersion in the AAR manifest" >&2; exit 1; }
mvn -q -B -f "$JAVA/pom.xml" dependency:copy-dependencies -DincludeScope=runtime \
  -DexcludeArtifactIds=jna -DoutputDirectory="$work/deps"
# JNA's version as the AAR's own pom (beside it) declares it.
jna_version="$(python3 - "${aar%.aar}.pom" <<'PY'
import sys
import xml.etree.ElementTree as ET
for dep in ET.parse(sys.argv[1]).getroot().iterfind("./{*}dependencies/{*}dependency"):
    if dep.findtext("{*}artifactId") == "jna":
        print(dep.findtext("{*}version"))
PY
)"
[ -n "$jna_version" ] || { echo "no jna dependency in ${aar%.aar}.pom" >&2; exit 1; }
mvn -q -B dependency:copy -Dartifact="net.java.dev.jna:jna:$jna_version:aar" -DoutputDirectory="$work/jna-aar"
unzip -q "$work/jna-aar"/jna-*.aar -d "$work/jna"
( cd "$JAVA/target/test-classes" && zip -qr "$work/example.jar" ai/relatedb/examples )

mkdir -p "$work/dex"
"$d8" --min-api "$min_sdk" --lib "$android_jar" --output "$work/dex" \
  "$work/aar/classes.jar" "$work/jna/classes.jar" "$work/example.jar" "$work"/deps/*.jar
( cd "$work/dex" && zip -q "$work/smoke.jar" classes*.dex )

abi="$(adb shell getprop ro.product.cpu.abi | tr -d '\r')"
[ "$abi" = x86_64 ] || [ "$abi" = arm64-v8a ] || { echo "unexpected emulator ABI: $abi" >&2; exit 1; }
adb shell rm -rf /data/local/tmp/relate-smoke
adb shell mkdir -p /data/local/tmp/relate-smoke/lib
adb push "$work/smoke.jar" /data/local/tmp/relate-smoke/smoke.jar
adb push "$work/aar/jni/$abi/librelate_ffi.so" /data/local/tmp/relate-smoke/lib/
adb push "$work/jna/jni/$abi/libjnidispatch.so" /data/local/tmp/relate-smoke/lib/

out="$(adb shell "CLASSPATH=/data/local/tmp/relate-smoke/smoke.jar LD_LIBRARY_PATH=/data/local/tmp/relate-smoke/lib app_process /data/local/tmp/relate-smoke ai.relatedb.examples.BundledNative" 2>&1 | tr -d '\r')"
echo "$out"
# The example prints its success marker only after the query's value checks.
echo "$out" | grep -qx 'n=1'
