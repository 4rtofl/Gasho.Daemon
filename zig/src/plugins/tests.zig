// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.

comptime {
    _ = @import("wasm/why.zig");
    _ = @import("wasm/cache.zig");
    _ = @import("wasm/tree.zig");
    _ = @import("wasm/tree_tests.zig");
}
comptime {
    _ = @import("wasm/api.zig");
    _ = @import("wasm/screens.zig");
    _ = @import("wasm/values.zig");
    _ = @import("host/send.zig");
    _ = @import("host/check.zig");
}
comptime {
    _ = @import("host/host_tests.zig");
}
comptime {
    _ = @import("host/imports.zig");
}
