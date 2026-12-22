#!/bin/sh
# scripts/stage-timing.sh: it appends "<label>: <N>s" to the record, runs the
# command it wraps with its arguments intact, keeps its exit status (a
# failing command still leaves its line), and refuses a call with too few
# arguments. Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
. "$ROOT/scripts/tests/lib/tap.sh"
tap_sandbox stage-timing-test

script="$ROOT/scripts/stage-timing.sh"
record="$sandbox/record.txt"

bash "$script" "$record" quick true
tap_check 'a passing command exits 0' $?
grep -Eq '^quick: [0-9]+s$' "$record"
tap_check 'its record line is "<label>: <N>s"' $?

bash "$script" "$record" broken sh -c 'exit 7'
status=$?
assert_same 'a failing command keeps its exit status' "$status" 7
grep -Eq '^broken: [0-9]+s$' "$record"
tap_check 'a failing command still leaves its record line' $?

bash "$script" "$record" args sh -c 'test "$1" = "two words"' sh 'two words'
tap_check 'arguments reach the command unsplit' $?

assert_same 'the record has one line per command' "$(wc -l < "$record" | tr -d ' ')" 3

bash "$script" "$record" only-two 2>/dev/null
assert_same 'too few arguments exit 2' $? 2

tap_done
