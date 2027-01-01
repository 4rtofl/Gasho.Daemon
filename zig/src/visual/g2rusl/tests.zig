// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

test {
    _ = @import("root.zig");
    _ = @import("tree.zig");
    _ = @import("behavior_tests.zig");
    _ = @import("fixtures_tests.zig");
    _ = @import("limits_tests.zig");
    _ = @import("format.zig");
    _ = @import("look.zig");
    _ = @import("types.zig");
    _ = @import("types/rules.zig");
}
