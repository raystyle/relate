#!/bin/sh
# The stale-base canary (ADR-0960): a head that is behind its base branch and
# changed no API of its own must pass.
#
# Builds a throwaway repository: a crate with one public function, a feature
# branch forked from it with an unrelated change, then main moves on and
# ADDS a public function. The gate compares against the merge base, so the
# head passes; a gate that baselined the base tip would report the added
# function as removed from the head and fail.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
git init -q -b main .
git config user.email canary@example.invalid
git config user.name canary
mkdir -p crates/stale/src
printf '[workspace]\nmembers = ["crates/stale"]\nresolver = "2"\n' >Cargo.toml
printf '[package]\nname = "stale-canary"\nversion = "1.0.0"\nedition = "2021"\n' >crates/stale/Cargo.toml
printf 'pub fn kept() {}\n' >crates/stale/src/lib.rs
git add . && git commit -qm base
git checkout -q -b feature
printf '// private note\npub fn kept() {}\n' >crates/stale/src/lib.rs
git commit -qam "head: no API change"
git checkout -q main
printf 'pub fn kept() {}\npub fn added_on_main() {}\n' >crates/stale/src/lib.rs
git commit -qam "main adds a function"
git checkout -q feature
# `origin/main` is the base ref the CI job passes; point it at local main.
git update-ref refs/remotes/origin/main main
# The head changed a crate's file, so the crate is compared, against the fork.
bash "$root/scripts/check-api-stability.sh" origin/main
echo "check-semver-stale-base: an out-of-date head with no API change passes"
