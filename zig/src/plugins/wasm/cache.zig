// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The components a host was given, checked against their SHA-256, and their compiled code, kept on disk; and the turns
//! of those to be compiled, one at a time, the smallest first (wasm-host's cache.rs and turns.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const runtime = @import("runtime.zig");

pub const sha256_mismatch = "component の SHA-256 が合いません。";
pub const bad_sha256 = "SHA-256 の形が正しくありません。";

/// The SHA-256 of `bytes`, as 64 lowercase hex digits.
pub fn sha256Hex(bytes: []const u8) [64]u8 {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    return std.fmt.bytesToHex(digest, .lower);
}

/// Whether `s` can name a component: 64 lowercase hex digits.
pub fn isSha256(s: []const u8) bool {
    if (s.len != 64) return false;
    for (s) |b| switch (b) {
        '0'...'9', 'a'...'f' => {},
        else => return false,
    };
    return true;
}

pub fn verify(bytes: []const u8, sha: []const u8) bool {
    return std.mem.eql(u8, &sha256Hex(bytes), sha);
}

/// Writes `bytes` to `path` through a file beside it, so that no one reads it half written.
pub fn writeAtomic(arena: Allocator, io: Io, path: []const u8, bytes: []const u8) !void {
    const dir = std.fs.path.dirname(path) orelse "/";
    try std.Io.Dir.cwd().createDirPath(io, dir);
    const tmp = try std.fmt.allocPrint(arena, "{s}/.{s}.{d}.tmp", .{ dir, std.fs.path.basename(path), std.c.getpid() });
    try std.Io.Dir.cwd().writeFile(io, .{ .sub_path = tmp, .data = bytes });
    try fs.rename(io, tmp, path);
}

/// Components and their compiled code, under one folder: `<sha256>.wasm` (as given), and
/// `compiled/<engine>/<sha256>.cwasm`.
pub const Cache = struct {
    dir: []const u8,

    pub fn wasmPath(c: Cache, arena: Allocator, sha: []const u8) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(arena, "{s}/{s}.wasm", .{ c.dir, sha });
    }

    /// The bytes of the component of `sha` that were kept, checked again; null when they are not there (or no longer
    /// right, when they are dropped).
    pub fn kept(c: Cache, arena: Allocator, io: Io, sha: []const u8) !?[]const u8 {
        const path = try c.wasmPath(arena, sha);
        const bytes = fs.readFile(arena, io, path) catch return null;
        if (!verify(bytes, sha)) {
            fs.removeQuietly(io, path);
            return null;
        }
        return bytes;
    }

    /// Keeps `bytes`, once checked against `sha`.
    pub fn keep(c: Cache, arena: Allocator, io: Io, sha: []const u8, bytes: []const u8, why: *[]const u8) !void {
        if (!isSha256(sha)) {
            why.* = bad_sha256;
            return error.Failed;
        }
        if (!verify(bytes, sha)) {
            why.* = sha256_mismatch;
            return error.Failed;
        }
        const path = try c.wasmPath(arena, sha);
        writeAtomic(arena, io, path, bytes) catch |e| {
            why.* = try std.fmt.allocPrint(arena, "{s}: {t}", .{ path, e });
            return error.Failed;
        };
    }

    pub fn compiledPath(c: Cache, arena: Allocator, rt: *runtime.Runtime, sha: []const u8) Allocator.Error![:0]const u8 {
        const key = rt.compatKey();
        return std.fmt.allocPrintSentinel(arena, "{s}/compiled/{s}/{s}.cwasm", .{ c.dir, &key, sha }, 0);
    }

    pub fn hasCompiled(c: Cache, arena: Allocator, io: Io, rt: *runtime.Runtime, sha: []const u8) Allocator.Error!bool {
        if (!isSha256(sha)) return false;
        const path = try c.compiledPath(arena, rt, sha);
        const stat = std.Io.Dir.cwd().statFile(io, path, .{}) catch return false;
        return stat.kind == .file;
    }

    /// The component of `sha` from its compiled code; null when the engine has not compiled it before.
    pub fn loadCompiled(c: Cache, arena: Allocator, io: Io, rt: *runtime.Runtime, sha: []const u8) Allocator.Error!?u64 {
        if (!try c.hasCompiled(arena, io, rt, sha)) return null;
        const path = try c.compiledPath(arena, rt, sha);
        if (rt.loadFile(path)) |component| return component;
        // Broken (cut short when the host stopped, say): compiled again.
        fs.removeQuietly(io, path);
        return null;
    }

    pub const Loaded = struct {
        component: u64,
        /// Compiled now, rather than loaded from the cache.
        compiled: bool,
    };

    /// Compiles `bytes` (checked first) and keeps the compiled code. `why` in `arena`.
    pub fn compileAndKeep(
        c: Cache,
        arena: Allocator,
        io: Io,
        rt: *runtime.Runtime,
        sha: []const u8,
        bytes: []const u8,
        why: *[]const u8,
    ) !Loaded {
        if (!verify(bytes, sha)) {
            why.* = sha256_mismatch;
            return error.Failed;
        }
        var err: ?[]const u8 = null;
        const component = rt.compile(bytes, &err) catch |e| {
            if (err) |text| {
                why.* = try arena.dupe(u8, text);
                rt.gpa.free(text);
                return error.Failed;
            }
            return e;
        };
        if (try rt.serialize(rt.gpa, component)) |code| {
            defer rt.gpa.free(code);
            const path = try c.compiledPath(arena, rt, sha);
            writeAtomic(arena, io, path, code) catch {};
        }
        return .{ .component = component, .compiled = true };
    }
};

