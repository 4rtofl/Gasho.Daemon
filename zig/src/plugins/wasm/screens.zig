// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the parts ask of the screens (wasm-host's screens.rs, redraws.rs and asked.rs): the `screen` resource's
//! actions, the redraws of views and contributions, and the views the screens show.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;

pub const max_actions = 100;
pub const max_bytes = 256 << 10;
pub const gather: Io.Duration = .fromMilliseconds(30);
pub const no_permission = "gasho-plugin.json の permissions に、この操作の権限がありません：";
pub const view_closed = "この view は閉じられました。";

/// The actions asked, as JSON texts: the first ones, no more than the limits.
pub const Actions = struct {
    list: std.ArrayList([]u8) = .empty,
    bytes: usize = 0,

    pub fn push(a: *Actions, gpa: Allocator, action: []const u8) Allocator.Error!void {
        const bytes = a.bytes + action.len + 1;
        if (a.list.items.len >= max_actions or bytes >= max_bytes) return;
        const owned = try gpa.dupe(u8, action);
        errdefer gpa.free(owned);
        try a.list.append(gpa, owned);
        a.bytes = bytes;
    }

    pub fn deinit(a: *Actions, gpa: Allocator) void {
        for (a.list.items) |s| gpa.free(s);
        a.list.deinit(gpa);
    }
};

