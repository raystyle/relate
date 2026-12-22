#!/bin/sh
# The release-witness scan step (scripts/witness_scan.sh, the body of the
# witness-scan composite action, ADR-0983): a required group that is absent
# fails, an empty directory fails, archives are unpacked before the scan,
# and the scan's own failure is the step's. A cargo shim records what the
# xtask would have scanned.
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
SCAN="$ROOT/scripts/witness_scan.sh"

. "$ROOT/scripts/tests/lib/tap.sh"

tap_sandbox witness-scan

mkdir "$sandbox/bin"
cat >"$sandbox/bin/cargo" <<'SHIM'
#!/bin/sh
printf '%s\n' "$@" >"$SHIM_ARGS"
exit "${SHIM_EXIT:-0}"
SHIM
chmod +x "$sandbox/bin/cargo"
SHIM_ARGS="$sandbox/args"
export SHIM_ARGS PATH="$sandbox/bin:$PATH"

scan() { # $1 = dir, rest = groups; stdout+stderr into $sandbox/out, status in $?
	rm -f "$SHIM_ARGS"
	bash "$SCAN" "$@" >"$sandbox/out" 2>&1
}

art="$sandbox/artifacts"
mkdir -p "$art/relate-linux-amd64" "$art/relate-ffi-x" "$art/npm-wasm"
echo bin >"$art/relate-linux-amd64/relate-linux-amd64"
mkdir "$sandbox/pack"
echo native >"$sandbox/pack/librelate_ffi.so"
tar -czf "$art/relate-ffi-x/relate-ffi-x.tar.gz" -C "$sandbox/pack" .
python3 -m zipfile -c "$art/npm-wasm/pkg.zip" "$sandbox/pack/librelate_ffi.so" >/dev/null

scan "$art" "relate-linux-*" "relate-ffi-*" "npm-wasm"
tap_check "every required group present: the scan runs" $?
grep -q "librelate_ffi.so" "$SHIM_ARGS"
tap_check "an archive's members are scanned, not just the archive" $?
grep -q "relate-linux-amd64/relate-linux-amd64" "$SHIM_ARGS"
tap_check "a plain file is scanned" $?

scan "$art" "relate-linux-*" "python-wheels-*"
status=$?
[ "$status" -ne 0 ] && grep -q "no artifact under $art matches 'python-wheels-\*'" "$sandbox/out" && [ ! -e "$SHIM_ARGS" ]
tap_check "an absent required group fails by name, before the scan" $?

empty="$sandbox/empty"
mkdir "$empty"
scan "$empty"
status=$?
[ "$status" -ne 0 ] && grep -q "nothing to scan" "$sandbox/out" && [ ! -e "$SHIM_ARGS" ]
tap_check "an empty directory fails, never a silent pass" $?

scan "$sandbox/no-such-dir" "x"
[ $? -ne 0 ]
tap_check "a missing directory fails" $?

(SHIM_EXIT=1; export SHIM_EXIT; scan "$art" "relate-linux-*")
[ $? -ne 0 ]
tap_check "the scan's own failure fails the step" $?

scan "$art"
tap_check "no required groups: a non-empty directory scans" $?

# --- the release job's required groups name real uploads ----------------

# Every required-groups glob of the artifact-witness job must match an
# `upload-artifact` name in the workflow (a matrix expression matches any
# text; a group's `*` is one sample character), or the job would fail on a rename at release time.
groups_match_uploads() { # $1 = a workflow file
	python3 - "$1" <<'PY'
import re, sys
text = open(sys.argv[1]).read()
names = [re.compile(".*".join(map(re.escape, re.split(r"\$\{\{.*?\}\}", n)))) for n in re.findall(
    r"upload-artifact@[^\n]*\n\s+with:\n\s+name: (.+)", text)]
job = text[text.index("  artifact-witness:"):]
groups = re.search(r'required-groups: "([^"]*)"', job).group(1).split()
missing = [g for g in groups if not any(n.fullmatch(g.replace("*", "X")) for n in names)]
sys.exit("no upload matches: " + " ".join(missing) if missing or not names else 0)
PY
}

groups_match_uploads "$ROOT/.github/workflows/release.yml"
tap_check "release.yml: every required group matches an upload-artifact name" $?

cat >"$sandbox/stale.yml" <<'YML'
jobs:
  build:
    steps:
      - uses: actions/upload-artifact@x # v7
        with:
          name: relate-ffi-${{ matrix.target }}
  artifact-witness:
    steps:
      - uses: ./.github/actions/witness-scan
        with:
          required-groups: "relate-ffi-* renamed-away-*"
YML
groups_match_uploads "$sandbox/stale.yml" 2>"$sandbox/err"
status=$?
[ "$status" -ne 0 ] && grep -q "renamed-away-\*" "$sandbox/err" && ! grep -q "relate-ffi" "$sandbox/err"
tap_check "a group that matches no upload name fails, naming only that group" $?

tap_done
