#!/usr/bin/env bash
# The release-witness scan (ADR-0983): unpack the archives under a directory
# of built artifacts and search every file for the unchecked-invariants
# witness with `cargo xtask check-invariants --artifact`.
#
# Usage: scripts/witness_scan.sh DIR [GROUP...]
#   DIR    directory of built or downloaded artifacts
#   GROUP  a shell glob relative to DIR; each must match at least one entry,
#          so an artifact that did not arrive fails the scan instead of
#          going unscanned. No groups = none required, but an empty DIR (no
#          file to scan) still fails.
# Archives unpacked: .tar.gz, .tgz (tar); .whl, .zip, .jar, .aar, .nupkg,
# .snupkg (python3 -m zipfile). Nested archives are scanned as files.
# Env: none. Needs bash, tar, python3 and cargo on PATH; run from the
# repository root (the xtask is the workspace's).
# Exit: 0 clean; 1 a group is missing, nothing to scan, or the scan failed
# (a carrying file exits 1 in the xtask, an unreadable one 2).
set -euo pipefail

if [ "$#" -lt 1 ]; then
	echo "usage: scripts/witness_scan.sh DIR [GROUP...]" >&2
	exit 2
fi
dir=$1
shift
if [ ! -d "$dir" ]; then
	echo "witness-scan: $dir is not a directory" >&2
	exit 1
fi

# Fixed globs are expanded relative to DIR; a missing group fails by name.
for group in "$@"; do
	if ! (cd "$dir" && compgen -G "$group" >/dev/null); then
		echo "witness-scan: no artifact under $dir matches '$group'" >&2
		exit 1
	fi
done

unpacked=$(mktemp -d)
trap 'rm -rf "$unpacked"' EXIT

n=0
while IFS= read -r -d '' archive; do
	n=$((n + 1))
	mkdir "$unpacked/$n"
	case "$archive" in
	*.tar.gz | *.tgz) tar -xzf "$archive" -C "$unpacked/$n" ;;
	*) python3 -m zipfile -e "$archive" "$unpacked/$n" ;;
	esac
done < <(find "$dir" -type f \( -name '*.tar.gz' -o -name '*.tgz' -o -name '*.whl' -o -name '*.zip' -o -name '*.jar' -o -name '*.aar' -o -name '*.nupkg' -o -name '*.snupkg' \) -print0)

files=()
while IFS= read -r -d '' file; do
	files+=("$file")
done < <(find "$dir" "$unpacked" -type f ! -name '*.tar.gz' ! -name '*.tgz' ! -name '*.whl' ! -name '*.zip' ! -name '*.jar' ! -name '*.aar' ! -name '*.nupkg' ! -name '*.snupkg' -print0)

if [ "${#files[@]}" -eq 0 ]; then
	echo "witness-scan: nothing to scan under $dir" >&2
	exit 1
fi
echo "witness-scan: scanning ${#files[@]} files from $n archives under $dir" >&2
cargo xtask check-invariants --artifact "${files[@]}"
