// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.

comptime {
    _ = @import("terminal.zig");
    _ = @import("terminal_tests.zig");
    _ = @import("shells_tests.zig");
    _ = @import("attach.zig");
}
