#!/usr/bin/env bash
# The weekly unchecked-invariants lane (ADR-0983 section 8): build the tests
# with the switchable invariant checks compiled out, run them under a
# per-test timeout, and compare the failing set with the committed by-design
# list. Research evidence, never a PR gate.
#
# Usage: scripts/unchecked-invariants-lane.sh
# Run from anywhere; it works on the repository containing the script.
# Env:
#   UNCHECKED_TARGET_DIR  cargo target dir of the unchecked build
#                         (default: target/unchecked-invariants under the repo)
#   DEFAULT_TARGET_DIR    cargo target dir of the default build the witness
#                         control uses (default: UNCHECKED_TARGET_DIR-default)
#   UNCHECKED_PACKAGES    space-separated -p crates
#                         (default: relate-core relate-executor relate)
#   UNCHECKED_MIN_TESTS   fewest tests the run must hold (default 7000)
#   UNCHECKED_TEST_BUDGET seconds for the whole test run (default 1500)
#   UNCHECKED_BUILD_BUDGET seconds per build step (default 2400)
#   TIMEOUT               the timeout command (default: timeout)
# The cfgs are added to this host's CARGO_TARGET_<triple>_RUSTFLAGS, keeping
# what the variable already holds (mold, the x86-64 pin); a bare RUSTFLAGS
# would replace the config's pin. Needs cargo-nextest and python3.
# Exit: 0 the unchecked run matches the list; 1 a violation, a hang, or the
# build is not unchecked; 2 a bad environment.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
unchecked_dir=${UNCHECKED_TARGET_DIR:-$root/target/unchecked-invariants}
default_dir=${DEFAULT_TARGET_DIR:-$unchecked_dir-default}
packages=${UNCHECKED_PACKAGES:-relate-core relate-executor relate}
min_tests=${UNCHECKED_MIN_TESTS:-7000}
test_budget=${UNCHECKED_TEST_BUDGET:-1500}
build_budget=${UNCHECKED_BUILD_BUDGET:-2400}
to=${TIMEOUT:-timeout}
list=scripts/unchecked-invariants-expected-failures.txt

host=$(rustc -vV | sed -n 's/^host: //p')
[ -n "$host" ] || { echo "unchecked-lane: no rustc host triple" >&2; exit 2; }
flags_var="CARGO_TARGET_$(printf '%s' "$host" | tr 'a-z-' 'A-Z_')_RUSTFLAGS"
base_flags=${!flags_var:-}
case "$host" in
x86_64-unknown-linux-gnu)
	case "$base_flags" in *target-cpu*) ;; *) base_flags="${base_flags:+$base_flags }-C target-cpu=x86-64" ;; esac
	;;
esac

# The default build never sees the cfgs; the unchecked one sees them through
# the one variable. $1 = target dir, $2 = flags (may be empty); rest = cargo.
cargo_in() {
	local dir=$1 flags=$2
	shift 2
	env "CARGO_TARGET_DIR=$dir" "CARGO_INCREMENTAL=0" "$flags_var=$flags" \
		"$to" "$build_budget" cargo "$@"
}
unchecked_flags="${base_flags:+$base_flags }--cfg relate_unchecked_invariants --cfg relate_unchecked_invariants_acknowledged"

# The relate-core lib test binary under a target dir: the witness control.
core_binary() {
	local found
	found=$(find "$1/debug/deps" -maxdepth 1 -type f -perm -u+x -name 'relate_core-*' ! -name '*.d' | sort)
	[ "$(printf '%s\n' "$found" | grep -c .)" -eq 1 ] || {
		echo "unchecked-lane: want exactly one relate_core test binary under $1, found: ${found:-none}" >&2
		exit 2
	}
	printf '%s\n' "$found"
}

echo "== default build: the xtask and the relate-core test binary (the witness control)"
cargo_in "$default_dir" "$base_flags" build -p xtask
cargo_in "$default_dir" "$base_flags" test -p relate-core --lib --no-run
xtask="$default_dir/debug/xtask"
default_bin=$(core_binary "$default_dir")
"$xtask" check-invariants --artifact "$default_bin" \
	|| { echo "unchecked-lane: the DEFAULT build carries the unchecked witness" >&2; exit 1; }

echo "== unchecked build: flags '$unchecked_flags'"
# shellcheck disable=SC2086 # the package list is word-split on purpose
pkg_args=$(for p in $packages; do printf -- '-p %s ' "$p"; done)
# shellcheck disable=SC2086
cargo_in "$unchecked_dir" "$unchecked_flags" nextest run --profile unchecked --no-run $pkg_args
unchecked_bin=$(core_binary "$unchecked_dir")
rc=0
"$xtask" check-invariants --artifact "$unchecked_bin" >/dev/null 2>&1 || rc=$?
if [ "$rc" -ne 1 ]; then
	echo "unchecked-lane: the unchecked build does not carry the witness (xtask exit $rc, want 1): it is not unchecked" >&2
	exit 1
fi
echo "witness present in the unchecked build, absent from the default build"

echo "== unchecked test run (budget ${test_budget}s, per-test kill after 5 x 120s)"
rm -f target/nextest/unchecked/junit.xml "$unchecked_dir/nextest/unchecked/junit.xml"
# A failing test is expected; the verdict is the comparison below. A run that
# died before writing a JUnit file fails there, not here.
# shellcheck disable=SC2086
env "CARGO_TARGET_DIR=$unchecked_dir" "CARGO_INCREMENTAL=0" "$flags_var=$unchecked_flags" \
	"$to" "$test_budget" cargo nextest run --profile unchecked --no-fail-fast $pkg_args || true
junit=$(find target/nextest/unchecked "$unchecked_dir/nextest/unchecked" -name junit.xml 2>/dev/null | head -n 1 || true)
[ -n "$junit" ] || { echo "unchecked-lane: the test run wrote no JUnit file (build failure or the budget fired)" >&2; exit 1; }

echo "== outcome diff against $list"
python3 scripts/unchecked_invariants_compare.py --junit "$junit" --expected "$list" --min-tests "$min_tests"
