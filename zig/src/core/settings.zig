// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The settings of this working server that change what gasho-daemon does on its own (daemon/src/settings.rs), turned on
//! and off with `gasho-daemon setting on|off <name>`. They are kept in the state folder's settings.json, which this file
//! alone reads and writes; gasho-daemon reads it again each time a session starts, so a change holds from the next
//! session on, and over restarts. A setting not in the file is as `Settings{}` has it: codex-acp off, acp-relay on.
//!
//!     if (try settings.read(arena, io, state_dir).codex_acp) ...
//!     const said = try settings.command(arena, io, state_dir, args, &why);   // `gasho-daemon setting …`

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;

const Error = error{ Failed, OutOfMemory };

/// Codex's sessions run over ACP, with codex-acp (codex_acp.rs), when codex-acp is found.
pub const codex_acp = "codex-acp";
/// The sessions over ACP run in a relay of their own, which outlives a restart of gasho-daemon (4rtofl/Gasho.Daemon#350).
pub const acp_relay = "acp-relay";

/// The settings, and what each does, as `setting list` says it.
pub const known = [_]struct { name: []const u8, about: []const u8 }{
    .{ .name = codex_acp, .about = "Codex のセッションを、app-server ではなく codex-acp（ACP）で動かす" },
    .{ .name = acp_relay, .about = "ACP のセッション（Antigravity・Qwen Code と、codex-acp で動かす Codex）を、gasho-daemon とは別の中継のプロセスで動かし、gasho-daemon を起動し直してもターンを続ける" },
};

/// The file, in the state folder.
pub const file_name = "settings.json";

/// The settings as they are now; the defaults are those where nothing was set.
pub const Settings = struct {
    codex_acp: bool = false,
    acp_relay: bool = true,

    pub fn get(s: Settings, name: []const u8) ?bool {
        if (std.mem.eql(u8, name, codex_acp)) return s.codex_acp;
        if (std.mem.eql(u8, name, acp_relay)) return s.acp_relay;
        return null;
    }
};

fn fileOf(arena: Allocator, state_dir: []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, &.{ state_dir, file_name });
}

/// What the file holds: an object (empty when there is none). It fails when it cannot be read, or is not an object.
fn readObject(arena: Allocator, io: Io, file: []const u8, why: *Why) Error!json.Value {
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.FileNotFound => return json.empty_object,
        error.InvalidUtf8 => return why.fail(arena, "{s}: stream did not contain valid UTF-8", .{file}),
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    };
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "{s}: {f}", .{ file, diag }),
    };
    if (v != .object) return why.fail(arena, "{s}: JSON のオブジェクトではありません", .{file});
    return v;
}

/// Whether the file holds the setting `name` as on, or, without it, whether it is on where nothing was set.
fn isOn(o: json.Value, name: []const u8) bool {
    return json.Value.asBool(o.get(name)) orelse ((Settings{}).get(name) orelse false);
}

/// The settings kept in `state_dir`. A file that cannot be read leaves each as where nothing was set (and is logged).
/// `arena` holds only what is read on the way.
pub fn read(arena: Allocator, io: Io, state_dir: []const u8) Allocator.Error!Settings {
    var why: Why = .{};
    const o = readObject(arena, io, try fileOf(arena, state_dir), &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => o: {
            log.log("could not read {s}; every setting is as where nothing was set", .{why.text});
            break :o json.empty_object;
        },
    };
    return .{ .codex_acp = isOn(o, codex_acp), .acp_relay = isOn(o, acp_relay) };
}

/// Turns the setting `name` on or off, keeping what else the file has; says whether it changed. The file is written
/// beside itself and renamed over, readable by its user alone, so that an exit while writing leaves the last one.
pub fn set(arena: Allocator, io: Io, state_dir: []const u8, name: []const u8, on: bool, why: *Why) Error!bool {
    for (known) |k| {
        if (std.mem.eql(u8, k.name, name)) break;
    } else return unknown(arena, name, why);
    const file = try fileOf(arena, state_dir);
    var o = try readObject(arena, io, file, why);
    const before = isOn(o, name);
    if (before == on and o.get(name) != null) return false;
    try json.put(arena, &o, name, .{ .bool = on });
    const text = try std.mem.concat(arena, u8, &.{ try js.stringifyPretty(arena, o), "\n" });
    writeOver(arena, io, file, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    };
    return before != on;
}

fn writeOver(arena: Allocator, io: Io, file: []const u8, text: []const u8) !void {
    if (std.fs.path.dirname(file)) |dir| try fs.makeDirs(io, dir, 0o777);
    const tmp = try fs.tmpWithExtension(arena, file, "json.tmp");
    try fs.replace(io, file, tmp, text, .{ .sync = true, .chmod = true, .remove_on_error = false });
}

fn unknown(arena: Allocator, name: []const u8, why: *Why) Error {
    var names: [known.len][]const u8 = undefined;
    for (known, &names) |k, *n| n.* = k.name;
    return why.fail(arena, "その設定はありません：{s}（{s} のどれか）", .{ name, try std.mem.join(arena, "・", &names) });
}

pub const usage =
    \\  setting list                                     list the settings of this working server and whether each is on
    \\  setting on NAME | setting off NAME               turn a setting on or off (codex-acp, acp-relay); kept in the
    \\                                                   state folder, it holds from the next session started
;

fn usageError(arena: Allocator, why: *Why) Error {
    return why.fail(arena, "usage:\n{s}", .{usage});
}

