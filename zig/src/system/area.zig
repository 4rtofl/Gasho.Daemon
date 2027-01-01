// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! アカウント・自動処理・オーケストレーション・導入と更新。手本の Rust: accounts*, automation*, orchestration*, daemon/accounts.rs, daemon/automations.rs, daemon/reactions.rs, daemon/orchestration.rs, install*, installer, release, self_update, setup, update_cli, account_cli, daemon/trial.rs。
//!
//! core はこのファイルだけを呼ぶ。中は 4 つの部（accounts・automations・orchestration・update）に分かれ、それぞれが同じ名前の
//! 口（State・init・start・stop・deinit・contribute・onReady・onHubMessage・onControl）を持つ。

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");

const accounts = @import("accounts_area.zig");
const automations = @import("automations_area.zig");
const orchestration = @import("orchestration_area.zig");
const update = @import("update_area.zig");

/// The order of init and start; stop and deinit go the other way.
const parts = .{ update, accounts, orchestration, automations };

/// This area's state, a field of Daemon. Each part has its own lock.
pub const State = struct {
    accounts: accounts.State = .{},
    automations: automations.State = .{},
    orchestration: orchestration.State = .{},
    update: update.State = .{},
};

pub fn init(d: *Daemon) !void {
    inline for (parts) |p| try p.init(d);
}

/// Starts its background tasks (into d.tasks) before the Hub connects.
pub fn start(d: *Daemon) !void {
    inline for (parts) |p| try p.start(d);
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    inline for (parts) |p| p.stop(d);
}

pub fn deinit(d: *Daemon) void {
    inline for (parts) |p| p.deinit(d);
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    inline for (parts) |p| try p.contribute(d, arena, c);
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    inline for (parts) |p| p.onReady(d);
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    inline for (parts) |p| if (p.onHubMessage(d, in)) return true;
    return false;
}

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    inline for (parts) |p| if (p.onControl(d, arena, op, req)) |answer| return answer;
    return null;
}