/// The turns: one at a time, the smallest of those that wait next, and of the same size the one that came first.
pub const Turns = struct {
    mutex: Io.Mutex = .init,
    taken: bool = false,
    serial: u64 = 0,
    waiting: std.ArrayList(*Waiting) = .empty,

    const Waiting = struct {
        size: usize,
        serial: u64,
        given: Io.Event = .unset,
    };

    pub fn deinit(t: *Turns, gpa: Allocator) void {
        t.waiting.deinit(gpa);
    }

    /// Waits for a turn for something of `size`. `release` it.
    pub fn acquire(t: *Turns, gpa: Allocator, io: Io, size: usize) !void {
        var me: Waiting = .{ .size = size, .serial = 0 };
        {
            t.mutex.lockUncancelable(io);
            defer t.mutex.unlock(io);
            if (!t.taken) {
                t.taken = true;
                return;
            }
            t.serial += 1;
            me.serial = t.serial;
            try t.waiting.append(gpa, &me);
        }
        me.given.wait(io) catch |e| {
            t.mutex.lockUncancelable(io);
            for (t.waiting.items, 0..) |w, i| if (w == &me) {
                _ = t.waiting.orderedRemove(i);
                t.mutex.unlock(io);
                return e;
            };
            t.mutex.unlock(io);
            // It was given the turn before it could take it: the next one's.
            t.release(io);
            return e;
        };
    }

    pub fn release(t: *Turns, io: Io) void {
        t.mutex.lockUncancelable(io);
        var next: ?usize = null;
        for (t.waiting.items, 0..) |w, i| {
            const best = next orelse {
                next = i;
                continue;
            };
            const b = t.waiting.items[best];
            if (w.size < b.size or (w.size == b.size and w.serial < b.serial)) next = i;
        }
        const chosen = if (next) |i| t.waiting.swapRemove(i) else null;
        t.taken = chosen != null;
        t.mutex.unlock(io);
        if (chosen) |w| w.given.set(io);
    }

    /// Runs `work` in its turn; null when it is not wanted any more by then. The turn lasts until `work` has ended:
    /// what runs does not stop when nobody waits for it.
    pub fn run(
        t: *Turns,
        gpa: Allocator,
        io: Io,
        size: usize,
        ctx: anytype,
        wanted: fn (@TypeOf(ctx)) bool,
        work: anytype,
    ) !?@typeInfo(@TypeOf(work)).@"fn".return_type.? {
        try t.acquire(gpa, io, size);
        defer t.release(io);
        if (!wanted(ctx)) return null;
        return work(ctx);
    }

    /// The component of `sha`: at once when it was compiled before, else in its turn; null when it is not wanted any
    /// more by then. `why` in `arena`.
    pub fn load(
        t: *Turns,
        gpa: Allocator,
        io: Io,
        c: Cache,
        arena: Allocator,
        rt: *runtime.Runtime,
        sha: []const u8,
        bytes: []const u8,
        ctx: anytype,
        wanted: fn (@TypeOf(ctx)) bool,
        why: *[]const u8,
    ) !?Cache.Loaded {
        if (try c.loadCompiled(arena, io, rt, sha)) |component| return .{ .component = component, .compiled = false };
        try t.acquire(gpa, io, bytes.len);
        defer t.release(io);
        if (!wanted(ctx)) return null;
        if (try c.loadCompiled(arena, io, rt, sha)) |component| return .{ .component = component, .compiled = false };
        return try c.compileAndKeep(arena, io, rt, sha, bytes, why);
    }

    pub fn waitingCount(t: *Turns, io: Io) usize {
        t.mutex.lockUncancelable(io);
        defer t.mutex.unlock(io);
        return t.waiting.items.len;
    }
};

