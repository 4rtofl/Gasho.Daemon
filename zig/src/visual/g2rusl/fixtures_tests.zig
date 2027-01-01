// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The texts of `g2rusl/fixtures/` (g2rusl/tests/fixtures.rs), which Gasho.GPUI is tested with too. They are read when
//! the tests run, from the build root (`zig/`).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const fs = @import("../../base/fs.zig");
const json = @import("../../base/json.zig");
const g = @import("root.zig");
const txt = @import("text.zig");
const t = @import("testing.zig");

const FOLDER = "../g2rusl/fixtures";

fn read(a: Allocator, comptime fmt: []const u8, args: anytype) ![]u8 {
    return fs.readFile(a, std.testing.io, try std.fmt.allocPrint(a, fmt, args));
}

/// The names of the texts (.g2) of a folder, without the ".g2".
fn texts(a: Allocator, name: []const u8) ![]const []const u8 {
    const io = std.testing.io;
    var dir = try Io.Dir.cwd().openDir(io, try std.fmt.allocPrint(a, "{s}/{s}", .{ FOLDER, name }), .{ .iterate = true });
    defer dir.close(io);
    var out: std.ArrayList([]const u8) = .empty;
    var it = dir.iterate();
    while (try it.next(io)) |e| {
        if (std.mem.endsWith(u8, e.name, ".g2")) try out.append(a, try a.dupe(u8, e.name[0 .. e.name.len - 3]));
    }
    std.sort.block([]const u8, out.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    try std.testing.expect(out.items.len > 0);
    return out.items;
}

/// Each part holds only nodes before it, each held once; all but the last are held.
fn expectFlat(a: Allocator, tree: g.Tree, name: []const u8) !void {
    const held = try a.alloc(bool, tree.nodes.len);
    @memset(held, false);
    var keys: std.StringHashMapUnmanaged(void) = .empty;
    errdefer std.debug.print("not flat: {s}\n", .{name});
    for (tree.nodes, 0..) |node, i| {
        for (node.part.children()) |child| {
            try std.testing.expect(child < i and !held[child]);
            held[child] = true;
        }
        if (node.key) |key| try std.testing.expect(!(try keys.getOrPut(a, key)).found_existing);
    }
    try std.testing.expect(held.len > 0 and !held[held.len - 1]);
    for (held[0 .. held.len - 1]) |h| try std.testing.expect(h);
}

fn field(v: json.Value, name: []const u8) !json.Value {
    return v.get(name) orelse error.BadFixture;
}

test "good texts become the expected trees and words" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var wrong: usize = 0;
    for (try texts(a, "good")) |stem| {
        const checked = try g.check(a, try read(a, FOLDER ++ "/good/{s}.g2", .{stem}));
        const program = checked.program orelse {
            std.debug.print("{s}\n{s}\n", .{ stem, try checked.report(a) });
            return error.NoProgram;
        };
        if (checked.diagnostics.len != 0) {
            std.debug.print("{s}\n{s}\n", .{ stem, try checked.report(a) });
            return error.Diagnostics;
        }
        const cases = try json.parse(a, try read(a, FOLDER ++ "/good/{s}.json", .{stem}));
        for (cases.array.items, 0..) |case, i| {
            const now = (try g.Now.fromJson(a, try field(case, "now"))).?;
            var state = try program.restore(a, try field(case, "state"));
            const tree = try t.runWith(a, program, &state, &now);
            try expectFlat(a, tree, stem);
            const got = try tree.toJson(a);
            if (try t.differs(a, try field(case, "tree"), got, "")) |d| {
                std.debug.print("{s} #{d}{s}\n", .{ stem, i, d });
                wrong += 1;
            }
            var lines: std.ArrayList([]const u8) = .empty;
            for ((try field(case, "text")).array.items) |l| try lines.append(a, l.string);
            const expected = try std.mem.join(a, "\n", lines.items);
            const words = try g.describe(a, tree);
            if (!std.mem.eql(u8, words, expected)) {
                std.debug.print("{s} #{d}: expected\n{s}\ngot\n{s}\n", .{ stem, i, expected, words });
                wrong += 1;
            }
        }
    }
    try std.testing.expectEqual(@as(usize, 0), wrong);
}

test "texts that agents wrote are read and said" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var wrong: usize = 0;
    for (try texts(a, "agents")) |stem| {
        const checked = try g.check(a, try read(a, FOLDER ++ "/agents/{s}.g2", .{stem}));
        const program = checked.program orelse {
            std.debug.print("{s}\n{s}\n", .{ stem, try checked.report(a) });
            wrong += 1;
            continue;
        };
        var state = try program.start(a);
        const tree = try t.run(a, program, &state);
        try expectFlat(a, tree, stem);
        const expected = try read(a, FOLDER ++ "/agents/{s}.txt", .{stem});
        const got = try g.describe(a, tree);
        if (!std.mem.eql(u8, got, txt.trimEndBy(expected, txt.isWhitespace))) {
            std.debug.print("{s}: expected\n{s}\ngot\n{s}\n", .{ stem, expected, got });
            wrong += 1;
        }
    }
    try std.testing.expectEqual(@as(usize, 0), wrong);
}

const Place = struct {
    code: []const u8,
    line: u64,
    column: u64,

    fn less(_: void, x: Place, y: Place) bool {
        return switch (std.mem.order(u8, x.code, y.code)) {
            .lt => true,
            .gt => false,
            .eq => if (x.line != y.line) x.line < y.line else x.column < y.column,
        };
    }
};

