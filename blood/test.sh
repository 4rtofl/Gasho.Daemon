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
# One test reads the time zone.
TZ=Asia/Tokyo exec "$BLOOD" test "$@"
