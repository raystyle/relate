#!/bin/sh
# scripts/unchecked_invariants_compare.py (ADR-0983 weekly unchecked lane):
# the run's failing set against the committed by-design list. Negative
# fixtures: an unlisted failure, a listed test that now passes or is absent
# (the list only shrinks), a per-test timeout (a hang), an empty run, and
# malformed lists; plus determinism: the same run in a different order
# prints the same bytes.
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
CMP="$ROOT/scripts/unchecked_invariants_compare.py"
PYTHON=${PYTHON:-python3}

. "$ROOT/scripts/tests/lib/tap.sh"

tap_sandbox unchecked-compare

# One JUnit testcase in nextest's shape.
case_xml() { # $1 = binary id, $2 = test name, $3 = pass|fail|flaky|timeout|skip
	case $3 in
	pass) printf '        <testcase name="%s" classname="%s" time="0.01"/>\n' "$2" "$1" ;;
	fail) printf '        <testcase name="%s" classname="%s" time="0.01">\n            <failure message="boom" type="test failure with exit code 101">boom</failure>\n        </testcase>\n' "$2" "$1" ;;
	timeout) printf '        <testcase name="%s" classname="%s" time="9.0">\n            <failure type="test timeout"/>\n        </testcase>\n' "$2" "$1" ;;
	flaky) printf '        <testcase name="%s" classname="%s" time="3.0">\n            <flakyFailure message="slow" type="test failure with exit code 101">slow</flakyFailure>\n        </testcase>\n' "$2" "$1" ;;
	skip) printf '        <testcase name="%s" classname="%s" time="0.0">\n            <skipped message="ignored"/>\n        </testcase>\n' "$2" "$1" ;;
	esac
}

junit() { # $1 = out file; then triples: binary name outcome ...
	out=$1
	shift
	{
		echo '<?xml version="1.0" encoding="UTF-8"?>'
		echo '<testsuites name="nextest-run">'
		echo '    <testsuite name="all">'
		while [ "$#" -ge 3 ]; do
			case_xml "$1" "$2" "$3"
			shift 3
		done
		echo '    </testsuite>'
		echo '</testsuites>'
	} >"$out"
}

LIST="$sandbox/list.txt"
cat >"$LIST" <<'LIST_EOF'
# a comment, then two entries
relate-executor a::b_panics  # pins a check
relate-executor c::d_panics  # pins another check
LIST_EOF

run() { # $1 = junit file; rest = extra args; captures into $sandbox/out
	run_junit=$1
	shift
	tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$run_junit" --expected "$LIST" "$@"
}

# The matching run passes and names what it confirmed.
junit "$sandbox/ok.xml" relate t1 pass relate-executor a::b_panics fail relate-executor c::d_panics fail
run "$sandbox/ok.xml"
[ "$tap_status" -eq 0 ] && grep -q 'expected failures, confirmed: 2' "$sandbox/out"
tap_check "a run failing exactly the listed tests passes" $?

# A pass on a retry is reported, never red.
junit "$sandbox/flaky.xml" relate t1 flaky relate-executor a::b_panics fail relate-executor c::d_panics fail
run "$sandbox/flaky.xml"
[ "$tap_status" -eq 0 ] && grep -q '^flaky .*: 1' "$sandbox/out" && grep -q '^  relate t1$' "$sandbox/out"
tap_check "a test that passes only on a retry is reported and does not fail the lane" $?

# An unlisted failure is red and named.
junit "$sandbox/unlisted.xml" relate t1 fail relate-executor a::b_panics fail relate-executor c::d_panics fail
run "$sandbox/unlisted.xml"
[ "$tap_status" -eq 1 ] && grep -q '^UNEXPECTED failures (not on the list): 1' "$sandbox/out" && grep -q '^  relate t1$' "$sandbox/out"
tap_check "a failing test that is not on the list fails the lane and is named" $?

# A listed test that now passes is stale (the list only shrinks).
junit "$sandbox/passes.xml" relate-executor a::b_panics pass relate-executor c::d_panics fail
run "$sandbox/passes.xml"
[ "$tap_status" -eq 1 ] && grep -q '^STALE entries.*: 1' "$sandbox/out" && grep -q '^  relate-executor a::b_panics$' "$sandbox/out"
tap_check "a listed test that passes fails the lane and is named" $?

