# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

[package]
name = "gasho_daemon"
edition = "v0.13.3"
version = "0.1.0"

[dependencies]
ael = { path = ".gen/ael" }
packs = { path = ".gen/packs" }

[ael]
# Repository-relative globs excluded from source indexing.
# protocol/src/generated.rs is protogen's output. daemon/src/**/tests.rs are the files of `#[cfg(test)] mod tests;`,
# which AEL does not take for tests by their name: they use the mock agents as helpers of their tests.
ignore = ["protocol/src/generated.rs", "daemon/src/**/tests.rs"]
