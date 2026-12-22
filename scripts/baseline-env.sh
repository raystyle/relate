#!/usr/bin/env bash
# Compile (unconstrained) and run (2 vCPU / 2 GB) in-tree loadtest binaries
# for the ADR-0070 baseline environment; `pull` fetches its two images first.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# `docker` here is the host daemon. Under gosonic the script's own view of
# the repo is /workspace, and binding that path makes the daemon create an
# empty host directory, so the nested cargo build has no sources. GITHUB_WORKSPACE
# is the host checkout path when this runs in GitHub Actions.
DOCKER_ROOT="${ROOT}"
case "${GITHUB_WORKSPACE:-}" in
  /*) DOCKER_ROOT="${GITHUB_WORKSPACE}" ;;
esac
# Digest-pinned (2026-11-05, LABS-1039): a mutable tag re-resolves on every
# pull, and Debian re-pushed bookworm-slim between a baseline freeze and a
# PR compare the same morning - the ADR-0071 environment walk hard-fails on
# the drifted run_image digest, red-ing the query-latency lane on every PR.
# Pin both images so freeze and compare resolve identical bytes forever. The
# run image's dated tag beside its digest makes a stale pin visible on read;
# the digest is what docker enforces. A deliberate re-pin is an edit here
# plus a re-freeze; scripts/baseline-image-drift.sh checks Docker Hub for a
# moved tag on a daily cadence and files an issue (AGENTS.md).
BASELINE_BUILD_IMAGE="${BASELINE_BUILD_IMAGE:-rust:1.99-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c}"
BASELINE_RUN_IMAGE="${BASELINE_RUN_IMAGE:-debian:bookworm-20261123-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e}"
# This script is the ONE home of the pinned spelling: export both so the
# ceremony (baseline-container.sh) and the fingerprint stamp read the
# resolved values. The Makefile deliberately does not define or export
# the images — its unpinned tags used to defeat these pins on every
# make-driven lane.
export BASELINE_BUILD_IMAGE BASELINE_RUN_IMAGE
# This file is the home of every pinned container image, not only the baseline
# pair: the release workflow's fedora container (the RPM packaging job) is
# pinned here too, so the nightly drift check covers it with the pair. It is
# read through --print-image below, never sourced for it, so it is not
# exported with the pair.
# release.yml spells the same reference literally (a `container:` key cannot
# call a script); scripts/tests/test_baseline_image_pins.sh fails when the
# workflow's literal and this pin differ. The release rust containers use the
# build pin above, byte for byte.
RELEASE_FEDORA_IMAGE="${RELEASE_FEDORA_IMAGE:-fedora:43@sha256:f01112b9a1f1d0504ad962d9adfa401425033f8ab067e0a821904ebdde5b8ca5}"
# --print-image <build|run|fedora>: one resolved pin, named, for the readers that
# cannot source this file (the ceremony's fallback when it runs outside make,
# the drift check, the pins guard). Placed before the docker probe, so a read
# never needs docker; an unknown name is a loud refusal, not an empty line.
if [ "${1:-}" = "--print-image" ]; then
	case "${2:-}" in
		build) printf '%s\n' "${BASELINE_BUILD_IMAGE}" ;;
		run) printf '%s\n' "${BASELINE_RUN_IMAGE}" ;;
		fedora) printf '%s\n' "${RELEASE_FEDORA_IMAGE}" ;;
		*)
			printf 'baseline-env.sh: --print-image takes build|run|fedora (got %s)\n' "${2:-}" >&2
			exit 2
			;;
	esac
	exit 0
fi

usage="usage: baseline-env.sh pull | baseline-env.sh build|run <bin> [args...] | baseline-env.sh --print-image build|run|fedora"
MODE="${1:?$usage}"
shift
if [ "${MODE}" != pull ]; then
  BIN="${1:?$usage}"
  shift
fi

BASELINE_CPUS="${BASELINE_CPUS:-2}"
. "${ROOT}/scripts/lib/baseline-cpus.sh"
# Every suite, including memory-shape at its 32 MB default, stays in 2 GB.
BASELINE_MEMORY="${BASELINE_MEMORY:-2g}"
# CFS bandwidth on a 10 ms period instead of `--cpus=N` (which is the same
# quota on Docker's default 100 ms period). Same two CPUs of bandwidth, but a
# spent budget freezes the run for <= 10 ms instead of <= 100 ms (ADR-0070).
BASELINE_CPU_PERIOD_US="${BASELINE_CPU_PERIOD_US:-10000}"
BASELINE_CPU_QUOTA_US="${BASELINE_CPU_QUOTA_US:-$((BASELINE_CPU_PERIOD_US * BASELINE_CPUS))}"
VOLUME_NAME="${RELATE_BASELINE_VOLUME:-relate-baseline-work}"
# Word-split like Make's CARGO_PROFILE (default `--release`).
# shellcheck disable=SC2206
CARGO_PROFILE_ARGS=( ${CARGO_PROFILE:---release} )

if ! command -v docker >/dev/null 2>&1; then
  echo "baseline env: docker is required (ADR-0070). Install Docker or set BASELINE_ENV=host for a non-gate debug run." >&2
  exit 1
fi

# Docker Hub times out now and then, so each pull is tried three times, 15
# then 30 seconds apart, before failing.
if [ "${MODE}" = pull ]; then
  for image in "${BASELINE_BUILD_IMAGE}" "${BASELINE_RUN_IMAGE}"; do
    for attempt in 1 2 3; do
      docker pull "${image}" && break
      if [ "${attempt}" = 3 ]; then exit 1; fi
      sleep $((attempt * 15))
    done
  done
  exit 0
fi

# A run on a host that cannot give comparable numbers is refused before the
# mount preparation below (which may stage the whole repo into a volume).
if [ "${MODE}" = run ]; then
  check_host_cpus "baseline env" "${BASELINE_CPUS}" || exit 1
fi

uid="$(id -u)"
gid="$(id -g)"

# `docker run` attaches to the container's streams and can drop the tail of a
# fast-exiting container. Start detached and replay the log driver instead, so
# the loadtest summary always reaches the terminal.
docker_stream() {
  local cid status
  cid="$(docker create "$@")"
  docker start "${cid}" >/dev/null
  docker logs -f "${cid}"
  status="$(docker wait "${cid}")"
  docker rm -f "${cid}" >/dev/null
  return "${status}"
}

can_bind_mount() {
  docker run --rm -v "$1:/mnt-test:ro" "${BASELINE_RUN_IMAGE}" true >/dev/null 2>&1
}

# Prefer a repo bind-mount (CI, native Linux Docker, Docker Desktop with the
# project in File Sharing). Otherwise stream sources into a named volume —
# Docker Desktop file-sharing does not include /workspaces on some agents.
MOUNT_ARGS=()
USER_ARGS=()
WORK_IS_VOLUME=0

if can_bind_mount "${DOCKER_ROOT}"; then
  MOUNT_ARGS=(-v "${DOCKER_ROOT}:/work")
  USER_ARGS=(--user "${uid}:${gid}")
else
  docker volume create "${VOLUME_NAME}" >/dev/null
  # Wipe the staged sources before extracting: tar only adds and overwrites,
  # so a file deleted or renamed upstream would linger and break the build
  # (e.g. a stale `redo.rs` beside a newer `redo/mod.rs`). `target` survives
  # as the cargo cache. `node_modules` is rewritten by cookbook-wasm and
  # npm-smoke while this snapshot is packed, and tar exits when a file
  # changes under it.
  tar -C "${ROOT}" --exclude target --exclude .git --exclude node_modules -cf - . \
    | docker run --rm -i \
      -v "${VOLUME_NAME}:/work" \
      -w /work \
      "${BASELINE_RUN_IMAGE}" \
      sh -c 'find /work -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} + && tar -xf -'
  MOUNT_ARGS=(-v "${VOLUME_NAME}:/work")
  WORK_IS_VOLUME=1
fi

# The report path the wrapped binary was told to write (`--out <path>` or
# `--out=<path>`; the loadtest binaries and the query-latency suite share
# the flag), copied out of the volume after the run.
report_path() {
  local prev="" arg
  for arg in "$@"; do
    case "${arg}" in
      --out=*)
        printf '%s\n' "${arg#--out=}"
        return
        ;;
    esac
    if [ "${prev}" = "--out" ]; then
      printf '%s\n' "${arg}"
      return
    fi
    prev="${arg}"
  done
}

copy_report_out() {
  local rel="$1" cid
  if [ "${WORK_IS_VOLUME}" -eq 0 ] || [ -z "${rel}" ]; then
    return
  fi
  mkdir -p "${ROOT}/$(dirname "${rel}")"
  cid="$(docker create "${MOUNT_ARGS[@]}" -w /work "${BASELINE_RUN_IMAGE}" true)"
  docker cp "${cid}:/work/${rel}" "${ROOT}/${rel}"
  docker rm -f "${cid}" >/dev/null
}

case "$MODE" in
  build)
    # The in-container CARGO_HOME lives at the repo root, NOT under
    # target/: Swatinem/rust-cache's post-job cleanup walks target/ and
    # died with ENOENT opendir errors on the root-owned registry tree
    # (broken tests/target symlinks in registry sources), and the
    # registry would bloat the cache archive. (Comments live ABOVE the
    # call: a `#` line inside the \-continuation ends the command early.)
    docker_stream \
      "${USER_ARGS[@]}" \
      -e HOME=/tmp \
      -e CARGO_HOME=/work/.cargo-docker \
      "${MOUNT_ARGS[@]}" \
      -w /work \
      "${BASELINE_BUILD_IMAGE}" \
      cargo build "${CARGO_PROFILE_ARGS[@]}" -p "${PACKAGE:-relate-datasets}" --bin "${BIN}"
    ;;
  run)
    docker_stream \
      --cpu-period="${BASELINE_CPU_PERIOD_US}" \
      --cpu-quota="${BASELINE_CPU_QUOTA_US}" \
      --memory="${BASELINE_MEMORY}" \
      --memory-swap="${BASELINE_MEMORY}" \
      "${USER_ARGS[@]}" \
      --tmpfs /tmp:exec,rw,size=1g \
      "${MOUNT_ARGS[@]}" \
      -w /work \
      "${BASELINE_RUN_IMAGE}" \
      "./target/release/${BIN}" "$@"
    rel="$(report_path "$@")"
    copy_report_out "${rel}"
    if [ -n "${rel}" ] && [ -f "${ROOT}/${rel}" ]; then
      "${PYTHON:-python3}" "${ROOT}/scripts/baseline-fingerprint.py" stamp "${ROOT}/${rel}"
    fi
    ;;
  *)
    echo "$usage" >&2
    exit 1
    ;;
esac
