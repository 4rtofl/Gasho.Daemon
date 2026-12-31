// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! daemon.env next to the registration: the daemon's own settings (GASHO_HOOK_SECRET and the like), NAME=value per
//! line, read as Node.js's process.loadEnvFile reads it (cli.ts). A value set in the shell wins.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const js = @import("js.zig");
const why_mod = @import("why.zig");
const Why = why_mod.Why;

pub const Pair = struct { key: []const u8, value: []const u8 };

/// Rust's str::trim: Unicode White_Space (which has U+0085 and not U+FEFF, unlike JavaScript's).
fn isWhite(c: u21) bool {
    return c == 0x85 or (c != 0xfeff and js.isSpace(c));
}

fn trimStart(s: []const u8) []const u8 {
    var view: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (true) {
        const at = view.i;
        const c = view.nextCodepoint() orelse return s[s.len..];
        if (!isWhite(c)) return s[at..];
    }
}

fn trim(s: []const u8) []const u8 {
    const t = trimStart(s);
    var view: std.unicode.Utf8Iterator = .{ .bytes = t, .i = 0 };
    var end: usize = 0;
    while (view.nextCodepoint()) |c| {
        if (!isWhite(c)) end = view.i;
    }
    return t[0..end];
}

/// The variables in the text of an env file, in their order. As Node.js's parser: `export ` before a name is left out,
/// `#` starts a comment outside quotes, a value in quotes ("…", '…' or `…`) may go over several lines, and `\n` in
/// double quotes is a new line. `text` is UTF-8; what is returned is in `arena` (or points into it).
pub fn parse(arena: Allocator, text: []const u8) Allocator.Error![]const Pair {
    const s = try std.mem.replaceOwned(u8, arena, text, "\r\n", "\n");
    var out: std.ArrayList(Pair) = .empty;
    var i: usize = 0;
    while (i < s.len) {
        const line_end = std.mem.findScalarPos(u8, s, i, '\n') orelse s.len;
        const line = s[i..line_end];
        var next = line_end + 1;
        const trimmed = trimStart(line);
        if (trimmed.len > 0 and trimmed[0] != '#') {
            if (std.mem.findScalar(u8, line, '=')) |eq_at| {
                var key = trim(line[0..eq_at]);
                if (std.mem.startsWith(u8, key, "export ")) key = trim(key["export ".len..]);
                // Where the value starts in `s`.
                const eq = i + eq_at + 1;
                const start = eq + (line_end - eq - trimStart(s[eq..line_end]).len);
                var value: ?[]const u8 = null;
                if (start < line_end) {
                    const q = s[start];
                    if (q == '"' or q == '\'' or q == '`') {
                        // The value goes on to the closing quote, also over several lines.
                        if (std.mem.findScalarPos(u8, s, start + 1, q)) |end| {
                            next = if (std.mem.findScalarPos(u8, s, end, '\n')) |n| n + 1 else s.len;
                            const v = s[start + 1 .. end];
                            value = if (q == '"') try std.mem.replaceOwned(u8, arena, v, "\\n", "\n") else v;
                        }
                    }
                }
                if (value == null) {
                    const rest = s[start..line_end];
                    value = trim(rest[0 .. std.mem.findScalar(u8, rest, '#') orelse rest.len]);
                }
                if (key.len > 0) {
                    for (out.items) |*e| {
                        if (std.mem.eql(u8, e.key, key)) {
                            e.value = value.?;
                            break;
                        }
                    } else try out.append(arena, .{ .key = key, .value = value.? });
                }
            }
        }
        i = next;
    }
    return out.items;
}

/// The text of the file, as read_to_string reads it.
fn read(arena: Allocator, io: Io, file: []const u8) ![]const u8 {
    const text = try Io.Dir.cwd().readFileAlloc(io, file, arena, .unlimited);
    if (!std.unicode.utf8ValidateSlice(text)) return error.InvalidUtf8;
    return text;
}

extern "c" fn setenv(name: [*:0]const u8, value: [*:0]const u8, overwrite: c_int) c_int;

/// Loads the env file into this process's environment, without changing a variable that is already set. A file that
/// is not there is no error. To be called at the start of main, before any other thread reads the environment.
pub fn load(arena: Allocator, io: Io, file: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
    const text = read(arena, io, file) catch |err| switch (err) {
        error.FileNotFound => return,
        error.OutOfMemory => return error.OutOfMemory,
        error.InvalidUtf8 => return why.fail(arena, "stream did not contain valid UTF-8", .{}),
        else => return why.fail(arena, "{s}", .{try why_mod.osError(arena, err)}),
    };
    for (try parse(arena, text)) |p| {
        // A NUL cannot be in the environment (set_var panics there); it is left out.
        if (std.mem.findScalar(u8, p.key, 0) != null or std.mem.findScalar(u8, p.value, 0) != null) continue;
        const k = try arena.dupeSentinel(u8, p.key, 0);
        const v = try arena.dupeSentinel(u8, p.value, 0);
        _ = setenv(k.ptr, v.ptr, 0);
    }
}

/// The value the env file gives `name`, if it is there and gives one.
pub fn valueIn(arena: Allocator, io: Io, file: []const u8, name: []const u8) Allocator.Error!?[]const u8 {
    const text = read(arena, io, file) catch |err| switch (err) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return null,
    };
    for (try parse(arena, text)) |p| {
        if (std.mem.eql(u8, p.key, name)) return p.value;
    }
    return null;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectPairs(text: []const u8, want: []const [2][]const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const got = try parse(arena.allocator(), text);
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g.key);
        try testing.expectEqualStrings(w[1], g.value);
    }
}

test "reads as node" {
    try expectPairs("A=1\nB = two words \n# c\n\nexport C=3", &.{ .{ "A", "1" }, .{ "B", "two words" }, .{ "C", "3" } });
    try expectPairs("A=x # comment", &.{.{ "A", "x" }});
    try expectPairs("A=\"a # b\\nc\"", &.{.{ "A", "a # b\nc" }});
    try expectPairs("A='x\\ny'", &.{.{ "A", "x\\ny" }});
    try expectPairs("A=\"one\ntwo\"\nB=2", &.{ .{ "A", "one\ntwo" }, .{ "B", "2" } });
    try expectPairs("A=1\nA=2", &.{.{ "A", "2" }});
    try expectPairs("NOEQUALS\n=x", &.{});
}

// Not in the Rust tests.
test "load sets what is not set, and the commands see it" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = testing.tmpDir(.{});
    defer dir.cleanup();
    try dir.dir.writeFile(io, .{ .sub_path = "daemon.env", .data = "GASHO_ENV_FILE_TEST=from the file\nHOME=/nowhere\n" });
    const file = try std.fmt.allocPrint(a, ".zig-cache/tmp/{s}/daemon.env", .{dir.sub_path});
    var why: Why = .{};
    try load(a, io, try std.fmt.allocPrint(a, "{s}.none", .{file}), &why);
    const util = @import("util.zig");
    const home = util.homeDir();
    try load(a, io, file, &why);
    try testing.expectEqualStrings(home, util.homeDir());
    var e: util.RunError = .{};
    try testing.expectEqualStrings("from the file\n", try util.run(a, io, "sh", &.{ "-c", "echo $GASHO_ENV_FILE_TEST" }, .{}, &e));
    try testing.expectEqualStrings("from the file", (try valueIn(a, io, file, "GASHO_ENV_FILE_TEST")).?);
}