const testing = std.testing;

const Order = struct {
    turns: *Turns,
    mutex: Io.Mutex = .init,
    order: std.ArrayList(u8) = .empty,

    fn run(o: *Order, size: usize, name: u8) Io.Cancelable!void {
        o.turns.acquire(testing.allocator, testing.io, size) catch return error.Canceled;
        defer o.turns.release(testing.io);
        o.mutex.lockUncancelable(testing.io);
        defer o.mutex.unlock(testing.io);
        o.order.append(testing.allocator, name) catch return error.Canceled;
    }
};

fn untilWaiting(turns: *Turns, n: usize) !void {
    while (turns.waitingCount(testing.io) < n) try testing.io.sleep(.fromMilliseconds(1), .awake);
}

test "the smallest of those that wait is next" {
    const io = testing.io;
    const gpa = testing.allocator;
    var turns: Turns = .{};
    defer turns.deinit(gpa);
    // The first has its turn at once, whatever its size.
    try turns.acquire(gpa, io, 100);
    var o: Order = .{ .turns = &turns };
    defer o.order.deinit(gpa);
    var group: Io.Group = .init;
    defer group.cancel(io);
    for ([_]struct { usize, u8 }{ .{ 30, 'a' }, .{ 10, 'b' }, .{ 20, 'c' }, .{ 10, 'd' } }, 1..) |w, i| {
        try group.concurrent(io, Order.run, .{ &o, w[0], w[1] });
        try untilWaiting(&turns, i);
    }
    try testing.expectEqual(@as(usize, 0), o.order.items.len);
    turns.release(io);
    try group.await(io);
    try testing.expectEqualStrings("bdca", o.order.items);
}

test "one that no longer waits does not keep the turn" {
    const io = testing.io;
    const gpa = testing.allocator;
    var turns: Turns = .{};
    defer turns.deinit(gpa);
    var o: Order = .{ .turns = &turns };
    defer o.order.deinit(gpa);
    try turns.acquire(gpa, io, 1);
    var next = try io.concurrent(Order.run, .{ &o, 9, 'n' });
    try untilWaiting(&turns, 1);
    var gone = try io.concurrent(Order.run, .{ &o, 1, 'g' });
    try untilWaiting(&turns, 2);
    try testing.expectError(error.Canceled, gone.cancel(io));
    turns.release(io);
    try next.await(io);
    try turns.acquire(gpa, io, 1);
    turns.release(io);
    try testing.expectEqualStrings("n", o.order.items);
}

