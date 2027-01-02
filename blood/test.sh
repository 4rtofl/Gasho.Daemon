#!/bin/sh
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0
#
# Runs the tests of the Blood version. See README.md.
set -eu
cd "$(dirname "$0")"
BLOOD=${BLOOD:-$HOME/.local/opt/blood-0.0.28/blood}
CARGO=${CARGO:-$HOME/.cargo/bin/cargo}
target=${CARGO_TARGET_DIR:-native/target}
CARGO_TARGET_DIR="$target" "$CARGO" build --release --offline --locked -j "${CARGO_BUILD_JOBS:-3}" --manifest-path native/Cargo.toml
sh gen-mock.sh
mkdir -p vendor/lib
cp "$target/release/libgasho_blood_native.a" vendor/lib/
# The terminals' tests run real hosts.
mkdir -p out/test
[ "$(uname -m)" = x86_64 ] && export BLOOD_CPU=${BLOOD_CPU:-x86-64-v3}
"$BLOOD" build gasho.terminalhost.main --release --offline -o out/test/gasho-terminal-host
# The plugin host's tests run it (check, fd 3). Its hub part is GASHO_HUB_PROBE (and _2_1), named by what built it.
"$BLOOD" build gasho.pluginhost.main --release --offline -o out/test/gasho-plugin-host
# The relay's tests of the program run it (acp-relay).
"$BLOOD" build gasho.daemon.main --release --offline -o out/test/gasho-daemon
# The components the plugin tests run (wasm-host/probe and plugin-host/probe, built for wasm32-wasip3). GASHO_PROBES is
# a folder with daemon.wasm, daemon-2-0.wasm, daemon-2-1.wasm, hub.wasm and hub-2-1.wasm; each variable may also be set
# by itself. Without them those tests fail (they do not pass without having run).
if [ -n "${GASHO_PROBES:-}" ]; then
    export GASHO_WASM_PROBE="${GASHO_WASM_PROBE:-$GASHO_PROBES/daemon.wasm}"
    export GASHO_WASM_PROBE_2_0="${GASHO_WASM_PROBE_2_0:-$GASHO_PROBES/daemon-2-0.wasm}"
    export GASHO_WASM_PROBE_2_1="${GASHO_WASM_PROBE_2_1:-$GASHO_PROBES/daemon-2-1.wasm}"
    export GASHO_HUB_PROBE="${GASHO_HUB_PROBE:-$GASHO_PROBES/hub.wasm}"
    export GASHO_HUB_PROBE_2_1="${GASHO_HUB_PROBE_2_1:-$GASHO_PROBES/hub-2-1.wasm}"
fi
# The shells must not get what the tests' own environment has.
export GASHO_TEST_LEAK=1
# The tests get a home of their own, never the person's (what Gasho keeps, ~/.claude, the git config). Blood keeps its
# cache where it was.
export BLOOD_CACHE_DIR="${BLOOD_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/blood}"
home=$(mktemp -d /tmp/gasho-test-home.XXXXXX)
trap 'rm -rf "$home"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p -m 700 "$home/run"
status=0
# One test reads the time zone.
env HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" XDG_STATE_HOME="$home/.local/state" \
    XDG_CACHE_HOME="$home/.cache" XDG_RUNTIME_DIR="$home/run" TZ=Asia/Tokyo "$BLOOD" test "$@" || status=$?
exit $status
