# The kit for the readelf-driven gate suites (test_check_linux_isa.sh,
# test_check_glibc_floor.sh): a fake readelf on PATH, the fixture writer
# that pairs with it, and the one gate runner and case runner both suites
# share. Sourced after scripts/tests/lib/tap.sh; tap.sh stays the generic
# TAP harness.
#
# A suite sets, before calling the runners: GATE (the script under test),
# sandbox (tap_sandbox) and stubbin (the dir gate_stub_readelf installed
# into).
#
# The stub convention has two halves, both here: gate_stub_fixture writes
# the report "<binary>.<suffix>" and the stub gate_stub_readelf installs
# reads it back.

gate_bash=$(command -v bash) || {
	echo "gate_stubs: bash not found on PATH" >&2
	exit 2
}

gate_stub_readelf() { # $1 = stub dir, $2 = the readelf flag the gate passes, $3 = fixture suffix; installs a fake readelf that cats "<binary>.<suffix>" for that flag and exits 1 otherwise (also when the fixture is absent — the readelf-failed state). An invalid flag aborts the suite: the bare call sites have no other observer
	# The one validity predicate, as a whitelist: a dash, then flag characters.
	printf '%s\n' "$2" | grep -Eq '^-[-A-Za-z0-9]*$' || {
		echo "gate_stub_readelf: flag must match -[-A-Za-z0-9]*: $2" >&2
		exit 2
	}
	mkdir -p "$1" || exit 2
	cat >"$1/readelf" <<STUB
#!/bin/sh
# Fake readelf: the fixture beside the named binary holds its report.
for last; do :; done
case "\$1" in
  "$2") cat "\$last.$3" ;;
  *) exit 1 ;;
esac
STUB
	chmod +x "$1/readelf"
}

gate_stub_fixture() { # $1 = binary path, $2 = fixture suffix; stdin = the report; writes an empty binary and its "<binary>.<suffix>" report — the writer half of gate_stub_readelf
	: >"$1" || exit 2
	cat >"$1.$2" || exit 2
}

gate_run() { # $1 = PATH the gate runs under, rest = gate arguments; captures stdout/stderr into $sandbox/out and $sandbox/err and the exit status into tap_status. bash is absolute so even an empty PATH starts the gate; env scopes PATH to the one run (a PATH prefix on a function call can persist in sh)
	gr_path=$1
	shift
	tap_run_capture "$sandbox/out" "$sandbox/err" -- env "PATH=$gr_path" "$gate_bash" "$GATE" "$@"
}

run_gate() { # gate arguments, under the stub readelf
	gate_run "$stubbin:$PATH" "$@"
}

# One case runner: the gate over a fixture, with the expected outcome and
# the exact expected line stated once — an empty line asserts the status
# only.
gate_case() { # $1 = description, $2 = pass|refusal, $3 = expected line (empty = status only); rest = gate arguments
	gc_desc=$1
	gc_want=$2
	gc_line=$3
	shift 3
	run_gate "$@"
	case "$gc_want" in
		pass) gc_assert=tap_check; gc_stream=out ;;
		refusal) gc_assert=tap_check_refusal; gc_stream=err ;;
		*)
			echo "gate_case: unknown outcome: $gc_want" >&2
			exit 2
			;;
	esac
	"$gc_assert" "$gc_desc" "$tap_status"
	if [ -n "$gc_line" ]; then
		assert_same "the $gc_want line is exact: $gc_desc" \
			"$(cat "$sandbox/$gc_stream")" "$gc_line"
	fi
}