fn yes(_: void) bool {
    return true;
}

const Held = struct {
    turns: *Turns,
    ran: std.atomic.Value(u32) = .init(0),
    began: Io.Event = .unset,
    go: Io.Event = .unset,
    wanted: bool = true,

    fn isWanted(h: *Held) bool {
        return h.wanted;
    }

    fn count(h: *Held) void {
        _ = h.ran.fetchAdd(1, .monotonic);
    }

    fn hold(h: *Held) void {
        h.began.set(testing.io);
        h.go.waitUncancelable(testing.io);
    }

    fn run(h: *Held, size: usize, holds: bool) Io.Cancelable!void {
        if (holds) {
            _ = h.turns.run(testing.allocator, testing.io, size, h, isWanted, hold) catch return error.Canceled;
        } else _ = h.turns.run(testing.allocator, testing.io, size, h, isWanted, count) catch return error.Canceled;
    }

    fn acquire(h: *Held) Io.Cancelable!void {
        h.turns.acquire(testing.allocator, testing.io, 1) catch return error.Canceled;
        h.began.set(testing.io);
        h.turns.release(testing.io);
    }
};

test "what is not wanted any more is not run and the next has its turn" {
    const io = testing.io;
    const gpa = testing.allocator;
    var turns: Turns = .{};
    defer turns.deinit(gpa);
    try turns.acquire(gpa, io, 1);
    var not: Held = .{ .turns = &turns, .wanted = false };
    var next: Held = .{ .turns = &turns };
    var a = try io.concurrent(Held.run, .{ &not, 1, false });
    try untilWaiting(&turns, 1);
    var b = try io.concurrent(Held.run, .{ &next, 2, false });
    try untilWaiting(&turns, 2);
    turns.release(io);
    try a.await(io);
    try b.await(io);
    try testing.expectEqual(@as(u32, 0), not.ran.load(.monotonic));
    try testing.expectEqual(@as(u32, 1), next.ran.load(.monotonic));
}

test "a turn lasts until its work has ended also when nobody waits for it" {
    const io = testing.io;
    const gpa = testing.allocator;
    var turns: Turns = .{};
    defer turns.deinit(gpa);
    var h: Held = .{ .turns = &turns };
    var asked = try io.concurrent(Held.run, .{ &h, 1, true });
    h.began.waitUncancelable(io);
    // Canceled while it works: it goes on to its end.
    var cancel = try io.concurrent(struct {
        fn of(f: *Io.Future(Io.Cancelable!void)) void {
            f.cancel(testing.io) catch {};
        }
    }.of, .{&asked});
    var next: Held = .{ .turns = &turns };
    var waiting = try io.concurrent(Held.acquire, .{&next});
    try untilWaiting(&turns, 1);
    try io.sleep(.fromMilliseconds(200), .awake);
    try testing.expect(!next.began.isSet());
    h.go.set(io);
    cancel.await(io);
    try waiting.await(io);
    try testing.expect(next.began.isSet());
}

/// An empty component, and one with a custom section: other bytes.
const empty_component = "\x00asm\x0d\x00\x01\x00";
const other_component = empty_component ++ "\x00\x02\x01x";

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    tmp: fs.TempDir,
    cache: Cache,
    rt: *runtime.Runtime,

    fn init() !Fixture {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        var tmp = try fs.TempDir.init(testing.io, testing.allocator, "cache");
        const dir = std.mem.trimEnd(u8, try tmp.join(arena.allocator(), ""), "/");
        var why: []const u8 = "";
        const rt = try runtime.Runtime.create(testing.allocator, testing.io, &why);
        return .{ .arena = arena, .tmp = tmp, .cache = .{ .dir = dir }, .rt = rt };
    }

    fn deinit(f: *Fixture) void {
        f.rt.destroy();
        f.tmp.deinit();
        f.arena.deinit();
    }
};

