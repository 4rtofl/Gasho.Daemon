#!/bin/sh

# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Makes the JSON Schemas and the Rust types of protocol/schema/protocol.ts (see protocol/README.md):
# - what gasho-daemon, gasho-senju and gasho-plugin-host read and write (roots.ts): protocol/schema/protocol.schema.json
#   and protocol/src/generated.rs
# - what the screens' apps do (client-roots.ts): protocol/schema/client.schema.json and protocol-client/src/generated.rs
# Needs Node.js and Rust; run from anywhere in the repository.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
schema() {
  npx --no-install ts-json-schema-generator --path "$1" --type Root --tsconfig tsconfig.json --validation-keywords additionalProperties --out "$2"
}
cd "$root/protocol/schema"
npm ci --no-audit --no-fund --silent
schema roots.ts protocol.schema.json
schema client-roots.ts client.schema.json
cd "$root"
cargo run --quiet --locked -p protogen -- protocol/schema/protocol.schema.json protocol/src/generated.rs
cargo run --quiet --locked -p protogen -- --open protocol/schema/client.schema.json protocol-client/src/generated.rs
rustfmt --edition 2024 protocol/src/generated.rs protocol-client/src/generated.rs
