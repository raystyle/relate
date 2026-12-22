#!/usr/bin/env bash
# Workspace clippy with every non-Vortex feature on (ADR-0963). A script, not
# a stage command line, because the feature list is a command substitution
# and the stage runner does no shell expansion. Run as `bash` from the
# workspace root.
set -euo pipefail

features="$(python3 scripts/non_vortex_features.py)"
rc=0
cargo clippy --workspace --all-targets --exclude relate-python \
    --features "$features" -- -D warnings || rc=$?
if [ "$rc" -ne 0 ]; then
    {
        echo
        echo "---- lint (all features) failed ----"
        echo "Why it is a rule: ADR-0963: code behind a non-default feature is linted too; the default run never compiles it."
        echo "How to fix: fix the lint at the file named above (build it locally with this script: bash scripts/clippy-all-features.sh); do not allow the lint or gate the code out."
        echo "Escalate when: a lint that cannot be fixed is escalated to the human driver; never add an allow to pass."
        echo "All gates: docs/testing/verification-gates.md"
    } >&2
fi
exit "$rc"
