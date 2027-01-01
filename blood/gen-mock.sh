#!/bin/sh
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0
#
# Writes src/mock_agents/data_gen.blood from the files of the Rust version's mock agents (daemon/src/mock_agents/):
# its scenarios, sample files and image, in base64, as daemon/build.rs embeds them. build.sh and test.sh run it; the
# file it writes is not in git.
set -eu
cd "$(dirname "$0")"
from=../daemon/src/mock_agents
out=src/mock_agents/data_gen.blood
tmp=$out.tmp

# The files of a folder, by name in byte order.
names() {
    (cd "$1" && for f in *; do [ -f "$f" ] && printf '%s\n' "$f"; done) | LC_ALL=C sort
}

encoded() {
    base64 <"$1" | tr -d '\n'
}

# A function of the names of the files of a folder, and one of each one's content.
table() {
    printf 'pub fn %s_names() -> Vec<str> {\n    [' "$2"
    names "$1" | while read -r n; do printf '"%s".clone(), ' "$n"; done
    printf ']\n}\n\npriv fn %s_encoded(name: str) -> Option<str> {\n    match name {\n' "$2"
    names "$1" | while read -r n; do
        printf '        "%s" => .Some("%s".clone())\n' "$n" "$(encoded "$1/$n")"
    done
    printf '        _ => .None\n    }\n}\n\n'
}

{
    printf '// SPDX-FileCopyrightText: 2026 4rtofl\n//\n// SPDX-License-Identifier: MPL-2.0\n\n'
    printf '// Written by gen-mock.sh; not in git.\nnamespace gasho.mock\n\n'
    table "$from/scenarios" scenario
    table "$from/samples" sample
    printf 'priv fn image_encoded() -> str {\n    "%s".clone()\n}\n' "$(encoded "$from/mock-image.png")"
} >"$tmp"
if cmp -s "$tmp" "$out"; then rm "$tmp"; else mv "$tmp" "$out"; fi
