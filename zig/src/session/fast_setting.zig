// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Claude Code's fast mode, kept to the session Gasho switches it in (4rtofl/Gasho.Epic#780). Gasho starts its sessions
//! with fastModePerSessionOptIn, so each starts with fast mode off; but `/fast on` still saves the person's preference
//! (`fastMode` in the user's settings, Claude Code's documentation says), which every session started outside Gasho
//! would start with. So the key is read right before Gasho types /fast, and put back as it was once Claude Code has
//! written it: only that key, and only when it changed. The file is the settings of the session's account (its
//! CLAUDE_CONFIG_DIR, ~/.claude for "home"), written through a link as `hooks install` writes it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const hooks = @import("../core/hooks.zig");

/// The key Claude Code saves fast mode to.
const KEY = "fastMode";

/// `fastMode` in a settings file as it was before /fast: null when the key (or the file) is not there. The value as
/// JSON text.
pub const Remembered = struct {
    value: ?[]const u8 = null,

    /// A copy that `deinit` frees.
    pub fn dupe(r: Remembered, gpa: Allocator) Allocator.Error!Remembered {
        return .{ .value = if (r.value) |v| try gpa.dupe(u8, v) else null };
    }

    pub fn deinit(r: Remembered, gpa: Allocator) void {
        if (r.value) |v| gpa.free(v);
    }
};

/// The settings in `file` as an object; an empty one when there is no file.
fn read(arena: Allocator, io: Io, file: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!json.Object {
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.FileNotFound => return .empty,
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.InvalidUtf8 => return why.fail(arena, "{s}: stream did not contain valid UTF-8", .{file}),
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    };
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "{s}: {f}", .{ file, diag }),
    };
    return switch (v) {
        .object => |o| o,
        else => why.fail(arena, "{s}: not a JSON object", .{file}),
    };
}

/// Reads `fastMode` before /fast is typed. An error (a file that cannot be read) leaves the file alone afterwards.
/// What is returned is in `arena`.
pub fn remember(arena: Allocator, io: Io, file: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!Remembered {
    const o = try read(arena, io, file, why);
    return .{ .value = if (o.get(KEY)) |v| try json.stringifyAlloc(arena, v) else null };
}

/// Puts `fastMode` back as it was remembered, when it is not so now: the key is set again, or taken away when there was
/// none. The rest of the file is kept as it is. Returns whether the file was written.
pub fn putBack(arena: Allocator, io: Io, file: []const u8, before: Remembered, why: *Why) error{ Failed, OutOfMemory, Canceled }!bool {
    var settings = try read(arena, io, file, why);
    const want: ?json.Value = if (before.value) |text| json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => unreachable,
    } else null;
    const have = settings.get(KEY);
    if (want == null and have == null) return false;
    if (want != null and have != null and have.?.eql(want.?)) return false;
    if (want) |v| {
        try settings.put(arena, KEY, v);
    } else {
        // serde_json's Map::remove with preserve_order swaps the last key into its place.
        _ = settings.swapRemove(KEY);
    }
    const text = try std.fmt.allocPrint(arena, "{s}\n", .{try js.stringifyPretty(arena, .{ .object = settings })});
    hooks.writeWhole(arena, io, file, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    };
    return true;
}

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn settingsAre(a: Allocator, file: []const u8, expected: []const u8) !void {
    const got = try json.parse(a, try fs.readFile(a, testing.io, file));
    try testing.expect(got.eql(try json.parse(a, expected)));
}

fn contents(a: Allocator, file: []const u8) ![]const u8 {
    return fs.readFile(a, testing.io, file);
}

test "a fast mode claude code saved is put back and the other keys are kept" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "fast-");
    defer dir.deinit();
    const file = try dir.join(a, "settings.json");
    var why: Why = .{};
    try fs.write(testing.io, file, "{\"theme\": \"dark\", \"fastMode\": false, \"hooks\": {\"Stop\": []}}", .{});
    const before = try remember(a, testing.io, file, &why);
    // /fast on saves it.
    try fs.write(testing.io, file, "{\"theme\": \"dark\", \"fastMode\": true, \"hooks\": {\"Stop\": []}}", .{});
    try testing.expect(try putBack(a, testing.io, file, before, &why));
    try settingsAre(a, file, "{\"theme\": \"dark\", \"fastMode\": false, \"hooks\": {\"Stop\": []}}");
    // The keys keep their order.
    const text = try contents(a, file);
    try testing.expect(std.mem.find(u8, text, "theme").? < std.mem.find(u8, text, "fastMode").?);
}

test "a key that was not there is taken away again" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "fast-");
    defer dir.deinit();
    const file = try dir.join(a, "settings.json");
    var why: Why = .{};
    try fs.write(testing.io, file, "{\"theme\": \"dark\"}", .{});
    const before = try remember(a, testing.io, file, &why);
    try testing.expect(before.value == null);
    try fs.write(testing.io, file, "{\"theme\": \"dark\", \"fastMode\": true}", .{});
    try testing.expect(try putBack(a, testing.io, file, before, &why));
    try settingsAre(a, file, "{\"theme\": \"dark\"}");
}

test "a file claude code did not change is not written" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "fast-");
    defer dir.deinit();
    const file = try dir.join(a, "settings.json");
    var why: Why = .{};
    const text = "{\n    \"fastMode\": true,  \"theme\": \"dark\"\n}";
    try fs.write(testing.io, file, text, .{});
    const before = try remember(a, testing.io, file, &why);
    try testing.expect(!try putBack(a, testing.io, file, before, &why));
    try testing.expectEqualStrings(text, try contents(a, file));
    // No file before or after: nothing is made.
    const none = try dir.join(a, "none.json");
    const before_none = try remember(a, testing.io, none, &why);
    try testing.expect(!try putBack(a, testing.io, none, before_none, &why));
    try testing.expect(!fs.exists(testing.io, none));
}

test "a linked settings file is written through the link" {
    // An account's folder links its settings to those of "home" (accounts.rs).
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "fast-");
    defer dir.deinit();
    const real = try dir.join(a, "home-settings.json");
    var why: Why = .{};
    try fs.write(testing.io, real, "{\"theme\": \"dark\"}", .{});
    const link = try dir.join(a, "settings.json");
    try Io.Dir.cwd().symLink(testing.io, real, link, .{});
    const before = try remember(a, testing.io, link, &why);
    try fs.write(testing.io, real, "{\"theme\": \"dark\", \"fastMode\": true}", .{});
    try testing.expect(try putBack(a, testing.io, link, before, &why));
    const st = try Io.Dir.cwd().statFile(testing.io, link, .{ .follow_symlinks = false });
    try testing.expectEqual(Io.File.Kind.sym_link, st.kind);
    try settingsAre(a, real, "{\"theme\": \"dark\"}");
}

test "a file that is not json is left alone" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "fast-");
    defer dir.deinit();
    const file = try dir.join(a, "settings.json");
    var why: Why = .{};
    try fs.write(testing.io, file, "{ not json", .{});
    try testing.expectError(error.Failed, remember(a, testing.io, file, &why));
}
