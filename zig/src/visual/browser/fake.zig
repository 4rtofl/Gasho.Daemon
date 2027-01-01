// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! For the tests only: a Chromium that is this test. What gasho-daemon starts is a perl script that carries its
//! descriptors 3 and 4 to a socket of the test, which answers as Chromium does and says what a page would.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");

const testing = std.testing;

pub const Target = struct {
    n: u32,
    /// The URLs it has been at, and which it shows.
    history: std.ArrayList([]u8) = .empty,
    at: usize = 0,
    casting: bool = false,
    max_width: i64 = 800,
    max_height: i64 = 600,
    css_width: i64 = 800,
    css_height: i64 = 600,
    scroll_y: f64 = 0,
};

/// One Chromium: one that was started.
pub const Conn = struct {
    fake: *Fake,
    stream: Io.net.Stream,
    /// The arguments it was started with, one a line, and then its PATH.
    argv: []u8 = &.{},
    write_mutex: Io.Mutex = .init,
    targets: std.ArrayList(*Target) = .empty,
    closed: bool = false,

    pub fn send(c: *Conn, text: []const u8) void {
        const io = c.fake.io;
        c.write_mutex.lockUncancelable(io);
        defer c.write_mutex.unlock(io);
        if (c.closed) return;
        var buffer: [4096]u8 = undefined;
        var w = c.stream.writer(io, &buffer);
        w.interface.writeAll(text) catch return;
        w.interface.writeByte(0) catch return;
        w.interface.flush() catch return;
    }

    pub fn print(c: *Conn, comptime fmt: []const u8, args: anytype) void {
        const text = std.fmt.allocPrint(c.fake.gpa, fmt, args) catch return;
        defer c.fake.gpa.free(text);
        c.send(text);
    }

    /// An event of the target `n`; `params` is JSON.
    pub fn event(c: *Conn, n: u32, method: []const u8, params: []const u8) void {
        c.print("{{\"method\":\"{s}\",\"sessionId\":\"S{d}\",\"params\":{s}}}", .{ method, n, params });
    }

    /// It ends, as a Chromium that is killed does.
    pub fn end(c: *Conn) void {
        c.write_mutex.lockUncancelable(c.fake.io);
        defer c.write_mutex.unlock(c.fake.io);
        if (!c.closed) c.stream.shutdown(c.fake.io, .both) catch {};
        c.closed = true;
    }

    /// A picture of the target, of the size it was asked for; each differs from all before.
    pub fn frame(c: *Conn, n: u32) void {
        const f = c.fake;
        const t = c.target(n) orelse return;
        f.mutex.lockUncancelable(f.io);
        f.pictures += 1;
        const k = f.pictures;
        f.mutex.unlock(f.io);
        var jpeg: [20]u8 = undefined;
        @memcpy(jpeg[0..7], &[_]u8{ 0xff, 0xd8, 0xff, 0xc0, 0, 17, 8 });
        std.mem.writeInt(u16, jpeg[7..9], @intCast(t.max_height), .big);
        std.mem.writeInt(u16, jpeg[9..11], @intCast(t.max_width), .big);
        jpeg[11] = 3;
        std.mem.writeInt(u64, jpeg[12..20], k, .big);
        var text: [64]u8 = undefined;
        const data = std.base64.standard.Encoder.encode(&text, &jpeg);
        var params: [512]u8 = undefined;
        const p = std.fmt.bufPrint(&params, "{{\"data\":\"{s}\",\"sessionId\":{d},\"metadata\":{{\"deviceWidth\":{d},\"deviceHeight\":{d},\"scrollOffsetX\":0,\"scrollOffsetY\":{d}}}}}", .{
            data, k, t.css_width, t.css_height, t.scroll_y,
        }) catch return;
        c.event(n, "Page.screencastFrame", p);
    }

    pub fn target(c: *Conn, n: u32) ?*Target {
        for (c.targets.items) |t| if (t.n == n) return t;
        return null;
    }

    /// The document of `url` comes to the target.
    pub fn arrive(c: *Conn, n: u32, url: []const u8, push: bool) void {
        const f = c.fake;
        const gpa = f.gpa;
        const t = c.target(n) orelse return;
        if (push) {
            while (t.history.items.len > t.at + 1) gpa.free(t.history.pop().?);
            t.history.append(gpa, gpa.dupe(u8, url) catch return) catch return;
            t.at = t.history.items.len - 1;
        }
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const quoted = json.stringifyAlloc(a, .{ .string = url }) catch return;
        f.mutex.lockUncancelable(f.io);
        f.worlds += 1;
        const world = f.worlds;
        f.mutex.unlock(f.io);
        c.event(n, "Page.frameStartedLoading", std.fmt.allocPrint(a, "{{\"frameId\":\"T{d}\"}}", .{n}) catch return);
        c.event(n, "Runtime.executionContextsCleared", "{}");
        c.event(n, "Runtime.executionContextCreated", std.fmt.allocPrint(a, "{{\"context\":{{\"id\":{d},\"name\":\"gasho\",\"auxData\":{{\"frameId\":\"T{d}\"}}}}}}", .{ world, n }) catch return);
        c.event(n, "Page.frameNavigated", std.fmt.allocPrint(a, "{{\"frame\":{{\"id\":\"T{d}\",\"loaderId\":\"L{d}\",\"url\":{s}}}}}", .{ n, world, quoted }) catch return);
        const trimmed = std.mem.trimEnd(u8, url, "/");
        const last = trimmed[(std.mem.findScalarLast(u8, trimmed, '/') orelse 0) + 1 ..];
        c.title(n, world, if (last.len > 60 or std.mem.findScalar(u8, last, ':') != null) "home" else last);
        c.event(n, "Page.frameStoppedLoading", std.fmt.allocPrint(a, "{{\"frameId\":\"T{d}\"}}", .{n}) catch return);
        if (t.casting) c.frame(n);
    }

    pub fn title(c: *Conn, n: u32, world: u32, name: []const u8) void {
        var buf: [1024]u8 = undefined;
        const p = std.fmt.bufPrint(&buf, "{{\"name\":\"gashoTell\",\"executionContextId\":{d},\"payload\":\"{{\\\"title\\\":\\\"{s}\\\"}}\"}}", .{ world, name }) catch return;
        c.event(n, "Runtime.bindingCalled", p);
    }

    /// A window that a page opens (or one that was asked for).
    pub fn newTarget(c: *Conn, opener: ?u32) u32 {
        const f = c.fake;
        const gpa = f.gpa;
        const t = gpa.create(Target) catch return 0;
        f.mutex.lockUncancelable(f.io);
        f.targets += 1;
        t.* = .{ .n = f.targets };
        f.mutex.unlock(f.io);
        t.history.append(gpa, gpa.dupe(u8, "about:blank") catch return 0) catch return 0;
        c.targets.append(gpa, t) catch return 0;
        var buf: [256]u8 = undefined;
        const by = if (opener) |o| std.fmt.bufPrint(&buf, ",\"openerId\":\"T{d}\"", .{o}) catch "" else "";
        c.print("{{\"method\":\"Target.attachedToTarget\",\"params\":{{\"sessionId\":\"S{d}\",\"targetInfo\":{{\"targetId\":\"T{d}\",\"type\":\"page\"{s}}}}}}}", .{ t.n, t.n, by });
        return t.n;
    }

    fn answer(c: *Conn, id: i64, result: []const u8) void {
        c.print("{{\"id\":{d},\"result\":{s}}}", .{ id, result });
    }

    /// Answers as Chromium does.
    fn take(c: *Conn, m: json.Value) void {
        const f = c.fake;
        const id = json.Value.asInt(m.get("id")) orelse return;
        const method = json.Value.asString(m.get("method")) orelse return;
        const params = m.get("params") orelse .null;
        const session = json.Value.asString(m.get("sessionId"));
        const n: u32 = if (session) |s| std.fmt.parseInt(u32, s[1..], 10) catch 0 else 0;
        if (f.custom) |custom| if (custom(c, id, n, method, params)) return;
        const eql = struct {
            fn g(a: []const u8, b: []const u8) bool {
                return std.mem.eql(u8, a, b);
            }
        }.g;
        var arena: std.heap.ArenaAllocator = .init(f.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const str = struct {
            fn g(v: json.Value, key: []const u8) []const u8 {
                return json.Value.asString(v.get(key)) orelse "";
            }
        }.g;
        if (eql(method, "Target.getTargets")) {
            c.answer(id, "{\"targetInfos\":[{\"targetId\":\"start\",\"type\":\"page\"}]}");
        } else if (eql(method, "Target.createTarget")) {
            const made = c.newTarget(null);
            c.answer(id, std.fmt.allocPrint(a, "{{\"targetId\":\"T{d}\"}}", .{made}) catch return);
        } else if (eql(method, "Page.navigate")) {
            const url = str(params, "url");
            if (std.mem.find(u8, url, "localhost:9/") != null) {
                c.answer(id, "{\"errorText\":\"net::ERR_UNSAFE_PORT\"}");
                c.event(n, "Page.frameNavigated", std.fmt.allocPrint(a, "{{\"frame\":{{\"id\":\"T{d}\",\"loaderId\":\"E\",\"url\":\"chrome-error://chromewebdata/\",\"unreachableUrl\":\"{s}\"}}}}", .{ n, url }) catch return);
                return;
            }
            c.answer(id, "{\"frameId\":\"x\"}");
            if (!eql(url, "about:blank")) c.arrive(n, url, true);
        } else if (eql(method, "Page.reload")) {
            c.answer(id, "{}");
            if (c.target(n)) |t| c.arrive(n, a.dupe(u8, t.history.items[t.at]) catch return, false);
        } else if (eql(method, "Page.getNavigationHistory")) {
            const t = c.target(n) orelse return c.answer(id, "{}");
            var out: std.ArrayList(u8) = .empty;
            out.appendSlice(a, std.fmt.allocPrint(a, "{{\"currentIndex\":{d},\"entries\":[", .{t.at}) catch return) catch return;
            for (t.history.items, 0..) |u, i| {
                const q = json.stringifyAlloc(a, .{ .string = u }) catch return;
                out.appendSlice(a, std.fmt.allocPrint(a, "{s}{{\"id\":{d},\"url\":{s}}}", .{ if (i > 0) "," else "", i, q }) catch return) catch return;
            }
            out.appendSlice(a, "]}") catch return;
            c.answer(id, out.items);
        } else if (eql(method, "Page.navigateToHistoryEntry")) {
            c.answer(id, "{}");
            const t = c.target(n) orelse return;
            t.at = @intCast(json.Value.asInt(params.get("entryId")) orelse 0);
            c.arrive(n, a.dupe(u8, t.history.items[t.at]) catch return, false);
        } else if (eql(method, "Emulation.setDeviceMetricsOverride")) {
            if (c.target(n)) |t| {
                t.css_width = json.Value.asInt(params.get("width")) orelse 0;
                t.css_height = json.Value.asInt(params.get("height")) orelse 0;
            }
            c.answer(id, "{}");
        } else if (eql(method, "Page.startScreencast")) {
            c.answer(id, "{}");
            if (c.target(n)) |t| {
                t.casting = true;
                t.max_width = json.Value.asInt(params.get("maxWidth")) orelse 0;
                t.max_height = json.Value.asInt(params.get("maxHeight")) orelse 0;
                c.frame(n);
            }
        } else if (eql(method, "Page.stopScreencast")) {
            if (c.target(n)) |t| t.casting = false;
            c.answer(id, "{}");
        } else if (eql(method, "Browser.close")) {
            c.answer(id, "{}");
            c.end();
        } else c.answer(id, "{}");
    }
};

pub const Custom = *const fn (c: *Conn, id: i64, n: u32, method: []const u8, params: json.Value) bool;

pub const Fake = struct {
    gpa: Allocator,
    io: Io,
    /// Holds the socket and the program.
    dir: []u8,
    program: []u8,
    listener: Io.net.Server,
    group: Io.Group = .init,
    mutex: Io.Mutex = .init,
    conns: std.ArrayList(*Conn) = .empty,
    /// Every message of the daemon's: its connection, its target and its text.
    asked: std.ArrayList(Asked) = .empty,
    custom: ?Custom = null,
    /// For `custom`.
    count: std.atomic.Value(u32) = .init(0),
    pictures: u64 = 0,
    worlds: u32 = 0,
    targets: u32 = 0,

    pub const Asked = struct { conn: usize, text: []u8 };

    pub fn start(gpa: Allocator, io: Io) !*Fake {
        const f = try gpa.create(Fake);
        errdefer gpa.destroy(f);
        // A socket's path is short.
        var random: [6]u8 = undefined;
        io.random(&random);
        const tmp = fs.tempRoot();
        const root: []const u8 = if (tmp.len < 60) std.mem.trimEnd(u8, tmp, "/") else "/tmp";
        const dir = try std.fmt.allocPrint(gpa, "{s}/gb-{x}", .{ root, &random });
        errdefer gpa.free(dir);
        try Io.Dir.cwd().createDir(io, dir, .fromMode(0o700));
        const sock = try std.fmt.allocPrint(gpa, "{s}/s", .{dir});
        defer gpa.free(sock);
        var address = try Io.net.UnixAddress.init(sock);
        const program = try std.fmt.allocPrint(gpa, "{s}/chromium", .{dir});
        errdefer gpa.free(program);
        const script = try std.fmt.allocPrint(gpa,
            \\#!/usr/bin/perl
            \\use strict;
            \\use IO::Socket::UNIX;
            \\use IO::Select;
            \\my $s = IO::Socket::UNIX->new(Peer => "{s}") or die "no test: $!";
            \\open(my $in, "<&=3") or die;
            \\open(my $out, ">&=4") or die;
            \\sub put {{ my ($to, $b) = @_; my $at = 0; while ($at < length $b) {{ my $w = syswrite($to, $b, length($b) - $at, $at); exit 1 unless $w; $at += $w; }} }}
            \\put($s, join("\n", @ARGV, $ENV{{PATH}}) . "\0");
            \\my $sel = IO::Select->new($in, $s);
            \\while (1) {{ for my $h ($sel->can_read) {{ my $n = sysread($h, my $b, 65536); exit 0 unless $n; put($h == $s ? $out : $s, $b); }} }}
            \\
        , .{sock});
        defer gpa.free(script);
        try util.writeProgram(io, program, script);
        f.* = .{ .gpa = gpa, .io = io, .dir = dir, .program = program, .listener = try address.listen(io, .{}) };
        try f.group.concurrent(io, accept, .{f});
        return f;
    }

    pub fn stop(f: *Fake) void {
        const gpa = f.gpa;
        f.group.cancel(f.io);
        for (f.conns.items) |c| {
            c.stream.close(f.io);
            for (c.targets.items) |t| {
                for (t.history.items) |u| gpa.free(u);
                t.history.deinit(gpa);
                gpa.destroy(t);
            }
            c.targets.deinit(gpa);
            gpa.free(c.argv);
            gpa.destroy(c);
        }
        f.conns.deinit(gpa);
        for (f.asked.items) |x| gpa.free(x.text);
        f.asked.deinit(gpa);
        f.listener.deinit(f.io);
        Io.Dir.cwd().deleteTree(f.io, f.dir) catch {};
        gpa.free(f.dir);
        gpa.free(f.program);
        gpa.destroy(f);
    }

    fn accept(f: *Fake) Io.Cancelable!void {
        while (true) {
            const stream = f.listener.accept(f.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            const c = f.gpa.create(Conn) catch return;
            c.* = .{ .fake = f, .stream = stream };
            f.mutex.lockUncancelable(f.io);
            f.conns.append(f.gpa, c) catch {};
            const k = f.conns.items.len - 1;
            f.mutex.unlock(f.io);
            f.group.concurrent(f.io, serve, .{ f, c, k }) catch return;
        }
    }

    fn serve(f: *Fake, c: *Conn, k: usize) Io.Cancelable!void {
        var buffer: [4096]u8 = undefined;
        var r = c.stream.reader(f.io, &buffer);
        var line: Io.Writer.Allocating = .init(f.gpa);
        defer line.deinit();
        var first = true;
        while (true) {
            line.clearRetainingCapacity();
            _ = r.interface.streamDelimiter(&line.writer, 0) catch return;
            r.interface.toss(1);
            if (first) {
                first = false;
                c.argv = f.gpa.dupe(u8, line.written()) catch return;
                continue;
            }
            var arena: std.heap.ArenaAllocator = .init(f.gpa);
            defer arena.deinit();
            const text = f.gpa.dupe(u8, line.written()) catch return;
            const m = json.parse(arena.allocator(), line.written()) catch return f.gpa.free(text);
            {
                f.mutex.lockUncancelable(f.io);
                defer f.mutex.unlock(f.io);
                f.asked.append(f.gpa, .{ .conn = k, .text = text }) catch f.gpa.free(text);
            }
            c.take(m);
        }
    }

    /// The Chromium that was started last.
    pub fn conn(f: *Fake) *Conn {
        f.mutex.lockUncancelable(f.io);
        defer f.mutex.unlock(f.io);
        return f.conns.items[f.conns.items.len - 1];
    }

    pub fn started(f: *Fake) usize {
        f.mutex.lockUncancelable(f.io);
        defer f.mutex.unlock(f.io);
        return f.conns.items.len;
    }

    /// How many of its messages hold every one of `parts`.
    pub fn count_of(f: *Fake, parts: []const []const u8) usize {
        f.mutex.lockUncancelable(f.io);
        defer f.mutex.unlock(f.io);
        var n: usize = 0;
        next: for (f.asked.items) |x| {
            for (parts) |p| if (std.mem.find(u8, x.text, p) == null) continue :next;
            n += 1;
        }
        return n;
    }

    /// Waits until `want` of its messages hold every one of `parts`.
    pub fn wait(f: *Fake, want: usize, parts: []const []const u8) !void {
        for (0..2000) |_| {
            if (f.count_of(parts) >= want) return;
            try f.io.sleep(.fromMilliseconds(5), .awake);
        }
        std.debug.print("Chromium was never asked: {s} {s}\n", .{ parts[0], if (parts.len > 1) parts[1] else "" });
        return error.TestExpectedEqual;
    }
};
