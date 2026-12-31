// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The sessions whose tab is pinned (SessionInfo.pinned, session.pin; 4rtofl/Gasho.Epic#800), kept in
//! pinned-sessions.json beside managed.json. The Rust: daemon/pins.rs.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const log = @import("../base/log.zig").log;
const why_zig = @import("../base/why.zig");

/// At most this many ids are kept, the latest pinned last: a session that ended outside Gasho is not told of, so its
/// id stays until it is pushed out.
pub const max_pinned = 200;

/// The ids of the sessions pinned, the earliest pinned first.
pub const Pins = struct {
    gpa: Allocator,
    io: Io,
    file: []const u8,
    /// Guards `ids`.
    mutex: Io.Mutex = .init,
    ids: std.ArrayList([]u8) = .empty,
    /// Held from a change of the list until the file has it, so that the file ends with the last list. Taken before
    /// `mutex`, which is free meanwhile: reading the list does not wait for the file.
    saving: Io.Mutex = .init,

    /// Reads `file`; none when there is none yet, or when it cannot be read (logged). `file` is copied.
    pub fn load(gpa: Allocator, io: Io, file: []const u8) Allocator.Error!Pins {
        var p: Pins = .{ .gpa = gpa, .io = io, .file = try gpa.dupe(u8, file) };
        errdefer p.deinit();
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = fs.readFileIfExists(a, io, file) catch |e| {
            if (e == error.OutOfMemory) return error.OutOfMemory;
            log("cannot read {s}; starting without the pinned tabs {s}", .{ file, try why_zig.osError(a, e) });
            return p;
        };
        const found = text orelse return p;
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(a, found, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => {
                log("cannot read {s}; starting without the pinned tabs {f}", .{ file, diag });
                return p;
            },
        };
        const list = json.Value.asArray(v);
        const all_text = if (list) |l| for (l) |x| {
            if (json.Value.asString(x) == null) break false;
        } else true else false;
        if (!all_text) {
            log("cannot read {s}; starting without the pinned tabs invalid type: expected a sequence of strings", .{file});
            return p;
        }
        for (list.?) |x| {
            const id = try gpa.dupe(u8, json.Value.asString(x).?);
            errdefer gpa.free(id);
            try p.ids.append(gpa, id);
        }
        return p;
    }

    pub fn deinit(p: *Pins) void {
        for (p.ids.items) |id| p.gpa.free(id);
        p.ids.deinit(p.gpa);
        p.gpa.free(p.file);
    }

    fn indexOf(p: *const Pins, id: []const u8) ?usize {
        for (p.ids.items, 0..) |x, n| if (std.mem.eql(u8, x, id)) return n;
        return null;
    }

    pub fn has(p: *Pins, id: []const u8) bool {
        p.mutex.lockUncancelable(p.io);
        defer p.mutex.unlock(p.io);
        return p.indexOf(id) != null;
    }

    /// Pins the session or unpins it, and saves the list when it changed.
    pub fn set(p: *Pins, id: []const u8, pinned: bool) void {
        p.saving.lockUncancelable(p.io);
        defer p.saving.unlock(p.io);
        {
            p.mutex.lockUncancelable(p.io);
            defer p.mutex.unlock(p.io);
            const at = p.indexOf(id);
            if (pinned and at == null) {
                const copy = p.gpa.dupe(u8, id) catch return;
                p.ids.append(p.gpa, copy) catch return p.gpa.free(copy);
                while (p.ids.items.len > max_pinned) p.gpa.free(p.ids.orderedRemove(0));
            } else if (!pinned and at != null) {
                p.gpa.free(p.ids.orderedRemove(at.?));
            } else return;
        }
        p.save();
    }

    /// The session goes on under another id (/clear): it stays pinned.
    pub fn rekey(p: *Pins, from: []const u8, to: []const u8) void {
        p.saving.lockUncancelable(p.io);
        defer p.saving.unlock(p.io);
        {
            p.mutex.lockUncancelable(p.io);
            defer p.mutex.unlock(p.io);
            const at = p.indexOf(from) orelse return;
            const copy = p.gpa.dupe(u8, to) catch return;
            p.gpa.free(p.ids.items[at]);
            p.ids.items[at] = copy;
        }
        p.save();
    }

    /// Writes the list as it is now. `saving` is held.
    fn save(p: *Pins) void {
        var arena: std.heap.ArenaAllocator = .init(p.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = text: {
            p.mutex.lockUncancelable(p.io);
            defer p.mutex.unlock(p.io);
            var list: json.Array = .empty;
            for (p.ids.items) |id| list.append(a, .{ .string = id }) catch return;
            const s = json.stringifyAlloc(a, .{ .array = list }) catch return;
            break :text std.fmt.allocPrint(a, "{s}\n", .{s}) catch return;
        };
        fs.replacePrivate(p.io, a, p.file, text) catch |e| {
            log("could not save {s} {s}", .{ p.file, why_zig.osError(a, e) catch "" });
        };
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectFile(a: Allocator, file: []const u8, text: []const u8) !void {
    try testing.expectEqualStrings(text, try fs.readFile(a, testing.io, file));
}

test "pins are kept in their file in the order they were pinned" {
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "pins");
    defer dir.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const file = try dir.join(a, "pinned-sessions.json");
    var pins = try Pins.load(testing.allocator, testing.io, file);
    defer pins.deinit();
    pins.set("a", true);
    pins.set("b", true);
    pins.set("a", true);
    pins.rekey("b", "c");
    var again = try Pins.load(testing.allocator, testing.io, file);
    defer again.deinit();
    try testing.expect(again.has("a") and again.has("c") and !again.has("b"));
    try expectFile(a, file, "[\"a\",\"c\"]\n");
    again.set("a", false);
    try expectFile(a, file, "[\"c\"]\n");
}

test "the earliest pinned are let go past the most kept" {
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "pins");
    defer dir.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    var pins = try Pins.load(testing.allocator, testing.io, try dir.join(arena.allocator(), "pinned-sessions.json"));
    defer pins.deinit();
    var buf: [16]u8 = undefined;
    for (0..max_pinned + 1) |n| pins.set(try std.fmt.bufPrint(&buf, "{d}", .{n}), true);
    try testing.expect(!pins.has("0") and pins.has("1") and pins.has(try std.fmt.bufPrint(&buf, "{d}", .{max_pinned})));
}

fn pinRound(pins: *Pins, n: usize, round: usize) Io.Cancelable!void {
    var buf: [8]u8 = undefined;
    pins.set(std.fmt.bufPrint(&buf, "s{d}", .{n}) catch unreachable, (round + n) % 2 == 0);
}

test "tabs pinned and unpinned at once are saved as they are kept" {
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "pins");
    defer dir.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const file = try dir.join(a, "pinned-sessions.json");
    var pins = try Pins.load(testing.allocator, testing.io, file);
    defer pins.deinit();
    for (1..201) |round| {
        var group: Io.Group = .init;
        defer group.cancel(testing.io);
        for (0..4) |n| try group.concurrent(testing.io, pinRound, .{ &pins, n, round });
        try group.await(testing.io);
        var saved = try Pins.load(testing.allocator, testing.io, file);
        defer saved.deinit();
        try testing.expectEqual(pins.ids.items.len, saved.ids.items.len);
        for (pins.ids.items, saved.ids.items) |x, y| try testing.expectEqualStrings(x, y);
    }
}

test "pins that cannot be saved are logged and kept and are saved whole at the next change" {
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "pins");
    defer dir.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const missing = try dir.join(a, "missing");
    const file = try std.fs.path.join(a, &.{ missing, "pinned-sessions.json" });
    var pins = try Pins.load(testing.allocator, testing.io, file);
    defer pins.deinit();
    pins.set("a", true);
    const prefix = try std.fmt.allocPrint(a, "could not save {s} ", .{file});
    const captured = @import("../base/log.zig").captured;
    const logged = for (captured.items) |line| {
        if (std.mem.startsWith(u8, line, prefix)) break true;
    } else false;
    try testing.expect(logged);
    try testing.expect(pins.has("a"));
    try fs.makeDirs(testing.io, missing, 0o700);
    pins.set("b", true);
    try expectFile(a, file, "[\"a\",\"b\"]\n");
}
