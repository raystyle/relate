#!/bin/sh
# Seeded-failure proof for the publish-closure gate (ADR-0968, ADR-0971):
# `scripts/check-package.sh` must fail when it should.
#
# - a crate that packages but whose archive lacks a file lib.rs reads
#   passes the default mode (`--no-verify`, the positive control) and fails
#   `--verify` AT the `cargo package` build, before the witness step;
# - the same crate with the file included passes `--verify` and reaches the
#   witness scan (a cargo shim records `cargo xtask ...` and stops there);
# - a path dependency without a version fails the default mode.
#
# Hermetic: zero-dependency fixture crates under
# scripts/tests/fixtures/check-package/, CARGO_NET_OFFLINE, a sandbox target
# dir. Needs cargo and python3; without them the suite skips loudly, and
# RELATE_REQUIRE_TOOLS=1 (set by the release dry-run lanes, which have both)
# turns a missing tool into a failure.
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
FIX="$ROOT/scripts/tests/fixtures/check-package"

. "$ROOT/scripts/tests/lib/tap.sh"

# The gate reads the archive build's rlib from the target dir's debug/deps.
# The sandbox is outside the repository, so rust-toolchain.toml does not
# apply and the runner's own "stable" cargo (which lays the archive build
# out differently from the pinned one) would run. Use the pinned toolchain
# the release lanes use: when rustup has it, or may install it (CI only).
pinned=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")
if [ -n "$pinned" ] && command -v rustup >/dev/null 2>&1; then
	if ! rustup toolchain list 2>/dev/null | grep -q "^$pinned"; then
		[ "${GITHUB_ACTIONS:-}" = true ] && rustup toolchain install "$pinned" --profile minimal >&2
	fi
	if rustup toolchain list 2>/dev/null | grep -q "^$pinned"; then
		RUSTUP_TOOLCHAIN=$pinned
		export RUSTUP_TOOLCHAIN
	fi
fi
REAL_CARGO=$(command -v cargo || true)
if [ -z "$REAL_CARGO" ] || ! command -v python3 >/dev/null 2>&1; then
	reason="cargo and python3 are not both on PATH"
	if [ "${RELATE_REQUIRE_TOOLS:-}" = 1 ]; then
		tap_not_ok "check-package seeded failures: $reason (RELATE_REQUIRE_TOOLS=1)"
	else
		echo "SKIPPING check-package seeded failures: $reason. The release dry-run lanes have both and set RELATE_REQUIRE_TOOLS=1, where absence fails." >&2
		tap_skip "check-package seeded failures" "$reason"
	fi
	tap_done
	exit $?
fi

tap_sandbox check-package-verify

# One sandbox tree per case: the gate resolves its root as dirname $0/.., so
# a copy under <tree>/scripts/ runs against the fixture crate as the root.
crate=$(sed -n 's/^name = "\(.*\)"/\1/p' "$FIX/Cargo.toml.fixture" | head -1)

make_tree() { # $1 = name; $2 = "omit" drops data.txt from include; $3 = "unversioned" adds a bare path dependency
	tree="$sandbox/$1"
	mkdir -p "$tree/scripts" "$tree/src" "$tree/helper/src"
	cp "$ROOT/scripts/check-package.sh" "$tree/scripts/"
	# The publish set is the one fixture crate, named by its manifest.
	printf 'print("%s")\n' "$crate" >"$tree/scripts/crates_publish_order.py"
	cp "$FIX/src/lib.rs" "$tree/src/lib.rs"
	cp "$FIX/data.txt" "$tree/data.txt"
	cp "$FIX/helper/src/lib.rs" "$tree/helper/src/lib.rs"
	cp "$FIX/helper/Cargo.toml.fixture" "$tree/helper/Cargo.toml"
	if [ "$2" = omit ]; then
		sed 's/"data.txt", //' "$FIX/Cargo.toml.fixture" >"$tree/Cargo.toml"
	else
		cp "$FIX/Cargo.toml.fixture" "$tree/Cargo.toml"
	fi
	if [ "$3" = unversioned ]; then
		printf '\n[dependencies]\nrelate-fixture-helper = { path = "helper" }\n' >>"$tree/Cargo.toml"
	fi
}

