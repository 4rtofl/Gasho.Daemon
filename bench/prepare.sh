#!/bin/sh
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0
#
# Builds the five implementations to measure (bench/README.md), in worktrees of their own with empty caches.
#   sh bench/prepare.sh --zig <commit> --blood <commit> [--rust b67e8f3f] --out <dir> [--only rust-s,…]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
real=${BENCH_REAL_HOME:-$HOME}
bus=${BENCH_BUS_RUNTIME:-${XDG_RUNTIME_DIR:-/run/user/$(id -u)}}
tmp=$(mktemp -d /tmp/gbp-XXXXXX)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/config" "$tmp/data" "$tmp/cache" "$tmp/state" "$tmp/tmp"
node=$(command -v node)
env -i PATH="$(dirname "$node"):/usr/local/bin:/usr/bin:/bin" HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" \
    XDG_DATA_HOME="$tmp/data" XDG_CACHE_HOME="$tmp/cache" XDG_STATE_HOME="$tmp/state" TMPDIR="$tmp/tmp" LANG=C.UTF-8 \
    BENCH_REAL_HOME="$real" BENCH_BUS_RUNTIME="$bus" ${BENCH_CACHE_ROOT:+BENCH_CACHE_ROOT="$BENCH_CACHE_ROOT"} \
    ${BENCH_JOBS:+BENCH_JOBS="$BENCH_JOBS"} ${BENCH_MEMORY_MAX:+BENCH_MEMORY_MAX="$BENCH_MEMORY_MAX"} "$node" "$here/prepare.ts" "$@"
