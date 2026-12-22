#!/usr/bin/env bash
# Release dry-run, sdist install leg (ADR-0971): build the PyPI source
# distribution, install it into a clean virtualenv the way a user without a
# wheel would (pip compiles the engine from the sdist), and answer one query.
#
# An sdist that packages cleanly but does not build (a missing path
# dependency, a build input outside the archive) is found by pip on a user's
# machine; this finds it before the cut. Compiles the engine: minutes, so it
# belongs to the heavier tier, not per PR.
#
# Usage: scripts/release_dryrun_sdist_install.sh
# Env:   DRYRUN_SDIST_WORK (optional, kept). Needs python3, maturin and cargo on PATH.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
here=$(cd "$(dirname "$0")" && pwd)
[ -f "$here/remediation.sh" ] && [ -r "$here/remediation.sh" ] || { echo "release-dryrun-sdist: cannot load scripts/remediation.sh (incomplete checkout?)" >&2; exit 2; }
# shellcheck source=remediation.sh
. "$here/remediation.sh"
# Every failing exit (the build, the install, the query check, a wrong
# sdist count) ends with the one remediation block.
finish() {
	status=$?
	if [ "$status" -ne 0 ]; then
		remediation "release dry-run, sdist install" \
			"ADR-0971: the sdist is built and installed before every tag; a broken sdist is a broken pip install for users." \
			"Fix the step the output above names (maturin build, exactly one sdist, pip install, the query check); do not skip the leg." \
			"a change to what the sdist ships needs the human driver."
	fi
	[ -z "${cleanup_dir:-}" ] || rm -rf "$cleanup_dir"
}
trap finish EXIT
# DRYRUN_SDIST_WORK keeps the work directory (the workflow scans the built
# extension in it afterwards, ADR-0983); unset, a temp dir removed on exit.
if [ -n "${DRYRUN_SDIST_WORK:-}" ]; then
	work=$DRYRUN_SDIST_WORK
	mkdir -p "$work"
else
	work=$(mktemp -d)
	cleanup_dir=$work
fi

# The run owns its outputs: a kept work directory may hold an earlier run's
# sdist, which would otherwise count here.
rm -rf "$work/dist"
(cd "$root/surfaces/relate-python" && maturin sdist --out "$work/dist")
sdists=()
for candidate in "$work"/dist/*.tar.gz; do
	[ -f "$candidate" ] && sdists+=("$candidate")
done
if [ "${#sdists[@]}" -ne 1 ]; then
	echo "release-dryrun-sdist: expected exactly one sdist, found ${#sdists[@]}" >&2
	exit 1
fi
sdist=${sdists[0]}

python3 -m venv "$work/venv"
"$work/venv/bin/pip" install --quiet "$sdist"

# From outside the repository, so the import cannot resolve to the source tree.
cd "$work"
"$work/venv/bin/python" - <<'PY'
import relate

conn = relate.connect(":memory:")
conn.execute("CREATE (:Person {name: $name})", {"name": "Alice"})
rows = list(conn.execute("MATCH (p:Person) RETURN p.name AS name"))
conn.close()
if [row["name"] for row in rows] != ["Alice"]:
    raise SystemExit(f"release-dryrun-sdist: the installed sdist answered {rows!r}")
print("release-dryrun-sdist: ok", relate.__file__)
PY
