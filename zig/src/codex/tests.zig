// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.
comptime {
    _ = @import("map.zig");
    _ = @import("limits.zig");
    _ = @import("tokens.zig");
    _ = @import("server.zig");
    _ = @import("codex_acp.zig");
    _ = @import("rpc.zig");
    _ = @import("acp_rpc_tests.zig");
    _ = @import("acp_relay_tests.zig");
    _ = @import("sessions.zig");
    _ = @import("sessions_test.zig");
    _ = @import("daemon_tests.zig");
}
