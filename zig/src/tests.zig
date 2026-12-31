// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The root of `zig build test`. Each work area lists its own files with tests in <area>/tests.zig; this file only
// imports those, so that no two sessions edit it.
comptime {
    _ = @import("base/tests.zig");
    _ = @import("proto/tests.zig");
    _ = @import("core/tests.zig");
    _ = @import("session/tests.zig");
    _ = @import("codex/tests.zig");
    _ = @import("agents/tests.zig");
    _ = @import("repo/tests.zig");
    _ = @import("plugins/tests.zig");
    _ = @import("visual/tests.zig");
    _ = @import("system/tests.zig");
    _ = @import("terminal_host/tests.zig");
}
