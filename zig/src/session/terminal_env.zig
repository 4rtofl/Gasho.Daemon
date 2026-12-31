// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the terminals take from managed.rs: the environment their programs run with, and how systemd-run makes a user
//! scope for them. (The rest of managed.rs is the sessions'.)

const std = @import("std");
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");

pub const EnvVar = util.EnvVar;

/// `clean_env`: the few variables a terminal of Gasho's runs with, in this order. `get` gives this process's.
pub fn cleanEnv(arena: Allocator, context: anytype, comptime get: fn (@TypeOf(context), [:0]const u8) ?[]const u8) Allocator.Error![]const EnvVar {
    var out: std.array_hash_map.String([]const u8) = .empty;
    try out.put(arena, "TERM", "xterm-256color");
    try out.put(arena, "COLORTERM", "truecolor");
    try out.put(arena, "LANG", "C.UTF-8");
    for ([_][:0]const u8{ "HOME", "USER", "LOGNAME", "PATH", "SHELL", "LANG", "LC_ALL", "XDG_RUNTIME_DIR", "TMPDIR" }) |k| {
        const v = get(context, k) orelse continue;
        if (v.len > 0) try out.put(arena, k, try arena.dupe(u8, v));
    }
    const list = try arena.alloc(EnvVar, out.count());
    for (list, out.keys(), out.values()) |*e, k, v| e.* = .{ k, v };
    return list;
}

fn processVar(_: void, name: [:0]const u8) ?[]const u8 {
    return util.getenv(name);
}

/// `clean_env` of this process's environment (own_clean_env).
pub fn ownCleanEnv(arena: Allocator) Allocator.Error![]const EnvVar {
    return cleanEnv(arena, {}, processVar);
}

pub fn lookup(env: []const EnvVar, name: []const u8) ?[]const u8 {
    var found: ?[]const u8 = null;
    for (env) |v| if (std.mem.eql(u8, v[0], name)) {
        found = v[1];
    };
    return found;
}

/// systemd 254 and later expand "$VAR" in the command that systemd-run runs, also with --scope:
/// `--expand-environment=no` runs the command as it is given. Older versions lack the switch, and expand nothing.
pub const no_expansion = "--expand-environment=no";

/// The arguments of systemd-run before the command it runs in a scope of its own named `unit`.
pub fn scopeArgs(arena: Allocator, unit: []const u8, extra: []const []const u8) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(arena, &.{ "--user", "--scope", "--quiet", "--collect" });
    try args.appendSlice(arena, extra);
    try args.append(arena, try std.fmt.allocPrint(arena, "--unit={s}", .{unit}));
    try args.append(arena, "--");
    return args.items;
}
