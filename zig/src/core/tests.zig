// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.
comptime {
    _ = @import("config.zig");
    _ = @import("settings.zig");
    _ = @import("machine.zig");
}
comptime {
    _ = @import("hooks.zig");
    _ = @import("hook_relay.zig");
}
comptime {
    _ = @import("control.zig");
}
comptime {
    _ = @import("hub_test.zig");
}
comptime {
    _ = @import("binary_test.zig");
}