/// The screen of one event: what its handler asks is the answer to the event. Held by the event and the part's
/// resource.
pub const Answer = struct {
    gpa: Allocator,
    mutex: std.atomic.Mutex = .unlocked,
    actions: Actions = .{},
    refs: std.atomic.Value(u32) = .init(1),

    pub fn create(gpa: Allocator) Allocator.Error!*Answer {
        const a = try gpa.create(Answer);
        a.* = .{ .gpa = gpa };
        return a;
    }

    pub fn ref(a: *Answer) *Answer {
        _ = a.refs.fetchAdd(1, .monotonic);
        return a;
    }

    pub fn release(a: *Answer) void {
        if (a.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = a.gpa;
        a.actions.deinit(gpa);
        gpa.destroy(a);
    }

    fn lock(a: *Answer) void {
        while (!a.mutex.tryLock()) std.atomic.spinLoopHint();
    }

    pub fn push(a: *Answer, action: []const u8) Allocator.Error!void {
        a.lock();
        defer a.mutex.unlock();
        try a.actions.push(a.gpa, action);
    }

    /// What was asked so far, copied into `arena`.
    pub fn taken(a: *Answer, arena: Allocator) Allocator.Error![]const []const u8 {
        a.lock();
        defer a.mutex.unlock();
        const out = try arena.alloc([]const u8, a.actions.list.items.len);
        for (out, a.actions.list.items) |*o, s| o.* = try arena.dupe(u8, s);
        return out;
    }
};

/// What is asked of the views' screens once their handlers have answered: told once by view, after a gather.
pub const Later = struct {
    gpa: Allocator,
    io: Io,
    ctx: *anyopaque,
    tell: *const fn (ctx: *anyopaque, instance: []const u8, actions: []const []const u8) void,
    mutex: Io.Mutex = .init,
    asked: std.StringArrayHashMapUnmanaged(Actions) = .empty,
    group: Io.Group = .init,
    /// Longer in a test that counts the messages: there each action is a round trip between the guest and the host.
    gather: Io.Duration = gather,

    pub fn push(l: *Later, instance: []const u8, action: []const u8) !void {
        l.mutex.lockUncancelable(l.io);
        defer l.mutex.unlock(l.io);
        if (l.asked.getPtr(instance)) |a| return a.push(l.gpa, action);
        const key = try l.gpa.dupe(u8, instance);
        var first: Actions = .{};
        first.push(l.gpa, action) catch {};
        l.asked.put(l.gpa, key, first) catch |e| {
            first.deinit(l.gpa);
            l.gpa.free(key);
            return e;
        };
        l.group.concurrent(l.io, telling, .{ l, key }) catch {};
    }

    fn telling(l: *Later, key: []const u8) Io.Cancelable!void {
        try l.io.sleep(l.gather, .awake);
        l.mutex.lockUncancelable(l.io);
        var entry = l.asked.fetchSwapRemove(key) orelse return l.mutex.unlock(l.io);
        l.mutex.unlock(l.io);
        defer {
            entry.value.deinit(l.gpa);
            l.gpa.free(entry.key);
        }
        if (entry.value.list.items.len > 0) l.tell(l.ctx, entry.key, entry.value.list.items);
    }

    pub fn deinit(l: *Later) void {
        l.group.cancel(l.io);
        for (l.asked.keys(), l.asked.values()) |k, *v| {
            v.deinit(l.gpa);
            l.gpa.free(k);
        }
        l.asked.deinit(l.gpa);
    }
};

/// Where a `screen` resource's actions go, and what it may ask.
pub const Screen = struct {
    to: union(enum) {
        answer: *Answer,
        /// The instance is owned by the Screen.
        later: struct { later: *Later, instance: []const u8 },
    },
    /// Owned.
    permissions: []const []const u8,

    pub fn ofEvent(gpa: Allocator, permissions: []const []const u8, answer: *Answer) Allocator.Error!Screen {
        return .{ .permissions = try dupeList(gpa, permissions), .to = .{ .answer = answer.ref() } };
    }

    pub fn ofView(gpa: Allocator, instance: []const u8, later: *Later, permissions: []const []const u8) Allocator.Error!Screen {
        const owned = try gpa.dupe(u8, instance);
        errdefer gpa.free(owned);
        return .{ .permissions = try dupeList(gpa, permissions), .to = .{ .later = .{ .later = later, .instance = owned } } };
    }

    pub fn deinit(s: Screen, gpa: Allocator) void {
        for (s.permissions) |p| gpa.free(p);
        gpa.free(s.permissions);
        switch (s.to) {
            .answer => |a| a.release(),
            .later => |l| gpa.free(l.instance),
        }
    }

    pub fn push(s: Screen, action: []const u8) void {
        switch (s.to) {
            .answer => |a| a.push(action) catch {},
            .later => |l| l.later.push(l.instance, action) catch {},
        }
    }

    pub fn permitted(s: Screen, permission: []const u8) bool {
        for (s.permissions) |p| if (std.mem.eql(u8, p, permission)) return true;
        return false;
    }
};

pub fn dupeList(gpa: Allocator, list: []const []const u8) Allocator.Error![]const []const u8 {
    const out = try gpa.alloc([]const u8, list.len);
    var made: usize = 0;
    errdefer {
        for (out[0..made]) |s| gpa.free(s);
        gpa.free(out);
    }
    for (list) |s| {
        out[made] = try gpa.dupe(u8, s);
        made += 1;
    }
    return out;
}

/// The redraws a plugin asks for: gathered, then told (the contributions first, the views in order).
pub const Redraws = struct {
    gpa: Allocator,
    io: Io,
    ctx: *anyopaque,
    /// Null: the contributions.
    tell: *const fn (ctx: *anyopaque, instance: ?[]const u8) void,
    mutex: Io.Mutex = .init,
    views: std.ArrayList([]u8) = .empty,
    contributions: bool = false,
    gathering: bool = false,
    group: Io.Group = .init,

    pub fn view(r: *Redraws, instance: []const u8) !void {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        var at: usize = 0;
        while (at < r.views.items.len) : (at += 1) {
            switch (std.mem.order(u8, r.views.items[at], instance)) {
                .lt => {},
                .eq => return r.ask(),
                .gt => break,
            }
        }
        const owned = try r.gpa.dupe(u8, instance);
        errdefer r.gpa.free(owned);
        try r.views.insert(r.gpa, at, owned);
        r.ask();
    }

    pub fn contributionsChanged(r: *Redraws) void {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        r.contributions = true;
        r.ask();
    }

    /// Under the lock.
    fn ask(r: *Redraws) void {
        if (r.gathering) return;
        r.gathering = true;
        r.group.concurrent(r.io, telling, .{r}) catch {
            r.gathering = false;
        };
    }

    fn telling(r: *Redraws) Io.Cancelable!void {
        try r.io.sleep(gather, .awake);
        r.mutex.lockUncancelable(r.io);
        var views = r.views;
        const contributions = r.contributions;
        r.views = .empty;
        r.contributions = false;
        r.gathering = false;
        r.mutex.unlock(r.io);
        defer {
            for (views.items) |v| r.gpa.free(v);
            views.deinit(r.gpa);
        }
        if (contributions) r.tell(r.ctx, null);
        for (views.items) |v| r.tell(r.ctx, v);
    }

    pub fn deinit(r: *Redraws) void {
        r.group.cancel(r.io);
        for (r.views.items) |v| r.gpa.free(v);
        r.views.deinit(r.gpa);
    }
};

/// Whether a view was closed, shared by those asked of it.
pub const Flag = struct {
    closed: std.atomic.Value(bool) = .init(false),
    refs: std.atomic.Value(u32) = .init(1),

    pub fn release(f: *Flag, gpa: Allocator) void {
        if (f.refs.fetchSub(1, .acq_rel) == 1) gpa.destroy(f);
    }
};

/// A view that was asked for.
pub const AskedView = struct {
    plugin: []const u8,
    instance: []const u8,
    flag: *Flag,

    pub fn closed(v: AskedView) bool {
        return v.flag.closed.load(.seq_cst);
    }

    pub fn deinit(v: AskedView, gpa: Allocator) void {
        gpa.free(v.plugin);
        gpa.free(v.instance);
        v.flag.release(gpa);
    }
};

/// The views the screens show: what a plugin.view.close ends, and what was left of an earlier connection.
pub const AskedViews = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    views: std.StringArrayHashMapUnmanaged(Known) = .empty,
    connection: u64 = 0,

    const Known = struct { flag: *Flag, connection: u64, split: usize };

    /// "plugin\0instance".
    fn keyOf(a: *AskedViews, plugin: []const u8, instance: []const u8) Allocator.Error![]u8 {
        return std.mem.concat(a.gpa, u8, &.{ plugin, "\x00", instance });
    }

    pub fn ask(a: *AskedViews, plugin: []const u8, instance: []const u8) Allocator.Error!AskedView {
        const p = try a.gpa.dupe(u8, plugin);
        errdefer a.gpa.free(p);
        const i = try a.gpa.dupe(u8, instance);
        errdefer a.gpa.free(i);
        const key = try a.keyOf(plugin, instance);
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        const found = a.views.getOrPut(a.gpa, key) catch |e| {
            a.gpa.free(key);
            return e;
        };
        if (found.found_existing) {
            a.gpa.free(key);
        } else {
            const flag = try a.gpa.create(Flag);
            flag.* = .{};
            found.value_ptr.* = .{ .flag = flag, .connection = 0, .split = plugin.len };
        }
        found.value_ptr.connection = a.connection;
        _ = found.value_ptr.flag.refs.fetchAdd(1, .monotonic);
        return .{ .plugin = p, .instance = i, .flag = found.value_ptr.flag };
    }

    pub fn close(a: *AskedViews, plugin: []const u8, instance: []const u8) void {
        const key = a.keyOf(plugin, instance) catch return;
        defer a.gpa.free(key);
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        const e = a.views.fetchSwapRemove(key) orelse return;
        e.value.flag.closed.store(true, .seq_cst);
        e.value.flag.release(a.gpa);
        a.gpa.free(e.key);
    }

    /// A new connection to the hub: its number.
    pub fn connected(a: *AskedViews) u64 {
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        a.connection += 1;
        return a.connection;
    }

    pub const Left = struct { plugin: []const u8, instance: []const u8 };

    /// The views asked for only before the connection `connection`, when it is still the current one (in `arena`).
    pub fn left(a: *AskedViews, arena: Allocator, connection: u64) Allocator.Error![]const Left {
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        var out: std.ArrayList(Left) = .empty;
        if (a.connection != connection) return out.items;
        for (a.views.keys(), a.views.values()) |k, v| {
            if (v.connection >= connection) continue;
            try out.append(arena, .{
                .plugin = try arena.dupe(u8, k[0..v.split]),
                .instance = try arena.dupe(u8, k[v.split + 1 ..]),
            });
        }
        return out.items;
    }

    pub fn deinit(a: *AskedViews) void {
        for (a.views.keys(), a.views.values()) |k, v| {
            a.gpa.free(k);
            v.flag.release(a.gpa);
        }
        a.views.deinit(a.gpa);
    }
};

