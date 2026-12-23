// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-plugin-host says Gasho.Daemon's version (hello): DAEMON_VERSION of gasho-daemon, which the release sets
// (scripts/next-release.ts), read from its source so that the two never differ.
const DAEMON_RS: &str = "../daemon/src/daemon.rs";

fn main() {
    println!("cargo:rerun-if-changed={DAEMON_RS}");
    let text = std::fs::read_to_string(DAEMON_RS).unwrap_or_else(|e| panic!("{DAEMON_RS}: {e}"));
    let version = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("pub const DAEMON_VERSION: &str = \""))
        .and_then(|rest| rest.strip_suffix("\";"))
        .unwrap_or_else(|| panic!("DAEMON_VERSION not found in {DAEMON_RS}"));
    println!("cargo:rustc-env=GASHO_DAEMON_VERSION={version}");
}
