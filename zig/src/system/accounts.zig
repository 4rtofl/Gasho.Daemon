// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What others need of accounts.rs before the accounts are ported: only `is_api_env` (accounts/api.rs).

const std = @import("std");
const util = @import("../base/util.zig");

/// The variables that hold a login of their own, which an API connection must not get.
pub const OTHER_LOGINS = [2][]const u8{ "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN" };

/// Whether an environment is an API connection's (it names the URL to go to).
pub fn isApiEnv(env: []const util.EnvVar) bool {
    for (env) |v| if (std.mem.eql(u8, v[0], "ANTHROPIC_BASE_URL")) return true;
    return false;
}
