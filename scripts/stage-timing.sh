#!/usr/bin/env bash
# Run one command and append "<label>: <seconds>s" to the stage's timing
# record, keeping the command's exit status. Wraps the single-line commands
# of a Sonic stage (REL8-3916), so the stage lists each command once and the
# job prints the record afterwards (the stage's own output is not shown on a
# passing run).
#
#   scripts/stage-timing.sh <record-file> <label> <command> [args...]
set -uo pipefail

if [[ $# -lt 3 ]]; then
  echo "usage: stage-timing.sh <record-file> <label> <command> [args...]" >&2
  exit 2
fi
record="$1"
label="$2"
shift 2

start="$(date +%s)"
"$@"
status=$?
echo "${label}: $(( $(date +%s) - start ))s" >> "$record"
exit "$status"
