// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A view (browser/view.rs): one app's panel on a session's browser, by the ID the Gasho server gave it. It shows one
//! tab, and is sent the newest picture of it while fewer than `unacked_max` of those before are on their way. What
//! changed meanwhile is not kept: the picture of that moment goes when one is acknowledged, so the last one always
//! arrives.

const std = @import("std");
const Allocator = std.mem.Allocator;
const clone = @import("../../base/clone.zig").clone;
const protocol = @import("../../proto/protocol.zig");

/// The most pictures that are on their way.
pub const unacked_max = 3;

/// The viewport a view asks for, and how fine its picture is.
pub const Size = struct {
    width: i64,
    height: i64,
    scale: f64,

    pub fn init(width: i64, height: i64, scale: f64) Size {
        return .{
            .width = std.math.clamp(width, 100, 4096),
            .height = std.math.clamp(height, 100, 4096),
            // Not a number: 1.
            .scale = if (scale >= 1.0) @min(scale, 4.0) else 1.0,
        };
    }

    pub fn eql(a: Size, b: Size) bool {
        return a.width == b.width and a.height == b.height and a.scale == b.scale;
    }
};

/// A picture of a tab, as Chromium gave it: a JPEG in base64. Counted: the task that measures the marks keeps it.
pub const Frame = struct {
    refs: std.atomic.Value(usize) = .init(1),
    /// A number of its own among all of the browser's pictures, later ones larger.
    n: u64,
    data: []const u8,
    width: i64,
    height: i64,
    css_width: f64,
    css_height: f64,
    scroll: [2]f64,

    /// A counted frame whose data is a copy.
    pub fn create(gpa: Allocator, value: Frame) Allocator.Error!*Frame {
        const f = try gpa.create(Frame);
        errdefer gpa.destroy(f);
        f.* = value;
        f.refs = .init(1);
        f.data = try gpa.dupe(u8, value.data);
        return f;
    }

    pub fn retain(f: *Frame) *Frame {
        _ = f.refs.fetchAdd(1, .seq_cst);
        return f;
    }

    pub fn release(f: *Frame, gpa: Allocator) void {
        if (f.refs.fetchSub(1, .seq_cst) != 1) return;
        gpa.free(f.data);
        gpa.destroy(f);
    }
};

/// The marks of one tab, and the memory they are in.
pub const Marks = struct {
    arena: std.heap.ArenaAllocator,
    items: []const protocol.BrowserMark,

    pub fn init(gpa: Allocator, items: []const protocol.BrowserMark) Allocator.Error!Marks {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const copy = try clone(arena.allocator(), items);
        return .{ .arena = arena, .items = copy };
    }
};

pub const View = struct {
    tab: ?[]u8 = null,
    shown: bool = true,
    size: Size,
    /// The tab that the last browser.state named: a picture of another would be dropped by the app.
    told_tab: ?[]u8 = null,
    /// The marks of each tab.
    marks: std.array_hash_map.String(Marks) = .empty,
    /// The marks of a picture are being measured: the next waits.
    measuring: bool = false,
    seq: i64 = 0,
    unacked: std.ArrayList(i64) = .empty,
    sent: u64 = 0,
    resend: bool = true,

    pub fn init(size: Size) View {
        return .{ .size = size };
    }

    pub fn deinit(v: *View, gpa: Allocator) void {
        if (v.tab) |t| gpa.free(t);
        if (v.told_tab) |t| gpa.free(t);
        for (v.marks.keys(), v.marks.values()) |k, *m| {
            gpa.free(k);
            m.arena.deinit();
        }
        v.marks.deinit(gpa);
        v.unacked.deinit(gpa);
    }

    /// The tab's picture is sent though it did not change.
    pub fn again(v: *View) void {
        v.resend = true;
    }

    /// Whether the picture `n` is to be sent now.
    pub fn wants(v: *const View, n: u64) bool {
        return v.shown and !v.measuring and v.unacked.items.len < unacked_max and (v.resend or v.sent != n);
    }

    /// The picture `n` is about to be sent.
    pub fn takes(v: *View, n: u64) void {
        v.sent = n;
        v.resend = false;
    }

    /// The number the picture goes with.
    pub fn next(v: *View, gpa: Allocator) i64 {
        v.seq += 1;
        v.unacked.append(gpa, v.seq) catch {};
        return v.seq;
    }

    /// Every picture up to `seq` has arrived.
    pub fn acked(v: *View, seq: i64) void {
        var n: usize = 0;
        for (v.unacked.items) |s| {
            if (s > seq) {
                v.unacked.items[n] = s;
                n += 1;
            }
        }
        v.unacked.items.len = n;
    }
};

