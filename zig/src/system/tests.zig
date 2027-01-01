// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of this area with tests.
test {
    _ = @import("capabilities_test.zig");
    _ = @import("automations_test.zig");
    _ = @import("automations_cli_test.zig");
    _ = @import("automations_run_test.zig");
    _ = @import("reactions_test.zig");
    _ = @import("accounts_test.zig");
    _ = @import("accounts_again_test.zig");
    _ = @import("accounts_cli_test.zig");
    _ = @import("accounts_area_test.zig");
    _ = @import("accounts/guard.zig");
    _ = @import("accounts/memory.zig");
    _ = @import("accounts/pty.zig");
}
test {
    _ = @import("install.zig");
    _ = @import("release.zig");
    _ = @import("self_update.zig");
    _ = @import("installer.zig");
    _ = @import("setup.zig");
}
test {
    _ = @import("update_cli.zig");
}

test {
    _ = @import("update_area.zig");
}

test {
    _ = @import("orchestration_test.zig");
    _ = @import("orchestration_rules_test.zig");
    _ = @import("orchestration_daemon_test.zig");
    _ = @import("orchestration_state.zig");
}
