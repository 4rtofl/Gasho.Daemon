#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Builds the Rust gasho-daemon with each of the small mistakes here (*.patch) in a copy of the sources, and checks that
# the scenario named in expected.tsv fails all 3 times (and so the check as a whole fails). Run from anywhere, after `npm ci`.
#   conformance/mutants/run.sh [name …]
# CONFORMANCE_MOCK_BIN: the Rust gasho-daemon without mistakes (the mock agents).
# MUTANT_TARGET: where cargo builds (default ~/repos/Gasho.Daemon-worktrees/exp-target/mutants).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
target=${MUTANT_TARGET:-$HOME/repos/Gasho.Daemon-worktrees/exp-target/mutants}
: "${CONFORMANCE_MOCK_BIN:=$HOME/repos/Gasho.Daemon-worktrees/exp-target/conf/gasho-daemon}"
export CONFORMANCE_MOCK_BIN
export PATH="$HOME/.cargo/bin:$PATH"
src=$(mktemp -d "${TMPDIR:-/tmp}/conformance-mutant-XXXXXX")
trap 'rm -rf "$src"' EXIT
git -C "$repo" archive HEAD | tar -x -C "$src"

names=("$@")
[ ${#names[@]} -gt 0 ] || mapfile -t names < <(cut -f1 "$here/expected.tsv")
limit=()
command -v systemd-run >/dev/null && limit=(systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 --)

failed=0
for name in "${names[@]}"; do
  scenario=$(awk -F'\t' -v n="$name" '$1 == n { print $2 }' "$here/expected.tsv")
  (cd "$src" && git apply "$here/$name.patch")
  if ! (cd "$src" && CARGO_TARGET_DIR="$target" "${limit[@]}" cargo build -q --profile conf -j3 \
    --config 'profile.conf.inherits="release"' --config 'profile.conf.lto=false' --config 'profile.conf.codegen-units=16' \
    -p gasho-daemon -p gasho-terminal-host -p gasho-plugin-host); then
    echo "$name: does not build"
    failed=1
  elif rm -f "$repo/conformance/.out/mutant-$name.json"; CONFORMANCE_BIN_DIR="$target/conf" node "$repo/conformance/run.ts" check --only "$scenario" --out "$repo/conformance/.out/mutant-$name.json" >/dev/null; then
    echo "$name: NOT caught by $scenario"
    failed=1
  elif [ ! -s "$repo/conformance/.out/mutant-$name.json" ]; then
    # It ended without results (no such scenario, a broken harness): that is not a catch.
    echo "$name: the check of $scenario did not run"
    failed=1
  else
    echo "$name: caught by $scenario (failed all 3 times: $(node -p 'require(process.argv[1]).failed.join(" ")' "$repo/conformance/.out/mutant-$name.json"))"
  fi
  (cd "$src" && git apply -R "$here/$name.patch")
done
exit $failed
