#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Makes protocol/schema/protocol.schema.json from protocol/schema/protocol.ts, then protocol/src/generated.rs from it
# (see protocol/README.md). Needs Node.js and Rust; run from anywhere in the repository.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root/protocol/schema"
npm ci --no-audit --no-fund --silent
npx --no-install ts-json-schema-generator --path roots.ts --type Root --tsconfig tsconfig.json --validation-keywords additionalProperties --out protocol.schema.json
cd "$root"
cargo run --quiet --locked -p protogen -- protocol/schema/protocol.schema.json protocol/src/generated.rs
rustfmt --edition 2024 protocol/src/generated.rs
