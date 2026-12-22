#!/usr/bin/env bash
# Sourced by every examples/<name>/run.sh: builds relate and the codec,
# installs the codec into a throwaway XDG_CONFIG_HOME, and copies the
# example folder into a throwaway git repository. RELATE_KEEP=1 keeps it.

set -euo pipefail

example_dir=$(cd "$(dirname "${BASH_SOURCE[1]}")" && pwd)
codec_dir=$(cd "$example_dir/../.." && pwd)
repo=$(cd "$codec_dir/../.." && pwd)
target=${CARGO_TARGET_DIR:-$repo/target}

(cd "$repo" && cargo build --quiet -p relate-cli -p relate-storage-codec-structured)
relate_bin=$target/debug/relate

work=$(mktemp -d)
if [[ ${RELATE_KEEP:-0} == 1 ]]; then
  echo "keeping $work"
else
  trap 'rm -rf "$work"' EXIT
fi
export XDG_CONFIG_HOME=$work/xdg RELATE_TELEMETRY=off

mkdir -p "$work/package"
cp "$codec_dir/package/extension.json" "$target/debug/storage-codec-structured" "$work/package/"
"$relate_bin" extension install storage-codec-structured --from "$work/package" >/dev/null

store=$work/store
mkdir -p "$store"
cp -R "$example_dir/." "$store/"
rm "$store/run.sh" "$store/statements.txt"
git -C "$store" init --quiet
git -C "$store" add -A
git -C "$store" -c user.name=example -c user.email=example@localhost commit --quiet -m example

relate() {
  printf '\n$ relate %s\n' "$*"
  "$relate_bin" -d "$store" --mode table "$@"
}

# Runs the example's statements.txt in order: statements split by a blank
# line, each one's leading `--` lines the flags it runs with.
run_statements() {
  local line statement="" parts
  local -a flags=()
  while IFS= read -r line || [[ -n $line ]]; do
    if [[ -n $line && -z $statement && $line == --* ]]; then
      read -r -a parts <<<"$line"
      flags+=("${parts[@]}")
    elif [[ -n $line ]]; then
      statement+="${statement:+$'\n'}$line"
    elif [[ -n $statement ]]; then
      relate ${flags[@]+"${flags[@]}"} "$statement"
      statement=""
      flags=()
    fi
  done <"$example_dir/statements.txt"
  if [[ -n $statement ]]; then
    relate ${flags[@]+"${flags[@]}"} "$statement"
  fi
}

show_diff() {
  printf '\n$ git diff\n'
  git -C "$store" --no-pager diff
  if git -C "$store" diff --quiet; then
    echo "the write changed no file" >&2
    exit 1
  fi
}