/// The size of a JPEG in pixels, from the head of its base64.
pub fn jpegSize(data: []const u8) ?[2]i64 {
    const head = data[0 .. @min(data.len, 16 * 1024) / 4 * 4];
    var buf: [12 * 1024]u8 = undefined;
    const decoder = std.base64.standard.Decoder;
    const len = decoder.calcSizeForSlice(head) catch return null;
    if (len > buf.len) return null;
    decoder.decode(buf[0..len], head) catch return null;
    const b = buf[0..len];
    const u16At = struct {
        fn f(s: []const u8, at: usize) ?i64 {
            if (at + 1 >= s.len) return null;
            return std.mem.readInt(u16, s[at..][0..2], .big);
        }
    }.f;
    var at: usize = 2;
    while (true) {
        if (at >= b.len or b[at] != 0xff) return null;
        if (at + 1 >= b.len) return null;
        // The start of a frame, in any of its codings (C4, C8 and CC are other segments).
        switch (b[at + 1]) {
            0xc0...0xc3, 0xc5...0xc7, 0xc9...0xcb, 0xcd...0xcf => return .{ u16At(b, at + 7) orelse return null, u16At(b, at + 5) orelse return null },
            else => {},
        }
        at += 2 + @as(usize, @intCast(u16At(b, at + 2) orelse return null));
    }
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

// 4rtofl/Gasho.Daemon#429, 3: late acknowledgements
test "late acks thin the pictures and the newest always goes" {
    var v = View.init(Size.init(800, 600, 1.0));
    defer v.deinit(testing.allocator);
    var sent: std.ArrayList(u64) = .empty;
    defer sent.deinit(testing.allocator);
    const offer = struct {
        fn f(view: *View, list: *std.ArrayList(u64), n: u64) !void {
            if (view.wants(n)) {
                view.takes(n);
                _ = view.next(testing.allocator);
                try list.append(testing.allocator, n);
            }
        }
    }.f;
    for (1..11) |n| try offer(&v, &sent, n);
    v.acked(1);
    try offer(&v, &sent, 10);
    // Nothing new: nothing is sent.
    v.acked(4);
    try offer(&v, &sent, 10);
    // Asked for again, though it did not change.
    v.again();
    try offer(&v, &sent, 10);
    try offer(&v, &sent, 10);
    v.shown = false;
    try offer(&v, &sent, 11);
    try testing.expectEqualSlices(u64, &.{ 1, 2, 3, 10, 10 }, sent.items);
}

test "sizes are held in their bounds" {
    try testing.expect(Size.init(1, 99999, 9.0).eql(Size.init(100, 4096, 4.0)));
    try testing.expectEqual(@as(f64, 1.0), Size.init(800, 600, std.math.nan(f64)).scale);
}

test "a jpeg tells its size" {
    var b: [13 + 9 + 30]u8 = @splat(0);
    @memcpy(b[0..13], &[_]u8{ 0xff, 0xd8, 0xff, 0xe0, 0, 4, 9, 9, 0xff, 0xc4, 0, 3, 1 });
    @memcpy(b[13..22], &[_]u8{ 0xff, 0xc0, 0, 17, 8, 2, 88, 3, 32 });
    var text: [128]u8 = undefined;
    const t = std.base64.standard.Encoder.encode(&text, &b);
    try testing.expectEqual(@as(?[2]i64, .{ 800, 600 }), jpegSize(t));
    try testing.expectEqual(@as(?[2]i64, null), jpegSize("AAAA"));
    try testing.expectEqual(@as(?[2]i64, null), jpegSize(""));
}
