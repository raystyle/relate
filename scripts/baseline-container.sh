#!/usr/bin/env bash
# The ADR-0070 container ceremony every image-built baseline lane shares:
# build the lane's binaries with Dockerfile.baseline, create the cgroup-capped
# container with the lane's bind mounts, follow the detached run's log, copy
# its report out and stamp the ADR-0071 environment class on it. The lane
# scripts (memory-shape-docker.sh, memory-controls-docker.sh)
# own only their names, their own flags and the
# binaries they measure.
#
# usage: baseline-container.sh --label <name> --bins "<bin>..." --cache-id <id>
#          --entrypoint <bin> --image <tag> --container <name> --out <path>
#          [--tmpfs <size>] [--path <flag>=<value>]... [--] <binary args...>
#
# --out is the host report path; the container writes /report/<its basename>.
# Every --path names one of the lane's path flags: a caller copy of that flag
# (either `--flag <value>` or `--flag=<value>`) is dropped from the binary
# args, the value is resolved against the repo root and bind-mounted, and the
# flag is re-appended with that absolute path. A bind mount keeps the path off
# the /tmp tmpfs, whose size counts against the cgroup memory limit.
#
# Env: BASELINE_CPUS (2), BASELINE_MEMORY (the container memory cap, 2g),
# BASELINE_CPU_PERIOD_US (10000), BASELINE_CPU_QUOTA_US (period x cpus),
# BASELINE_BUILD_IMAGE / BASELINE_RUN_IMAGE (pin defaults:
# scripts/baseline-env.sh, the one home, read via its --print-image mode),
# PYTHON (python3).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
usage="usage: baseline-container.sh --label <name> --bins \"<bin>...\" --cache-id <id> --entrypoint <bin> --image <tag> --container <name> --out <path> [--tmpfs <size>] [--path <flag>=<value>]... [--] <binary args...>"

label=""
bins=""
cache_id=""
entrypoint=""
image=""
container=""
host_out=""
tmpfs="1g"
paths=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --label) label="${2:?$usage}"; shift 2 ;;
    --bins) bins="${2:?$usage}"; shift 2 ;;
    --cache-id) cache_id="${2:?$usage}"; shift 2 ;;
    --entrypoint) entrypoint="${2:?$usage}"; shift 2 ;;
    --image) image="${2:?$usage}"; shift 2 ;;
    --container) container="${2:?$usage}"; shift 2 ;;
    --out) host_out="${2:?$usage}"; shift 2 ;;
    --tmpfs) tmpfs="${2:?$usage}"; shift 2 ;;
    --path) paths+=("${2:?$usage}"); shift 2 ;;
    --) shift; break ;;
    *)
      echo "baseline-container: unknown argument: $1" >&2
      echo "${usage}" >&2
      exit 1
      ;;
  esac
done
if [ -z "${label}" ] || [ -z "${bins}" ] || [ -z "${cache_id}" ] \
    || [ -z "${entrypoint}" ] || [ -z "${image}" ] \
    || [ -z "${container}" ] || [ -z "${host_out}" ]; then
  echo "${usage}" >&2
  exit 1
fi