# The shim forwards to the real cargo except `cargo xtask ...`: that is
# recorded and succeeds, so a run that reaches the witness scan passes.
mkdir "$sandbox/bin"
cat >"$sandbox/bin/cargo" <<SHIM
#!/bin/sh
if [ "\$1" = xtask ]; then
	echo "xtask-reached \$*" >>"\$XTASK_LOG"
	exit 0
fi
exec "$REAL_CARGO" "\$@"
SHIM
chmod +x "$sandbox/bin/cargo"

gate_in() ( # $1 = tree name; rest = gate args — the gate run from inside its tree
	name=$1
	shift
	cd "$sandbox/$name" || exit 99
	env CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$sandbox/$name/target" \
		XTASK_LOG="$sandbox/$name.xtask" PATH="$sandbox/bin:$PATH" \
		bash scripts/check-package.sh "$@"
)

run_gate() { # $1 = tree name; rest = gate args — the canonical capture (tap_run_capture) over this suite's gate; $sandbox/<tree>.out = stdout then stderr, status in $gate_status
	name=$1
	tap_run_capture "$sandbox/$name.stdout" "$sandbox/$name.stderr" -- gate_in "$@"
	gate_status=$tap_status
	cat "$sandbox/$name.stdout" "$sandbox/$name.stderr" >"$sandbox/$name.out"
}

has() { # $1 = description, $2 = literal needle, $3 = tree name — the gate's output must contain the needle
	grep -qF -- "$2" "$sandbox/$3.out"
	tap_check "$1" $?
}

# A failing check prints the gate's captured output (and the rlibs it left),
# so a red on another runner is diagnosable from the log alone.
dump() { # $1 = tree name
	sed "s/^/# $1: /" "$sandbox/$1.out"
	{ cargo --version; echo "RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-}"; } | sed "s/^/# $1 env: /"
	find "$sandbox/$1/target" -name 'librelate_core*' 2>/dev/null | sed "s/^/# $1 rlib: /"
}

# Seed: the archive omits data.txt that lib.rs include_str!s.
make_tree seeded omit plain
run_gate seeded
[ "$gate_status" -eq 0 ]
tap_check "control: the default mode (--no-verify) packages the seeded crate and exits 0" $?

run_gate seeded --verify
[ "$gate_status" -ne 0 ]
tap_check "seeded: --verify exits non-zero (status $gate_status)" $?
has "seeded: --verify fails at the cargo package build (failed to verify package tarball)" 'failed to verify package tarball' seeded
has "seeded: the failure names the file missing from the archive" data.txt seeded
assert_absent "seeded: --verify stops before the rlib scan" "no relate-core rlib" "$sandbox/seeded.out"
[ ! -e "$sandbox/seeded.xtask" ]
tap_check "seeded: --verify never reaches the witness step" $?

# Positive: the file is included.
make_tree included keep plain
run_gate included
[ "$gate_status" -eq 0 ]
tap_check "positive: the default mode passes the complete crate" $?
run_gate included --verify
[ "$gate_status" -eq 0 ] || dump included
[ "$gate_status" -eq 0 ]
tap_check "positive: --verify builds the archive and passes" $?
grep -q 'xtask-reached xtask check-invariants --artifact .*librelate_core-' "$sandbox/included.xtask" 2>/dev/null
tap_check "positive: --verify reaches the witness scan with the relate-core rlib it built" $?

# T1: a path dependency without a version.
make_tree unversioned keep unversioned
run_gate unversioned
[ "$gate_status" -ne 0 ]
tap_check "unversioned: the default mode exits non-zero (status $gate_status)" $?
has "unversioned: the failure names the unversioned dependency class" 'does not specify a version' unversioned

tap_done
