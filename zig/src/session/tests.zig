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

comptime {
    _ = @import("turns.zig");
    _ = @import("transcript.zig");
    _ = @import("sessions_sent.zig");
    _ = @import("pins.zig");
    _ = @import("awaiting.zig");
}

comptime {
    _ = @import("tokens.zig");
    _ = @import("token_days.zig");
    _ = @import("statusline.zig");
    _ = @import("history.zig");
    _ = @import("model_catalog.zig");
    _ = @import("fast_setting.zig");
    _ = @import("plan_usage.zig");
}

comptime {
    _ = @import("sessions.zig");
    _ = @import("chat.zig");
    _ = @import("steps.zig");
    _ = @import("skills.zig");
    _ = @import("claude_tmp.zig");
    _ = @import("turn_titles.zig");
    _ = @import("state.zig");
    _ = @import("reading.zig");
    _ = @import("busy.zig");
    _ = @import("reads.zig");
    _ = @import("write_side.zig");
    _ = @import("permissions.zig");
    _ = @import("tool_hold.zig");
    _ = @import("dialogs.zig");
    _ = @import("models.zig");
    _ = @import("switching.zig");
    _ = @import("said.zig");
}

comptime {
    _ = @import("daemon_test.zig");
    _ = @import("repo_side.zig");
    _ = @import("session_args.zig");
}

comptime {
    _ = @import("hibernate.zig");
    _ = @import("starting.zig");
}

comptime {
    _ = @import("scheduled.zig");
}

comptime {
    _ = @import("managed.zig");
}

comptime {
    _ = @import("session_run.zig");
    _ = @import("screen_tools.zig");
    _ = @import("ask_copy.zig");
}
comptime {
    _ = @import("asleep.zig");
}

comptime {
    _ = @import("answer_test.zig");
    _ = @import("stopping_test.zig");
}
comptime {
    _ = @import("input.zig");
    _ = @import("input_test.zig");
    _ = @import("busy_write_test.zig");
    _ = @import("screens_read_test.zig");
    _ = @import("conversation_write_test.zig");
}

comptime {
    _ = @import("launch_test.zig");
}

comptime {
    _ = @import("more_daemon_test.zig");
}
