#!/bin/sh
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0
#
# Builds the shim, the components of the tests and tests/host.c, and runs it. CARGO_TARGET_DIR is used when set.
set -eu
shim=$(cd "$(dirname "$0")/.." && pwd)
repo=$(dirname "$shim")
target=${CARGO_TARGET_DIR:-$shim/target}
cargo=${CARGO:-$HOME/.cargo/bin/cargo}
probe() { "$cargo" build --release -j3 --target wasm32-wasip3 --target-dir "$target/shim-test/$1" --manifest-path "$2" $3; }
probe daemon "$repo/wasm-host/probe/Cargo.toml" ""
probe daemon-2-1 "$repo/wasm-host/probe/Cargo.toml" "--features api-2-1"
probe hub "$repo/plugin-host/probe/Cargo.toml" ""
probe guest "$shim/tests/guest/Cargo.toml" ""
# "wat": the components written as text.
"$cargo" build --release -j3 --features wat --target-dir "$target/shim-wat" --manifest-path "$shim/Cargo.toml"
cc -std=gnu11 -O1 -Wall -Wextra -Wno-unused-result -I "$shim/include" "$shim/tests/host.c" \
    "$target/shim-wat/release/libgasho_wasm_shim.a" -lm -ldl -lpthread -o "$target/shim-wat/host"
w=wasm32-wasip3/release
exec "$target/shim-wat/host" \
    "$target/shim-test/daemon/$w/gasho_wasm_probe.wasm" \
    "$target/shim-test/daemon-2-1/$w/gasho_wasm_probe.wasm" \
    "$target/shim-test/hub/$w/gasho_hub_probe.wasm" \
    "$target/shim-test/guest/$w/gasho_shim_guest.wasm"
