#!/bin/sh

# SPDX-FileCopyrightText: 2027 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Builds the tests' components of the plugins of plugin API 2, for wasm32-wasip3, and says where they are: a daemon part
# (wasm-host/probe), which the tests of wasm_plugins.rs and of gasho-plugin-host run (GASHO_WASM_PROBE; built once more
# against the WIT of plugin API 2.0 and of 2.1, as the plugins released for them are: GASHO_WASM_PROBE_2_0 and _2_1),
# and a hub part (plugin-host/probe), which gasho-plugin-host's run, and wasm_plugins.rs's with gasho-plugin-host
# (GASHO_HUB_PROBE, and GASHO_HUB_PROBE_2_1). The tests fail without them in CI.
#
#   sh scripts/probes.sh >>"$GITHUB_ENV"            for the steps after it (.github/workflows/ci.yml)
#   sh scripts/probes.sh cargo test --workspace     for that command alone (.github/chusai.json: Chusai runs each of its
#                                                   commands in a shell of its own)
set -eu
cd "$(dirname "$0")/.."

# What cargo prints is not to be taken for a place.
{
  cargo build --release --locked --target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml
  cargo build --release --locked --target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml --features api-2-0 --target-dir wasm-host/probe/target/api-2-0
  cargo build --release --locked --target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml --features api-2-1 --target-dir wasm-host/probe/target/api-2-1
  cargo build --release --locked --target wasm32-wasip3 --manifest-path plugin-host/probe/Cargo.toml
  cargo build --release --locked --target wasm32-wasip3 --manifest-path plugin-host/probe/Cargo.toml --features api-2-1 --target-dir plugin-host/probe/target/api-2-1
} >&2

# On Windows (Git Bash), as its programs take a path.
here=$(pwd -W 2>/dev/null || pwd)
export GASHO_WASM_PROBE="$here/wasm-host/probe/target/wasm32-wasip3/release/gasho_wasm_probe.wasm"
export GASHO_WASM_PROBE_2_0="$here/wasm-host/probe/target/api-2-0/wasm32-wasip3/release/gasho_wasm_probe.wasm"
export GASHO_WASM_PROBE_2_1="$here/wasm-host/probe/target/api-2-1/wasm32-wasip3/release/gasho_wasm_probe.wasm"
export GASHO_HUB_PROBE="$here/plugin-host/probe/target/wasm32-wasip3/release/gasho_hub_probe.wasm"
export GASHO_HUB_PROBE_2_1="$here/plugin-host/probe/target/api-2-1/wasm32-wasip3/release/gasho_hub_probe.wasm"

[ $# -eq 0 ] || exec "$@"
printf '%s\n' \
  "GASHO_WASM_PROBE=$GASHO_WASM_PROBE" \
  "GASHO_WASM_PROBE_2_0=$GASHO_WASM_PROBE_2_0" \
  "GASHO_WASM_PROBE_2_1=$GASHO_WASM_PROBE_2_1" \
  "GASHO_HUB_PROBE=$GASHO_HUB_PROBE" \
  "GASHO_HUB_PROBE_2_1=$GASHO_HUB_PROBE_2_1"