test "a component whose sha256 does not match is not taken" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const wrong = sha256Hex("something else");
    var why: []const u8 = "";
    try testing.expectError(error.Failed, f.cache.compileAndKeep(a, testing.io, f.rt, &wrong, empty_component, &why));
    try testing.expectEqualStrings(sha256_mismatch, why);
    try testing.expectError(error.Failed, f.cache.keep(a, testing.io, &wrong, empty_component, &why));
    try testing.expect(!fs.exists(testing.io, try f.cache.wasmPath(a, &wrong)));
    try testing.expectError(error.Failed, f.cache.compileAndKeep(a, testing.io, f.rt, "abc", empty_component, &why));
}

test "the same hash is compiled once and loaded from the cache after" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const io = testing.io;
    const sha = sha256Hex(empty_component);
    var why: []const u8 = "";
    try f.cache.keep(a, io, &sha, empty_component, &why);
    try testing.expectEqualStrings(empty_component, (try f.cache.kept(a, io, &sha)).?);
    try testing.expect(!try f.cache.hasCompiled(a, io, f.rt, &sha));
    const first = try f.cache.compileAndKeep(a, io, f.rt, &sha, empty_component, &why);
    defer f.rt.freeComponent(first.component);
    try testing.expect(first.compiled);
    try testing.expect(try f.cache.hasCompiled(a, io, f.rt, &sha));
    // Another cache over the same folder: a host started again.
    const again: Cache = .{ .dir = f.cache.dir };
    const loaded = (try again.loadCompiled(a, io, f.rt, &sha)).?;
    f.rt.freeComponent(loaded);
}

const Loading = struct {
    f: *Fixture,
    turns: *Turns,
    bytes: []const u8,
    arena: std.heap.ArenaAllocator,
    done: Io.Event = .unset,
    compiled: ?bool = null,

    fn run(l: *Loading) Io.Cancelable!void {
        defer l.done.set(testing.io);
        const sha = sha256Hex(l.bytes);
        var why: []const u8 = "";
        const got = l.turns.load(testing.allocator, testing.io, l.f.cache, l.arena.allocator(), l.f.rt, &sha, l.bytes, {}, yes, &why) catch return;
        const loaded = got orelse return;
        l.compiled = loaded.compiled;
        l.f.rt.freeComponent(loaded.component);
    }
};

test "compiled code is loaded without a turn" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const gpa = testing.allocator;
    var turns: Turns = .{};
    defer turns.deinit(gpa);
    var before: Loading = .{ .f = &f, .turns = &turns, .bytes = empty_component, .arena = .init(gpa) };
    defer before.arena.deinit();
    try before.run();
    try testing.expectEqual(@as(?bool, true), before.compiled);

    try turns.acquire(gpa, io, 1);
    before.compiled = null;
    try before.run();
    try testing.expectEqual(@as(?bool, false), before.compiled);
    var new: Loading = .{ .f = &f, .turns = &turns, .bytes = other_component, .arena = .init(gpa) };
    defer new.arena.deinit();
    var waiting = try io.concurrent(Loading.run, .{&new});
    try untilWaiting(&turns, 1);
    // Compiled code that is broken is compiled again, in its turn.
    const a = before.arena.allocator();
    const sha = sha256Hex(empty_component);
    const compiled = try f.cache.compiledPath(a, f.rt, &sha);
    fs.removeQuietly(io, compiled);
    try std.Io.Dir.cwd().writeFile(io, .{ .sub_path = compiled, .data = "broken" });
    var again: Loading = .{ .f = &f, .turns = &turns, .bytes = empty_component, .arena = .init(gpa) };
    defer again.arena.deinit();
    var waiting_again = try io.concurrent(Loading.run, .{&again});
    try untilWaiting(&turns, 2);
    try testing.expect(!new.done.isSet() and !again.done.isSet());
    turns.release(io);
    try waiting.await(io);
    try waiting_again.await(io);
    try testing.expectEqual(@as(?bool, true), new.compiled);
    try testing.expectEqual(@as(?bool, true), again.compiled);
}
