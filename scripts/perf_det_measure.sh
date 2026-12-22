#!/usr/bin/env bash
# Measure the exact work counts of one source tree (ADR-0992).
#
#   scripts/perf_det_measure.sh TREE OUT.json [DATA_DIR]
#
# Builds `perf-det` in TREE (its own target dir, so two trees never share
# artifacts), loads SF0.1 into a store once, then measures against the
# REUSED store: a freshly loaded store counts a few bytes differently from
# a reopened one, so the first run only builds the store and is discarded.
# One query worker, as the counts are exact only then. Every long step is
# timeboxed; a budget that fires is a red result, never a retry.
# Env: PERF_DET_BUILD_TIMEOUT (default 1500 s), PERF_DET_RUN_TIMEOUT (600 s).
set -euo pipefail

tree=${1:?usage: perf_det_measure.sh TREE OUT.json [DATA_DIR]}
out=${2:?usage: perf_det_measure.sh TREE OUT.json [DATA_DIR]}
data=${3:-}
tree=$(cd "$tree" && pwd)
out=$(mkdir -p "$(dirname "$out")" && cd "$(dirname "$out")" && pwd)/$(basename "$out")

export RELATE_QUERY_THREADS=1 DO_NOT_TRACK=1
export CARGO_TARGET_DIR="$tree/target-perf-det"
store="$tree/perf-det-store.rl"
data_args=()
[ -n "$data" ] && data_args=(--data "$data")

cd "$tree"
timeout "${PERF_DET_BUILD_TIMEOUT:-1500}" cargo build --release -p relate-query-latency --bin perf-det
bin="$CARGO_TARGET_DIR/release/perf-det"
# The store-building pass runs only when there is no store yet; a later
# call on the same tree (the variance loop) reuses it.
if [ ! -e "$store" ]; then
  timeout "${PERF_DET_RUN_TIMEOUT:-600}" "$bin" "${data_args[@]}" --store "$store" --out "$out.warm"
  rm -f "$out.warm"
fi
timeout "${PERF_DET_RUN_TIMEOUT:-600}" "$bin" "${data_args[@]}" --offline --store "$store" --out "$out"
