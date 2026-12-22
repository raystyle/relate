#!/usr/bin/env bash
# One-shot green run of the HTTP managed-transaction lane (REL8-3451):
# assumes `make docker` already built the product image. Two halves,
# one run log under runs/:
#
#   1. the deterministic scenarios (clojure -M:http-tx): begin/run/commit,
#      rollback, the concurrent-lease 404/42000 case and the idle-expiry
#      42N90 case, against a DB node started with a 2 s idle timeout;
#   2. the set + register workload with every write as a begin/commit
#      pair (--http-tx) under the kill -9 / restart cycle, on a DB node
#      at the product's default idle timeout.
#
# The control runs use --no-deps: without it compose re-evaluates the db
# dependency without the env override and recreates the DB node at the
# default idle timeout, silently defeating the scenarios' 2 s setting.
#
# Exit status is the first failing half's: 0 = every check passed.
set -euo pipefail
cd "$(dirname "$0")"

TIME_LIMIT="${TIME_LIMIT:-70}"
CONCURRENCY="${CONCURRENCY:-5}"
NEMESIS_INTERVAL="${NEMESIS_INTERVAL:-5}"
IDLE_SECS="${IDLE_SECS:-2}"
RUN_LOG="runs/http-tx-$(date -u +%Y%m%dT%H%M%SZ).log"

# Lane isolation (docker-compose.yml): a private compose project, DB
# container, control container and data volume, as run-http.sh.
JEPSEN_SUFFIX="${JEPSEN_SUFFIX:-http-tx-lane}"
. ./lib/isolation.sh

docker compose build control
mkdir -p runs
set -o pipefail

{
  echo "== scenarios (idle timeout ${IDLE_SECS}s)"
  RELATE_TX_IDLE_TIMEOUT_SECS="$IDLE_SECS" docker compose up -d --force-recreate db
  docker compose run --rm --no-deps control \
      clojure -M:http-tx "http://db:7474" jepsen jepsen "$IDLE_SECS"

  echo "== set + register workload over the tx routes (kill -9 cycle)"
  RELATE_TX_IDLE_TIMEOUT_SECS=60 docker compose up -d --force-recreate db
  docker compose run --rm --no-deps control \
      clojure -M:run test \
      --surface http --http-tx \
      --db-container "$DB_CONTAINER" \
      --data-volume "$DATA_VOLUME" \
      --concurrency "$CONCURRENCY" \
      --time-limit "$TIME_LIMIT" \
      --nemesis-interval "$NEMESIS_INTERVAL"
} 2>&1 | tee "$RUN_LOG"

docker compose down
echo "run log: $RUN_LOG"