# A listed test that is absent or skipped is stale too.
junit "$sandbox/absent.xml" relate t1 pass relate-executor a::b_panics fail
run "$sandbox/absent.xml"
[ "$tap_status" -eq 1 ] && grep -q '^  relate-executor c::d_panics$' "$sandbox/out"
tap_check "a listed test absent from the run fails the lane" $?
junit "$sandbox/skipped.xml" relate-executor a::b_panics fail relate-executor c::d_panics skip
run "$sandbox/skipped.xml"
[ "$tap_status" -eq 1 ] && grep -q '^STALE entries.*: 1' "$sandbox/out"
tap_check "a listed test that is skipped fails the lane" $?

# A timeout is a hang: red, listed or not.
junit "$sandbox/hang.xml" relate-executor a::b_panics fail relate-executor c::d_panics fail relate t9 timeout
run "$sandbox/hang.xml"
[ "$tap_status" -eq 1 ] && grep -q '^TIMEOUTS.*: 1' "$sandbox/out" && grep -q '^  relate t9$' "$sandbox/out"
tap_check "a timed-out test fails the lane and is named" $?
junit "$sandbox/hang-listed.xml" relate-executor a::b_panics timeout relate-executor c::d_panics fail
run "$sandbox/hang-listed.xml"
[ "$tap_status" -eq 1 ] && grep -q '^TIMEOUTS.*: 1' "$sandbox/out"
tap_check "a listed test that times out still fails the lane" $?

# An empty or truncated run never reads as clean.
junit "$sandbox/empty.xml"
run "$sandbox/empty.xml"
[ "$tap_status" -eq 1 ] && grep -q '^PROBLEM: the run holds no tests' "$sandbox/out"
tap_check "an empty run fails the lane" $?
run "$sandbox/ok.xml" --min-tests 4
[ "$tap_status" -eq 1 ] && grep -q '^PROBLEM: .*fewer than --min-tests 4' "$sandbox/out"
tap_check "a run under --min-tests fails the lane" $?

# Bad inputs exit 2, never 0 or 1.
printf 'relate-executor a::b_panics\n' >"$sandbox/noreason.txt"
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/ok.xml" --expected "$sandbox/noreason.txt"
[ "$tap_status" -eq 2 ] && grep -q 'no `# reason`' "$sandbox/err"
tap_check "a list entry without a reason is a bad input" $?
printf 'relate-executor a::b_panics  # r\nrelate-executor a::b_panics  # r\n' >"$sandbox/dup.txt"
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/ok.xml" --expected "$sandbox/dup.txt"
[ "$tap_status" -eq 2 ] && grep -q 'duplicate entry' "$sandbox/err"
tap_check "a duplicate list entry is a bad input" $?
printf 'not xml' >"$sandbox/bad.xml"
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/bad.xml" --expected "$LIST"
[ "$tap_status" -eq 2 ]
tap_check "a junit file that is not XML is a bad input" $?
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/missing.xml" --expected "$LIST"
[ "$tap_status" -eq 2 ]
tap_check "a missing junit file is a bad input" $?

# Determinism: the same outcomes in another order print identical bytes.
junit "$sandbox/order-a.xml" relate t1 fail relate t2 fail relate-executor a::b_panics fail relate-executor c::d_panics fail relate t3 pass
junit "$sandbox/order-b.xml" relate t3 pass relate-executor c::d_panics fail relate t2 fail relate-executor a::b_panics fail relate t1 fail
run "$sandbox/order-a.xml"
cp "$sandbox/out" "$sandbox/out-a"
run "$sandbox/order-b.xml"
cmp -s "$sandbox/out-a" "$sandbox/out"
tap_check "the report is byte-identical whatever order the run reported in" $?

# The committed list parses (every entry has a reason, no duplicates).
junit "$sandbox/any.xml" relate t1 pass
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/any.xml" --expected "$ROOT/scripts/unchecked-invariants-expected-failures.txt"
[ "$tap_status" -ne 2 ]
tap_check "the committed expected-failures list parses" $?

printf '\377\376bad' >"$sandbox/latin.xml"
tap_run_capture "$sandbox/out" "$sandbox/err" -- "$PYTHON" "$CMP" --junit "$sandbox/latin.xml" --expected "$LIST"
[ "$tap_status" -eq 2 ]
tap_check "a junit file that is not UTF-8 is a bad input, not a traceback" $?

tap_done
