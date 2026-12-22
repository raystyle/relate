#!/usr/bin/env bash
# The publish-closure gate (ADR-0665, ADR-0968): package every crate the
# release publishes, exactly as `cargo publish` would assemble them, without
# publishing.
#
# The publish set is not spelled here: scripts/crates_publish_order.py is the
# one owner of "which crates", so a crate added to or removed from the
# release changes this gate with it. Only the set is taken from it: one cargo
# invocation resolves the members together, so publish order is not checked.
#
# Usage: scripts/check-package.sh [--verify]
#   (default)  `cargo package --no-verify`: assemble each archive and validate
#              its manifest; compiles nothing. Catches a manifest cargo cannot
#              package (unversioned or path-only dependency, excluded file).
#              Per-PR budget: a few seconds warm.
#   --verify   also unpack each archive and build it from the .crate, so a
#              crate that packages but does not build (missing include files,
#              build.rs inputs, feature combinations the archive drops) fails
#              here. Compiles the closure: minutes, not seconds; the dry-run's
#              heavier tier runs it.
#            Then scans the relate-core rlib the verify build produced for the
#            unchecked-invariants witness (ADR-0983): `cargo xtask
#            check-invariants --artifact`; an absent rlib is an error.
# Env:   none. Needs cargo and python3 on PATH. Refuses (exit 1) when
#        RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, CARGO_BUILD_RUSTFLAGS or a
#        CARGO_TARGET_<triple>_RUSTFLAGS names the `relate_unchecked_invariants`
#        cfg: a package for release keeps every invariant check.
#
# Before a release cut the internal path-dep versions are ahead of the
# registry; one invocation over the whole set resolves them together, so the
# skew does not trip this gate. A dependency that is genuinely unversioned
# reads `dependency \`<name>\` does not specify a version`.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

# The refusal runs before anything is built. The cfg name is spelled in this
# one place beside the xtask's own refusal (`cargo xtask check-package`).
rustflags_vars=(RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS)
while IFS= read -r var; do
	rustflags_vars+=("$var")
done < <(env | sed -n 's/^\(CARGO_TARGET_[A-Za-z0-9_]*_RUSTFLAGS\)=.*/\1/p')
for var in "${rustflags_vars[@]}"; do
	case "${!var-}" in
	*relate_unchecked_invariants*)
		echo "check-package: $var names the relate_unchecked_invariants cfg: a package built for release must keep every invariant check (ADR-0983); unset it" >&2
		exit 1
		;;
	esac
done

verify=false
case "${1:-}" in
"") ;;
--verify) verify=true ;;
*)
	echo "usage: scripts/check-package.sh [--verify]" >&2
	exit 2
	;;
esac

# Captured by command substitution so a failing crates_publish_order.py
# stops the script (a process substitution would hide its exit status).
order=$(python3 scripts/crates_publish_order.py)
if [ -z "$order" ]; then
	echo "check-package: crates_publish_order.py named no crates" >&2
	exit 1
fi

names=()
while IFS= read -r crate; do
	names+=("$crate")
done <<<"$order"

flags=()
for crate in "${names[@]}"; do
	flags+=(-p "$crate")
done

if [ "$verify" = true ]; then
	# The witness scan below reads only what this run built: a relate-core
	# rlib left in the target dir by an earlier build is removed first.
	# cargo's own answer (CARGO_TARGET_DIR, `build.target-dir`), not a guess.
	target=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
	if [ -d "$target/debug/deps" ]; then
		find "$target/debug/deps" -name 'librelate_core-*.rlib' -delete
	fi
	echo "check-package: packaging ${#names[@]} crates, building each from its archive" >&2
	cargo package "${flags[@]}"
else
	echo "check-package: packaging ${#names[@]} crates (--no-verify)" >&2
	cargo package "${flags[@]}" --no-verify
fi

# The witness scan (ADR-0983): the relate-core rlib cargo built from its
# archive: `cargo package` verifies into the target dir's own debug/deps. An
# absent rlib is an error, never a pass.
if [ "$verify" = true ]; then
	rlibs=()
	while IFS= read -r rlib; do
		rlibs+=("$rlib")
	done < <(find "$target/debug/deps" -name 'librelate_core-*.rlib' | sort)
	if [ "${#rlibs[@]}" -eq 0 ]; then
		echo "check-package: no relate-core rlib under $target/debug/deps to scan for the witness" >&2
		exit 1
	fi
	cargo xtask check-invariants --artifact "${rlibs[@]}"
fi
