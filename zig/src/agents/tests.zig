// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.
comptime {
    _ = @import("mock/mock.zig");
    _ = @import("mock/claude_test.zig");
    _ = @import("mock/codex.zig");
    _ = @import("mock/codex_test.zig");
    _ = @import("mock/agy.zig");
    _ = @import("mock/agy_test.zig");
    _ = @import("mock/login.zig");
    _ = @import("mock/limits.zig");
    _ = @import("mock/scheduled.zig");
    _ = @import("mock/reactions.zig");
    _ = @import("mock/scenario_test.zig");
    _ = @import("mock/screen.zig");
    _ = @import("mock/senju.zig");
    _ = @import("mock/orchestration.zig");
    _ = @import("agy_usage.zig");
    _ = @import("agy_hooks.zig");
    _ = @import("agy_tests.zig");
    _ = @import("agy_tests_2.zig");
    _ = @import("agy_tests_3.zig");
    _ = @import("agy_tests_4.zig");
    _ = @import("codex_acp_tests.zig");
    _ = @import("daemon_tests.zig");
    _ = @import("orchestration_daemon_tests.zig");
}
