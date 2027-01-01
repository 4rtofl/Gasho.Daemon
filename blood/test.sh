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
# The shells must not get what the tests' own environment has.
export GASHO_TEST_LEAK=1
# One test reads the time zone.
TZ=Asia/Tokyo exec "$BLOOD" test "$@"
