# The one TAP-ish assertion harness for the scripts/tests shell tests
# (LABS-622): numbered `ok`/`not ok` lines, a SKIP form, command wrappers
# that state their own outcome, a silent-failure assertion, an equality
# assertion over extracted literals, an absence assertion over capture
# files, a sandbox helper with signal-safe cleanup, and a plan+summary
# footer whose exit status is 0 only when nothing failed. POSIX sh
# bodies — source it:
#   . "$(dirname -- "$0")/lib/tap.sh"
#
# State (tap_num, tap_passed, tap_failed, sandbox, and the helpers'
# tap_-prefixed scratch) lives here, once — harnesses never re-declare
# counters or sandbox policy.
tap_num=0
tap_passed=0
tap_failed=0

tap_ok() { # $1 = description
	tap_num=$((tap_num + 1))
	printf 'ok %d - %s\n' "$tap_num" "$1"
	tap_passed=$((tap_passed + 1))
}

tap_not_ok() { # $1 = description
	tap_num=$((tap_num + 1))
	printf 'not ok %d - %s\n' "$tap_num" "$1"
	tap_failed=$((tap_failed + 1))
}

tap_skip() { # $1 = description, $2 = reason — an ok line that skips
	tap_ok "$1 # SKIP $2"
}

tap_check() { # $1 = description, $2 = status (0 = pass, like $?)
	if [ "$2" -eq 0 ]; then
		tap_ok "$1"
	else
		tap_not_ok "$1"
	fi
}

tap_check_refusal() { # $1 = description, $2 = status (non-zero = pass, like $? from a refusal) — tap_check over the inverted status, so the one ok/not-ok fork stays in tap_check
	tap_check "$1" "$(( ! $2 ))"
}

tap_run_capture() { # $1 = out file, $2 = err file, then `--`, then the command; captures its stdout/stderr into the two files and its exit status into tap_status — the one run-capture form the per-suite run_gate wrappers parameterize
	tap_cap_out=$1
	tap_cap_err=$2
	shift 2
	[ "${1-}" = "--" ] && shift
	"$@" >"$tap_cap_out" 2>"$tap_cap_err"
	tap_status=$?
}

tap_run_status() { # $1 = description, $2 = expected outcome (success|failure); rest = the command
	tap_desc="$1"
	tap_expect="$2"
	shift 2
	if "$@" >/dev/null 2>&1; then
		tap_got=success
	else
		tap_got=failure
	fi
	if [ "$tap_got" = "$tap_expect" ]; then
		tap_check "$tap_desc" 0
	else
		tap_check "$tap_desc" 1
	fi
}

tap_run_success() { # $1 = description; rest = the command that must exit 0
	tap_desc="$1"
	shift
	tap_run_status "$tap_desc" success "$@"
}

tap_run_failure() { # $1 = description; rest = the command that must exit non-zero
	tap_desc="$1"
	shift
	tap_run_status "$tap_desc" failure "$@"
}

assert_failed_empty() { # $1 = description; rest = the command that must print nothing and fail
	tap_desc="$1"
	shift
	tap_out=$("$@" 2>/dev/null)
	tap_cmd_status=$?
	# The house status spelling: the test succeeds when the output was
	# empty AND the command failed — the one ok/not-ok fork stays in
	# tap_check. The command's status is scratch, never tap_status (that
	# is tap_run_capture's outcome channel).
	[ -z "$tap_out" ] && [ "$tap_cmd_status" -ne 0 ]; tap_check "$tap_desc" $?
}

assert_absent() { # $1 = description, $2 = literal needle, $3 = file — the fixed
	# string must not appear in the file; a not-ok line carries the lines
	# that did, paste-joined on the failure line. A missing file is its
	# own failure, never a pass, and so is a grep that could not read or
	# match: grep's status is three-valued (0 found, 1 absent, 2 error)
	# and each value routes to its own outcome — an error can never
	# masquerade as absence. The needle is literal (grep -F): callers
	# pass the exact text they forbid, never a pattern. The absence
	# counterpart of assert_failed_empty: that one binds a failing
	# command's empty stdout, this one a capture file's content.
	tap_desc=$1
	tap_absent_needle=$2
	tap_absent_file=$3
	if [ ! -f "$tap_absent_file" ]; then
		tap_not_ok "$tap_desc: no capture file $tap_absent_file to read"
		return
	fi
	tap_absent_out=$(grep -F "$tap_absent_needle" "$tap_absent_file")
	tap_absent_status=$?
	case $tap_absent_status in
	0)
		tap_not_ok "$tap_desc: $(printf '%s\n' "$tap_absent_out" | paste -sd';' -)"
		;;
	1)
		tap_ok "$tap_desc"
		;;
	*)
		tap_not_ok "$tap_desc: grep could not read the capture (status $tap_absent_status)"
		;;
	esac
}

assert_same() { # $1 = description, $2.. = values that must all be non-empty and equal
	tap_desc="$1"
	shift
	[ "$#" -ge 2 ] || {
		echo "assert_same: needs at least two values: $tap_desc" >&2
		exit 2
	}
	tap_same=0
	tap_first=''
	for tap_value in "$@"; do
		[ -n "$tap_value" ] || tap_same=1
		if [ -z "$tap_first" ]; then
			tap_first=$tap_value
		elif [ "$tap_value" != "$tap_first" ]; then
			tap_same=1
		fi
	done
	tap_check "$tap_desc" $tap_same
}

tap_sandbox() { # $1 = mktemp tag; sets $sandbox, cleans up on EXIT and signals
	# The suites run set -u, not set -e: a failed mktemp must stop here,
	# not leave an empty sandbox for every later path to resolve against.
	sandbox=$(mktemp -d "${TMPDIR:-/tmp}/${1}.XXXXXX") || {
		echo "tap_sandbox: mktemp failed for $1" >&2
		exit 1
	}
	# Canonical spelling once, here: TMPDIR may end in a slash, which
	# leaves a double slash in the mktemp result; cd+pwd collapses it so
	# every consumer — including a script under test that resolves its
	# own location the same way — sees the same string.
	sandbox=$(cd "$sandbox" && pwd) || exit 1
	trap 'rm -rf "$sandbox"' EXIT
	trap 'exit 1' HUP INT TERM
}

tap_done() { # plan + summary; exit status 0 only when nothing failed
	printf '%d..%d\n' 1 "$tap_num"
	printf '# pass %d, fail %d (of %d)\n' "$tap_passed" "$tap_failed" "$tap_num"
	[ "$tap_failed" -eq 0 ]
}