abs_path() {
  case "$1" in
    /*) printf '%s\n' "$1" ;;
    *) printf '%s\n' "${ROOT}/$1" ;;
  esac
}

host_out="$(abs_path "${host_out}")"
report_in_container="/report/$(basename "${host_out}")"

# Every flag this script owns: --out always (the report is the ceremony's),
# plus the lane's declared path flags. Each is re-appended once below with the
# value this script resolved, so the container gets exactly one spelling.
owned=(--out)
mount_args=()
path_args=()
for path in ${paths[@]+"${paths[@]}"}; do
  case "${path}" in
    --*=*) flag="${path%%=*}"; value="${path#*=}" ;;
    *)
      echo "baseline-container: --path takes <flag>=<value>, got '${path}'" >&2
      exit 1
      ;;
  esac
  if [ -z "${value}" ]; then
    echo "baseline-container: --path ${flag} has no value" >&2
    exit 1
  fi
  owned+=("${flag}")
  value="$(abs_path "${value}")"
  mkdir -p "${value}"
  mount_args+=(-v "${value}:${value}")
  path_args+=("${flag}" "${value}")
done

# Drop every caller copy of an owned flag from the binary args: `--flag
# <value>` loses both tokens, `--flag=<value>` one. What remains is the lane's
# own arguments.
args=()
skip=0
for arg in "$@"; do
  if [ "${skip}" -eq 1 ]; then
    skip=0
    continue
  fi
  matched=0
  for flag in "${owned[@]}"; do
    if [ "${arg}" = "${flag}" ]; then
      skip=1
      matched=1
      break
    fi
    case "${arg}" in
      "${flag}"=*) matched=1; break ;;
    esac
  done
  if [ "${matched}" -eq 0 ]; then
    args+=("${arg}")
  fi
done

if ! command -v docker >/dev/null 2>&1; then
  echo "${label}: docker is required (ADR-0070). Set BASELINE_ENV=host for a non-gate debug run." >&2
  exit 1
fi

BASELINE_CPUS="${BASELINE_CPUS:-2}"
BASELINE_MEMORY="${BASELINE_MEMORY:-2g}"
BASELINE_CPU_PERIOD_US="${BASELINE_CPU_PERIOD_US:-10000}"
BASELINE_CPU_QUOTA_US="${BASELINE_CPU_QUOTA_US:-$((BASELINE_CPU_PERIOD_US * BASELINE_CPUS))}"
# The comparability policy has one home (scripts/lib/baseline-cpus.sh). It
# needs no docker, so an incomparable host is refused before the pin pull and
# the image build, and a failing probe refuses by name rather than skipping.
. "${ROOT}/scripts/lib/baseline-cpus.sh"
check_host_cpus "${label}" "${BASELINE_CPUS}" || exit 1
# The images' digest pins come from their one home, baseline-env.sh
# (REL8-2081): a floating default here re-resolved the tag on every pull,
# which is how the memory lanes drifted off the pinned class while the
# make-driven lanes stayed on it. Read the home only when the caller has
# not supplied the pair; a home that cannot be read is fatal, not a
# fallback.
if [ -z "${BASELINE_BUILD_IMAGE:-}" ]; then
  BASELINE_BUILD_IMAGE=$(bash "${ROOT}/scripts/baseline-env.sh" --print-image build)
fi
if [ -z "${BASELINE_RUN_IMAGE:-}" ]; then
  BASELINE_RUN_IMAGE=$(bash "${ROOT}/scripts/baseline-env.sh" --print-image run)
fi
export BASELINE_CPUS BASELINE_MEMORY BASELINE_CPU_PERIOD_US BASELINE_CPU_QUOTA_US
export BASELINE_BUILD_IMAGE BASELINE_RUN_IMAGE

# BuildKit resolves a missing base image into its build cache without leaving
# a tag behind, and the fingerprint stamp inspects both tags; ensure the pair
# first (the freeze workflow's own step, baseline-env.sh pull, with its
# retries).
if ! docker image inspect "${BASELINE_BUILD_IMAGE}" >/dev/null 2>&1 \
    || ! docker image inspect "${BASELINE_RUN_IMAGE}" >/dev/null 2>&1; then
  bash "${ROOT}/scripts/baseline-env.sh" pull
fi

echo "${label}  image ${image}  memory ${BASELINE_MEMORY}"
# The target-cache suffix follows the resolved build image's toolchain (the
# one place it is derived; Dockerfile.baseline has no default), so an env
# override pinning a different Rust moves the cache with it. A
# non-`rust:<version>-...` image keys the cache on its whole reference.
cache_toolchain() { # $1 = the build image reference
  case "$1" in
    rust:[0-9]*-*)
      local v="${1#rust:}"
      printf '%s\n' "${v%%-*}"
      ;;
    *) printf '%s\n' "$1" ;;
  esac
}
# The image knobs ride the exported BASELINE_BUILD_IMAGE /
# BASELINE_RUN_IMAGE (ADR-0070's env contract; the run image's default is
# in the Dockerfile, the build image has none — this is its one builder);
# the lane knobs are the three parameters Dockerfile.baseline is built for.
DOCKER_BUILDKIT=1 docker build \
    --build-arg BASELINE_TOOLCHAIN="$(cache_toolchain "${BASELINE_BUILD_IMAGE}")" \
    --build-arg BASELINE_BUILD_IMAGE="$BASELINE_BUILD_IMAGE" \
    --build-arg BASELINE_RUN_IMAGE="$BASELINE_RUN_IMAGE" \
    --build-arg LANE_BINS="$bins" \
    --build-arg LANE_CACHE_ID="$cache_id" \
    --build-arg LANE_ENTRYPOINT="$entrypoint" \
  -f "${ROOT}/Dockerfile.baseline" \
  -t "${image}" \
  "${ROOT}"

# `docker run` attaches to the container's streams and drops the tail when
# the process exits. Start detached and follow the log driver instead.
# EXIT always removes the container, including a failed `docker start`.
# INT/TERM only kill so the log follow can finish and the report can be copied.
cleanup() {
  docker rm -f "${container}" >/dev/null 2>&1 || true
}
stop_run() {
  docker kill "${container}" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap stop_run INT TERM

docker rm -f "${container}" >/dev/null 2>&1 || true
docker create \
  --name "${container}" \
  --cpu-period="${BASELINE_CPU_PERIOD_US}" \
  --cpu-quota="${BASELINE_CPU_QUOTA_US}" \
  --memory="${BASELINE_MEMORY}" \
  --memory-swap="${BASELINE_MEMORY}" \
  --tmpfs "/tmp:exec,rw,size=${tmpfs}" \
  ${mount_args[@]+"${mount_args[@]}"} \
  "${image}" \
  ${args[@]+"${args[@]}"} \
  ${path_args[@]+"${path_args[@]}"} \
  --out "${report_in_container}" >/dev/null
docker start "${container}" >/dev/null
set +e
docker logs -f "${container}"
status="$(docker wait "${container}")"
set -e

mkdir -p "$(dirname "${host_out}")"
if docker cp "${container}:${report_in_container}" "${host_out}" >/dev/null 2>&1; then
  "${PYTHON:-python3}" "${ROOT}/scripts/baseline-fingerprint.py" stamp "${host_out}"
fi
docker rm -f "${container}" >/dev/null 2>&1 || true
exit "${status}"