const testing = std.testing;

test "a handler that asks without end is answered with the first of it" {
    const gpa = testing.allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    {
        const answer = try Answer.create(gpa);
        defer answer.release();
        for (0..1000) |n| try answer.push(try std.fmt.allocPrint(a, "{d}", .{n}));
        const taken = try answer.taken(a);
        try testing.expectEqual(@as(usize, 100), taken.len);
        for (taken, 0..) |t, n| try testing.expectEqual(n, try std.fmt.parseInt(usize, t, 10));
    }
    const answer = try Answer.create(gpa);
    defer answer.release();
    const large = try a.alloc(u8, (100 << 10) + 2);
    @memset(large, 'a');
    large[0] = '"';
    large[large.len - 1] = '"';
    for (0..10) |_| try answer.push(large);
    try answer.push("\"small\"");
    const taken = try answer.taken(a);
    try testing.expectEqual(@as(usize, 3), taken.len);
    try testing.expectEqualStrings("\"small\"", taken[2]);
    var total: usize = 2;
    for (taken) |t| total += t.len + 1;
    try testing.expect(total <= max_bytes);
}

const Told = struct {
    mutex: Io.Mutex = .init,
    all: std.ArrayList([]u8) = .empty,

    fn add(t: *Told, text: []u8) void {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        t.all.append(testing.allocator, text) catch testing.allocator.free(text);
    }

    fn actions(ctx: *anyopaque, instance: []const u8, list: []const []const u8) void {
        const t: *Told = @ptrCast(@alignCast(ctx));
        const joined = std.mem.join(testing.allocator, ",", list) catch return;
        defer testing.allocator.free(joined);
        t.add(std.fmt.allocPrint(testing.allocator, "{s}:{s}", .{ instance, joined }) catch return);
    }

    fn redraw(ctx: *anyopaque, instance: ?[]const u8) void {
        const t: *Told = @ptrCast(@alignCast(ctx));
        t.add(testing.allocator.dupe(u8, instance orelse "contributions") catch return);
    }

    /// What was told since the last take, sorted when `sort`, joined by spaces.
    fn take(t: *Told, buf: []u8, sort: bool) []const u8 {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        if (sort) std.mem.sort([]u8, t.all.items, {}, struct {
            fn less(_: void, a: []u8, b: []u8) bool {
                return std.mem.lessThan(u8, a, b);
            }
        }.less);
        var w: std.Io.Writer = .fixed(buf);
        for (t.all.items, 0..) |s, i| {
            w.print("{s}{s}", .{ if (i > 0) " " else "", s }) catch {};
            testing.allocator.free(s);
        }
        t.all.clearRetainingCapacity();
        return w.buffered();
    }

    fn count(t: *Told) usize {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        return t.all.items.len;
    }

    fn deinit(t: *Told) void {
        for (t.all.items) |s| testing.allocator.free(s);
        t.all.deinit(testing.allocator);
    }
};

