// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What `doctor` says of Gasho's hook of Antigravity (agy_hooks.rs: default_file, entry_of, check).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const commandOf = @import("../session/session_args.zig").commandOf;
const HOOK_WORDS = @import("../agents/agy_hooks.zig").HOOK_WORDS;
const Check = @import("setup.zig").Check;

/// The name of Gasho's entry in agy's hooks file.
pub const hook_name = "gasho";
/// The tools that write a file, by the names agy gives them.
const matcher = "write_file|edit_file";
/// How long agy waits for the hook (seconds).
const timeout = 10;
/// Left in the daemon's state folder by `antigravity-hooks uninstall`.
const off_file = "antigravity-hooks-off";

/// The hooks file the daemon and `antigravity-hooks` change: GASHO_AGY_HOOKS_FILE, else agy's global one.
pub fn defaultFile(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv("GASHO_AGY_HOOKS_FILE")) |f| if (f.len > 0) return f;
    return std.fs.path.join(arena, &.{ util.homeDir(), ".gemini", "config", "hooks.json" });
}

/// `file` as the messages show it: under `home`, from `~`.
fn shown(arena: Allocator, file: []const u8, home: []const u8) Allocator.Error![]const u8 {
    const base = std.mem.trimEnd(u8, home, "/");
    if (home.len > 0 and std.mem.startsWith(u8, file, base)) {
        const rest = file[base.len..];
        if (rest.len == 0) return "~/";
        if (rest[0] == '/') return std.fmt.allocPrint(arena, "~/{s}", .{std.mem.trimStart(u8, rest, "/")});
    }
    return file;
}

/// Gasho's entry of the hooks file.
pub fn hookEntry(arena: Allocator, program: []const u8) Allocator.Error!json.Value {
    var words: std.ArrayList([]const u8) = .empty;
    try words.append(arena, program);
    try words.appendSlice(arena, &HOOK_WORDS);
    const command = try commandOf(arena, words.items);
    const hook = try json.from(arena, .{ .type = "command", .command = command, .timeout = timeout });
    const one = try json.from(arena, .{ .matcher = matcher, .hooks = @as([]const json.Value, &.{hook}) });
    return json.from(arena, .{ .PreToolUse = @as([]const json.Value, &.{one}) });
}

pub const Entry = enum { installed, missing, turned_off, other, unreadable };

/// Gasho's entry in the hooks file (`text`: null when there is no file).
pub fn entryOf(arena: Allocator, text: ?[]const u8, program: []const u8) Allocator.Error!Entry {
    const t = text orelse return .missing;
    if (std.mem.trim(u8, t, " \t\r\n\x0b\x0c").len == 0) return .missing;
    const hooks = json.parse(arena, t) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .unreadable,
    };
    if (hooks != .object) return .unreadable;
    const e = hooks.get(hook_name) orelse return .missing;
    if (e.eql(try hookEntry(arena, program))) return .installed;
    if (e.get("enabled")) |v| if (v == .bool and !v.bool) return .turned_off;
    return .other;
}

pub fn check(arena: Allocator, io: Io, file: []const u8, state_dir: []const u8, program: []const u8, agy: bool) Allocator.Error!?Check {
    const text: ?[]const u8 = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
    const entry = try entryOf(arena, text, program);
    const removed = fs.exists(io, try std.fs.path.join(arena, &.{ state_dir, off_file }));
    if (!agy and entry == .missing) return null;
    const install = "gasho-daemon antigravity-hooks install を実行してください";
    const name = "Antigravity の hook";
    const at = try shown(arena, file, util.homeDir());
    return switch (entry) {
        .installed => .{ .level = .ok, .name = name, .detail = try std.fmt.allocPrint(arena, "{s} に入っています", .{at}) },
        .missing => if (removed) .{
            .level = .warn,
            .name = name,
            .detail = "外しています（antigravity-hooks uninstall）。セッションのフォルダーの外への書き込みに確認が出ません",
            .hint = install,
        } else .{ .level = .ok, .name = name, .detail = "まだ入っていません。Antigravity のセッションを起動するときに入れます" },
        .turned_off => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} で切ってあります（enabled: false）。セッションのフォルダーの外への書き込みに確認が出ません", .{at}),
            .hint = install,
        },
        .other => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} の gasho の項目が、今の gasho-daemon の書くものと違います", .{at}),
            .hint = install,
        },
        .unreadable => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} が JSON のオブジェクトではないので、入れられません", .{at}),
        },
    };
}
