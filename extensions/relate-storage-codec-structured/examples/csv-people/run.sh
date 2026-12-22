#!/usr/bin/env bash
# shellcheck source-path=SCRIPTDIR source=../example.sh
source "$(dirname "$0")/../example.sh"

run_statements
show_diff