/// `gasho-daemon setting …`: what to print, or why not.
pub fn command(arena: Allocator, io: Io, state_dir: []const u8, args: []const []const u8, why: *Why) Error![]const u8 {
    const word: []const u8 = if (args.len > 0) args[0] else "list";
    if (std.mem.eql(u8, word, "list")) {
        const now = try read(arena, io, state_dir);
        var lines: [known.len][]const u8 = undefined;
        for (known, &lines) |k, *line| {
            const on = if (now.get(k.name) == true) "on" else "off";
            line.* = try std.fmt.allocPrint(arena, "{s}\t{s}\t{s}", .{ k.name, on, k.about });
        }
        return std.mem.join(arena, "\n", &lines);
    }
    const on = std.mem.eql(u8, word, "on");
    if (!on and !std.mem.eql(u8, word, "off")) return usageError(arena, why);
    if (args.len < 2) return usageError(arena, why);
    const name = args[1];
    const changed = try set(arena, io, state_dir, name, on, why);
    const fmt = "{s} を {s} にしました。次に始めるセッションから効きます。";
    const state = if (on) "On" else "Off";
    if (changed) return std.fmt.allocPrint(arena, fmt, .{ name, state });
    return std.fmt.allocPrint(arena, "{s} は、すでに {s} です。", .{ name, state });
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    why: Why = .{},

    fn init() !Fixture {
        return .{
            .arena = .init(testing.allocator),
            .dir = try fs.TempDir.init(testing.io, testing.allocator, "gasho-settings-"),
        };
    }

    fn deinit(f: *Fixture) void {
        f.dir.deinit();
        f.arena.deinit();
    }

    fn run(f: *Fixture, words: []const []const u8) ![]const u8 {
        return command(f.arena.allocator(), testing.io, f.dir.path, words, &f.why);
    }

    fn now(f: *Fixture) !Settings {
        return read(f.arena.allocator(), testing.io, f.dir.path);
    }

    fn turn(f: *Fixture, name: []const u8, on: bool) !bool {
        return set(f.arena.allocator(), testing.io, f.dir.path, name, on, &f.why);
    }

    fn file(f: *Fixture) ![]const u8 {
        return fileOf(f.arena.allocator(), f.dir.path);
    }
};

fn contains(text: []const u8, part: []const u8) !void {
    try testing.expect(std.mem.find(u8, text, part) != null);
}

test "where nothing was set the relay is on and codex-acp is off" {
    var f = try Fixture.init();
    defer f.deinit();
    try testing.expectEqual(Settings{}, try f.now());
    try testing.expectEqual(@as(?bool, false), (try f.now()).get(codex_acp));
    try testing.expectEqual(@as(?bool, true), (try f.now()).get(acp_relay));
    const listed = try f.run(&.{"list"});
    try contains(listed, "codex-acp\toff");
    try contains(listed, "acp-relay\ton");
    // Nothing is written by reading.
    try testing.expect(!fs.exists(testing.io, try f.file()));
}

test "a relay turned off stays off, and one turned on where nothing was set was on already" {
    var f = try Fixture.init();
    defer f.deinit();
    try contains(try f.run(&.{ "on", acp_relay }), "すでに On");
    try contains(try f.run(&.{ "off", acp_relay }), "Off にしました");
    try testing.expectEqual(@as(?bool, false), (try f.now()).get(acp_relay));
    try contains(try f.run(&.{"list"}), "acp-relay\toff");
    // Another setting changed leaves it off.
    _ = try f.turn(codex_acp, true);
    try testing.expectEqual(@as(?bool, false), (try f.now()).get(acp_relay));
}

test "a setting turned on and off by the command is kept in the state folder over a restart" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    _ = try f.run(&.{ "on", codex_acp });
    _ = try f.run(&.{ "on", acp_relay });
    // gasho-daemon started again reads the file again: nothing is kept in memory.
    try testing.expectEqual(Settings{ .codex_acp = true, .acp_relay = true }, try f.now());
    const kept = try json.parse(a, try fs.readText(a, io, try f.file()));
    try testing.expect(kept.eql(try json.parse(a, "{\"codex-acp\":true,\"acp-relay\":true}")));
    const st = try Io.Dir.cwd().statFile(io, try f.file(), .{});
    try testing.expectEqual(@as(u32, 0o600), @as(u32, st.permissions.toMode()) & 0o777);
    try testing.expect(!fs.exists(io, try f.dir.join(a, "settings.json.tmp")));

    try contains(try f.run(&.{ "off", codex_acp }), "Off にしました");
    try testing.expectEqual(Settings{ .codex_acp = false, .acp_relay = true }, try f.now());
    try contains(try f.run(&.{ "off", codex_acp }), "すでに Off");
    const listed = try f.run(&.{"list"});
    try contains(listed, "codex-acp\toff");
    try contains(listed, "acp-relay\ton");
}

test "a setting it does not know is refused, and what else the file has is kept" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    try fs.write(io, try f.file(), "{\"later\": 3}", .{});
    try testing.expectError(error.Failed, f.run(&.{ "on", "codex" }));
    try testing.expectEqualStrings("その設定はありません：codex（codex-acp・acp-relay のどれか）", f.why.text);
    try testing.expectError(error.Failed, f.run(&.{"on"}));
    try testing.expectError(error.Failed, f.run(&.{ "toggle", codex_acp }));
    _ = try f.turn(codex_acp, true);
    try testing.expectEqualStrings("{\n  \"later\": 3,\n  \"codex-acp\": true\n}\n", try fs.readText(a, io, try f.file()));
    // A file that is not JSON leaves each setting as where nothing was set, and is not written over.
    try fs.write(io, try f.file(), "not json", .{});
    try testing.expectEqual(Settings{}, try f.now());
    try testing.expectError(error.Failed, f.turn(acp_relay, true));
}
