#!/usr/bin/env bash
# Source this file; `remediation GATE RULE FIX [ESCALATE]` prints the block a
# failing gate ends with (stderr). Same shape as scripts/remediation.py.
remediation() {
  {
    echo
    echo "---- $1 failed ----"
    echo "Why it is a rule: $2"
    echo "How to fix: $3"
    if [ -n "${4:-}" ]; then echo "Escalate when: $4"; else echo "Escalation: none; fix the finding."; fi
    echo "All gates: docs/testing/verification-gates.md"
  } >&2
}
