#!/bin/sh
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0
#
# Builds the three programs of the Blood version. See README.md.
#   sh build.sh [dev|release]    into out/<profile>/
set -eu
cd "$(dirname "$0")"
profile=${1:-release}
case $profile in
dev | release) ;;
*)
    echo "usage: sh build.sh [dev|release]" >&2
    exit 2
    ;;
esac
BLOOD=${BLOOD:-$HOME/.local/opt/blood-0.0.28/blood}
CARGO=${CARGO:-$HOME/.cargo/bin/cargo}
target=${CARGO_TARGET_DIR:-native/target}
jobs=${CARGO_BUILD_JOBS:-3}
# The glue over the crates that the Rust version relies on (TLS, regular expressions, character sets).
CARGO_TARGET_DIR="$target" "$CARGO" build --release --offline --locked -j "$jobs" --manifest-path native/Cargo.toml
sh gen-mock.sh
mkdir -p vendor/lib "out/$profile"
cp "$target/release/libgasho_blood_native.a" vendor/lib/
export BLOOD_CPU=${BLOOD_CPU:-x86-64-v3}
[ "$(uname -m)" = x86_64 ] || unset BLOOD_CPU
for p in gasho.daemon.main:gasho-daemon gasho.terminalhost.main:gasho-terminal-host gasho.pluginhost.main:gasho-plugin-host; do
    "$BLOOD" build "${p%%:*}" "--$profile" --offline -o "out/$profile/${p##*:}"
done