fn pause(ms: i64) !void {
    try testing.io.sleep(.fromMilliseconds(ms), .awake);
}

test "what is asked later is told once by view" {
    var told: Told = .{};
    defer told.deinit();
    var later: Later = .{ .gpa = testing.allocator, .io = testing.io, .ctx = &told, .tell = Told.actions };
    defer later.deinit();
    try later.push("a", "1");
    try later.push("b", "2");
    try later.push("a", "3");
    try testing.expectEqual(@as(usize, 0), told.count());
    try pause(150);
    var buf: [256]u8 = undefined;
    try testing.expectEqualStrings("a:1,3 b:2", told.take(&buf, true));
    try later.push("a", "4");
    try pause(300);
    try testing.expectEqualStrings("a:4", told.take(&buf, false));
}

test "what is asked again and again is told once and the last one always is" {
    var told: Told = .{};
    defer told.deinit();
    var r: Redraws = .{ .gpa = testing.allocator, .io = testing.io, .ctx = &told, .tell = Told.redraw };
    defer r.deinit();
    for (0..1000) |_| {
        try r.view("v2");
        r.contributionsChanged();
        try r.view("v1");
    }
    try pause(200);
    var buf: [256]u8 = undefined;
    const first = told.take(&buf, false);
    // A slow machine may gather more than once while it is asked, but each gathering tells each only once.
    try testing.expect(std.mem.startsWith(u8, first, "contributions v1 v2"));
    try r.view("v2");
    try pause(200);
    try testing.expectEqualStrings("v2", told.take(&buf, false));
    try pause(100);
    try testing.expectEqual(@as(usize, 0), told.count());
}

test "what is asked without a pause is told all along" {
    var told: Told = .{};
    defer told.deinit();
    var r: Redraws = .{ .gpa = testing.allocator, .io = testing.io, .ctx = &told, .tell = Told.redraw };
    defer r.deinit();
    for (0..100) |_| {
        try r.view("v1");
        try pause(10);
    }
    const n = told.count();
    try testing.expect(n >= 10 and n <= 40);
}

test "a close ends what was asked before it and not what is asked after" {
    var views: AskedViews = .{ .gpa = testing.allocator, .io = testing.io };
    defer views.deinit();
    const gpa = testing.allocator;
    const first = try views.ask("p", "i");
    defer first.deinit(gpa);
    const other = try views.ask("p", "j");
    defer other.deinit(gpa);
    const elsewhere = try views.ask("q", "i");
    defer elsewhere.deinit(gpa);
    views.close("p", "i");
    const after = try views.ask("p", "i");
    defer after.deinit(gpa);
    try testing.expect(first.closed());
    try testing.expect(!other.closed());
    try testing.expect(!elsewhere.closed());
    try testing.expect(!after.closed());
}

test "what is left was asked for only before the connection" {
    var views: AskedViews = .{ .gpa = testing.allocator, .io = testing.io };
    defer views.deinit();
    const gpa = testing.allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    _ = views.connected();
    (try views.ask("p", "old")).deinit(gpa);
    (try views.ask("p", "both")).deinit(gpa);
    const second = views.connected();
    (try views.ask("p", "both")).deinit(gpa);
    const left = try views.left(a, second);
    try testing.expectEqual(@as(usize, 1), left.len);
    try testing.expectEqualStrings("p", left[0].plugin);
    try testing.expectEqualStrings("old", left[0].instance);
    _ = views.connected();
    try testing.expectEqual(@as(usize, 0), (try views.left(a, second)).len);
}
