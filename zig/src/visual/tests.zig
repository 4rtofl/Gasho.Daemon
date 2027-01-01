// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.

comptime {
    _ = @import("browser/tests.zig");
    _ = @import("screen.zig");
    _ = @import("regex.zig");
    _ = @import("g2rusl/tests.zig");
    _ = @import("senju/tests.zig");
    _ = @import("visuals/tests.zig");
    _ = @import("simplify.zig");
    _ = @import("g2_test.zig");
    _ = @import("mcp_test.zig");
}
