#!/bin/sh
# The check-package gate's refusal (ADR-0983): a build environment whose
# rustflags name the unchecked-invariants cfg is refused before anything
# is packaged, whichever variable carries it; clean flags are not refused
# (the run then stops at a cargo shim, so nothing is built).
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
GATE="$ROOT/scripts/check-package.sh"
CFG=relate_unchecked_invariants

. "$ROOT/scripts/tests/lib/tap.sh"

tap_sandbox check-package-env

# A cargo shim: a gate that passes the refusal must stop at the shim.
# The publish-order helper runs `cargo metadata`, which the shim passes
# through; every other subcommand stops here.
REAL_CARGO=$(command -v cargo)
mkdir "$sandbox/bin"
cat >"$sandbox/bin/cargo" <<SHIM
#!/bin/sh
[ "\$1" = metadata ] && exec "$REAL_CARGO" "\$@"
echo "cargo-shim-reached" >&2
exit 97
SHIM
chmod +x "$sandbox/bin/cargo"

refused() { # $1 = description, $2 = variable name; value names the cfg
	out="$sandbox/out"
	env "$2=--cfg $CFG" PATH="$sandbox/bin:$PATH" bash "$GATE" >"$out" 2>&1
	status=$?
	grep -q "$2 names the $CFG cfg" "$out" && [ "$status" -eq 1 ] \
		&& ! grep -q cargo-shim-reached "$out"
	tap_check "$1" $?
}

refused "RUSTFLAGS naming the cfg is refused with its name" RUSTFLAGS
refused "CARGO_ENCODED_RUSTFLAGS naming the cfg is refused" CARGO_ENCODED_RUSTFLAGS
refused "CARGO_BUILD_RUSTFLAGS naming the cfg is refused" CARGO_BUILD_RUSTFLAGS
refused "CARGO_TARGET_<triple>_RUSTFLAGS naming the cfg is refused" CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS

out="$sandbox/clean"
env RUSTFLAGS="-C link-arg=-fuse-ld=mold" PATH="$sandbox/bin:$PATH" bash "$GATE" >"$out" 2>&1
grep -q "names the $CFG cfg" "$out"
tap_check_refusal "clean rustflags are not refused (the gate reaches cargo)" $?

# --verify removes a stale relate-core rlib before it builds, so the witness
# scan reads only this run's output (the shim stops the run at cargo).
deps="$sandbox/target/debug/deps"
mkdir -p "$deps"
: >"$deps/librelate_core-0123456789abcdef.rlib"
: >"$deps/librelate_other-0123456789abcdef.rlib"
env CARGO_TARGET_DIR="$sandbox/target" PATH="$sandbox/bin:$PATH" bash "$GATE" --verify >"$sandbox/verify" 2>&1
[ ! -e "$deps/librelate_core-0123456789abcdef.rlib" ]
tap_check "--verify removes a stale relate-core rlib before building" $?
[ -e "$deps/librelate_other-0123456789abcdef.rlib" ]
tap_check "--verify leaves other crates' rlibs alone" $?
grep -q cargo-shim-reached "$sandbox/verify"
tap_check "--verify reaches cargo after the cleanup" $?

tap_done
