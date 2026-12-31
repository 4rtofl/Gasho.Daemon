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
comptime {
    _ = @import("daemon/gh_args.zig");
    _ = @import("daemon/assets.zig");
    _ = @import("daemon/ask.zig");
    _ = @import("daemon/attachments.zig");
    _ = @import("daemon/commands.zig");
    _ = @import("daemon/data_files.zig");
    _ = @import("daemon/files.zig");
    _ = @import("daemon/messages.zig");
    _ = @import("daemon/operations.zig");
    _ = @import("daemon/run_rules.zig");
    _ = @import("daemon/imports.zig");
    _ = @import("daemon/wasm_plugins.zig");
    _ = @import("daemon/plugins.zig");
    _ = @import("daemon/plugin_host.zig");
    _ = @import("daemon/plugin_runs.zig");
    _ = @import("daemon/wasm_tests.zig");
    _ = @import("daemon/wasm_tests_lifecycle.zig");
    _ = @import("daemon/wasm_tests_screens.zig");
    _ = @import("daemon/wasm_tests_changes.zig");
    _ = @import("daemon/wasm_parts_tests.zig");
}