test "bad texts are told where and how to mend" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var wrong: usize = 0;
    const bad = try json.parse(a, try read(a, FOLDER ++ "/bad.json", .{}));
    for (bad.array.items) |case| {
        const name = (try field(case, "name")).string;
        const source = (try field(case, "source")).string;
        var expect: std.ArrayList(Place) = .empty;
        for ((try field(case, "expect")).array.items) |p| {
            try expect.append(a, .{
                .code = (try field(p, "code")).string,
                .line = json.Value.asU64(try field(p, "line")).?,
                .column = json.Value.asU64(try field(p, "column")).?,
            });
        }
        const checked = try g.check(a, source);
        var got: std.ArrayList(Place) = .empty;
        for (checked.diagnostics) |d| try got.append(a, .{ .code = d.code, .line = d.line, .column = d.column });
        std.sort.block(Place, got.items, {}, Place.less);
        std.sort.block(Place, expect.items, {}, Place.less);
        const same = got.items.len == expect.items.len and for (got.items, expect.items) |x, y| {
            if (!std.mem.eql(u8, x.code, y.code) or x.line != y.line or x.column != y.column) break false;
        } else true;
        if (!same) {
            std.debug.print("{s}:\n{s}\n", .{ name, try checked.report(a) });
            wrong += 1;
        }
        var errors = false;
        for (checked.diagnostics) |d| {
            try std.testing.expect(d.message.len > 0 and d.hint.len > 0);
            var lines = std.mem.splitScalar(u8, source, '\n');
            var n: u32 = 1;
            while (n < d.line) : (n += 1) _ = lines.next();
            try std.testing.expectEqualStrings(lines.next().?, d.excerpt);
            if (d.level == .@"error") errors = true;
        }
        try std.testing.expectEqual(errors, checked.program == null);
    }
    try std.testing.expectEqual(@as(usize, 0), wrong);
}

test "a text cut anywhere is an error" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var each: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer each.deinit();
    for (try texts(a, "good")) |stem| {
        const source = try read(a, FOLDER ++ "/good/{s}.g2", .{stem});
        const whole = txt.trimEndBy(source, txt.isWhitespace).len;
        // Every place of two of them, which have every part between them, and some of the others'.
        const step: usize = if (std.mem.eql(u8, stem, "parts") or std.mem.eql(u8, stem, "shapes")) 1 else 7;
        var chars = txt.chars(source);
        var at: usize = 0;
        var i: usize = 0;
        while (chars.next()) |_| {
            const here = at;
            at = chars.at;
            const take = i % step == 0;
            i += 1;
            if (!take or here >= whole) continue;
            _ = each.reset(.retain_capacity);
            const checked = try g.check(each.allocator(), source[0..here]);
            errdefer std.debug.print("{s} cut at {d}\n", .{ stem, here });
            try std.testing.expect(checked.program == null);
            try std.testing.expect((try t.codes(each.allocator(), checked, .@"error")).len > 0);
        }
    }
}

// Whatever a text is, checking it and running it end without a panic.
test "broken texts do not panic" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var each: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer each.deinit();
    var random: u64 = 409;
    const Random = struct {
        fn next(state: *u64, below: usize) usize {
            state.* = state.* *% 6_364_136_223_846_793_005 +% 1_442_695_040_888_963_407;
            return @as(usize, @intCast(state.* >> 33)) % @max(below, 1);
        }
    };
    const next = Random.next;
    const PUT = [_][]const u8{
        "{",    "}",       "<",     ">",     "/>",     "</",     "\"",        "`",            "${",
        "(",    ")",       "[",     "]",     "=>",     "=",      ",",         ".",            "?",
        ":",    "-",       "!",     "/*",    "//",     "1e308",  "0",         "null",         "\n",
        "　",   "é",       "👨‍👩‍👧",    "\x00",  "state ", "data ",  "live ",     "<Each of={",   "bind={",
    };
    for (try texts(a, "good")) |stem| {
        const bytes = try read(a, FOLDER ++ "/good/{s}.g2", .{stem});
        // By character, as the Rust test breaks them.
        var source: std.ArrayList([]const u8) = .empty;
        var chars = txt.chars(bytes);
        var at: usize = 0;
        while (chars.next()) |_| {
            try source.append(a, bytes[at..chars.at]);
            at = chars.at;
        }
        for (0..60) |_| {
            _ = each.reset(.retain_capacity);
            const b = each.allocator();
            var broken: std.ArrayList([]const u8) = .empty;
            try broken.appendSlice(b, source.items);
            const times = next(&random, 3) + 1;
            for (0..times) |_| {
                const from = next(&random, broken.items.len);
                const until = @min(from + next(&random, 12), broken.items.len);
                switch (next(&random, 3)) {
                    0 => broken.replaceRangeAssumeCapacity(from, until - from, &.{}),
                    1 => {
                        const put = PUT[next(&random, PUT.len)];
                        var pieces: std.ArrayList([]const u8) = .empty;
                        var it = txt.chars(put);
                        var p: usize = 0;
                        while (it.next()) |_| {
                            try pieces.append(b, put[p..it.at]);
                            p = it.at;
                        }
                        try broken.insertSlice(b, from, pieces.items);
                    },
                    else => {
                        const copy = try b.dupe([]const u8, broken.items[from..until]);
                        const to = next(&random, broken.items.len);
                        try broken.insertSlice(b, to, copy);
                    },
                }
            }
            const text = try std.mem.concat(b, u8, broken.items);
            const checked = try g.check(b, text);
            _ = try checked.report(b);
            if (checked.program) |program| {
                var state = try program.start(b);
                const tree = try t.run(b, program, &state);
                try expectFlat(b, tree, text);
                _ = try g.describe(b, tree);
            }
        }
    }
}
