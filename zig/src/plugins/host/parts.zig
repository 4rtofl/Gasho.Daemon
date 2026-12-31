// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The hub parts that run, one instance each, as gasho-daemon runs the daemon parts (plugin-host/src/parts.rs).
//! gasho-hub starts one with plugin.start, which names its component's file and SHA-256; it is read, checked, compiled
//! (or its compiled code loaded from the cache) and started: lifecycle.init, then lifecycle.run. A plugin.start of
//! another SHA-256 starts the new version beside the old one, which takes the calls until the new one runs and then
//! answers those it took (for at most drain) before it is stopped. A part that traps (past a limit, or a bug of its
//! own) is failed with why and started again later; the others go on.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const BaseWhy = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const api = @import("../wasm/api.zig");
const cache = @import("../wasm/cache.zig");
const core_mod = @import("../wasm/core.zig");
const runtime = @import("../wasm/runtime.zig");
const screens = @import("../wasm/screens.zig");
const tree = @import("../wasm/tree.zig");
const values = @import("../wasm/values.zig");
const views = @import("../wasm/views.zig");
const wit = @import("../wasm/wit.zig");
const why_mod = @import("../wasm/why.zig");
const Why = why_mod.Why;
const imports = @import("imports.zig");
const World = @import("world.zig").World;
const say = @import("say.zig").say;

/// A part that ends this many times within the window is not started again (until a plugin.start changes it).
pub const max_crashes = 5;
const crash_window_ms = 10 * 60 * 1000;
const backoff_ms = 1000;
const max_backoff_ms = 60_000;
/// How long `stop` may take.
const stop_ms = 5000;
/// How long an old version keeps answering the calls it took, once a new one runs.
const drain_ms = 130_000;
/// How long a view's render and contributions may take, and a handler: gasho-hub waits a little longer.
const render_wait_ms = 10_000;
const event_wait_ms = 61_000;
/// The most a component may be, in bytes.
const max_component = 64 << 20;

pub const not_running = "このプラグインの hub part は動いていません。";
pub const no_view = "この view はありません。開き直してください。";
pub const stopped = "プラグインが止まりました。";
const too_many_crashes = "10分間に5回止まったので、起動し直すのをやめました。";
pub const failed_text = "処理に失敗しました。詳しくは、Gasho サーバーのログを見てください。";
const lifecycle_iface = "gasho:plugin/lifecycle";
const methods_iface = "gasho:plugin/methods";

/// Where the messages to gasho-hub go.
pub const Sender = struct {
    ctx: *anyopaque,
    send: *const fn (ctx: *anyopaque, m: protocol.PluginHostToHub) void,
};

/// A hub part to run (plugin.start). All of it is in its arena.
pub const Start = struct {
    arena: std.heap.ArenaAllocator,
    plugin: []const u8,
    version: []const u8,
    api: []const u8,
    sha256: []const u8,
    path: []const u8,
    data_dir: []const u8,
    settings: json.Value,
    shared: json.Value,
    /// Those of gasho-plugin.json.
    permissions: []const []const u8,

    pub const Fields = struct {
        plugin: []const u8,
        version: []const u8,
        api: []const u8,
        sha256: []const u8,
        path: []const u8,
        data_dir: []const u8,
        settings: json.Value = json.empty_object,
        shared: json.Value = json.empty_object,
        permissions: []const []const u8 = &.{},
    };

    pub fn create(gpa: Allocator, f: Fields) Allocator.Error!*Start {
        const s = try gpa.create(Start);
        errdefer gpa.destroy(s);
        s.arena = .init(gpa);
        errdefer s.arena.deinit();
        const a = s.arena.allocator();
        const permissions = try a.alloc([]const u8, f.permissions.len);
        for (permissions, f.permissions) |*to, from| to.* = try a.dupe(u8, from);
        s.plugin = try a.dupe(u8, f.plugin);
        s.version = try a.dupe(u8, f.version);
        s.api = try a.dupe(u8, f.api);
        s.sha256 = try a.dupe(u8, f.sha256);
        s.path = try a.dupe(u8, f.path);
        s.data_dir = try a.dupe(u8, f.data_dir);
        s.settings = try runtime.copy(a, f.settings);
        s.shared = try runtime.copy(a, f.shared);
        s.permissions = permissions;
        return s;
    }

    pub fn fields(s: *const Start) Fields {
        return .{
            .plugin = s.plugin,
            .version = s.version,
            .api = s.api,
            .sha256 = s.sha256,
            .path = s.path,
            .data_dir = s.data_dir,
            .settings = s.settings,
            .shared = s.shared,
            .permissions = s.permissions,
        };
    }

    pub fn clone(s: *const Start, gpa: Allocator) Allocator.Error!*Start {
        return create(gpa, s.fields());
    }

    pub fn destroy(s: *Start) void {
        const gpa = s.arena.child_allocator;
        s.arena.deinit();
        gpa.destroy(s);
    }
};

/// `shared` with `key` set to `value`, or removed (in `arena`).
fn withKey(arena: Allocator, shared: json.Value, key: []const u8, value: ?json.Value) Allocator.Error!json.Value {
    var out = json.empty_object;
    if (shared == .object) {
        for (shared.object.keys(), shared.object.values()) |k, v| {
            if (value == null and std.mem.eql(u8, k, key)) continue;
            try json.put(arena, &out, k, v);
        }
    }
    if (value) |v| try json.put(arena, &out, key, v);
    return out;
}

const Change = struct { key: []const u8, value: ?json.Value };

/// The keys of `now` whose values are not those of `was`, and those gone.
pub fn changedKeys(arena: Allocator, was: json.Value, now: json.Value) Allocator.Error![]const Change {
    var out: std.ArrayList(Change) = .empty;
    if (now == .object) for (now.object.keys(), now.object.values()) |k, v| {
        if (was.get(k)) |old| if (old.eql(v)) continue;
        try out.append(arena, .{ .key = k, .value = v });
    };
    if (was == .object) for (was.object.keys()) |k| {
        if (now.get(k) == null) try out.append(arena, .{ .key = k, .value = null });
    };
    return out.items;
}

/// Why a call failed: for the person (`user`), or to log.
pub const Fail = struct {
    @"error": []const u8,
    user: bool = true,

    /// What the person sees: an internal failure is logged.
    pub fn visible(f: Fail) []const u8 {
        if (f.user) return f.@"error";
        say("plugin: {s}", .{f.@"error"});
        return failed_text;
    }

    /// Of a plugin-error value.
    fn of(arena: Allocator, e: json.Value) Allocator.Error!Fail {
        const tag = json.Value.asString(e.get("tag")) orelse "";
        const val = json.Value.asString(e.get("val")) orelse "";
        return .{ .@"error" = try arena.dupe(u8, val), .user = std.mem.eql(u8, tag, "user") };
    }
};

/// An answer of gasho-hub being waited for.
pub const Waiter = struct {
    /// What the answer is copied into.
    arena: Allocator,
    done: Io.Event = .unset,
    result: ?json.Value = null,
    @"error": ?[]const u8 = null,

    /// False when no answer came in `ms`.
    pub fn wait(w: *Waiter, io: Io, ms: u64) Io.Cancelable!bool {
        w.done.waitTimeout(io, timeout(ms)) catch |e| switch (e) {
            error.Timeout => return false,
            error.Canceled => return error.Canceled,
        };
        return true;
    }
};

fn timeout(ms: u64) Io.Timeout {
    return .{ .duration = .{ .raw = .fromMilliseconds(@intCast(ms)), .clock = .awake } };
}

/// A part that runs.
pub const Part = struct {
    parts: *HubParts,
    refs: std.atomic.Value(u32) = .init(1),
    /// All in `arena`.
    arena: std.heap.ArenaAllocator,
    id: []const u8,
    sha256: []const u8,
    data_dir: []const u8,
    revision: u32 = 1,
    /// Guards start, options and next_option.
    mutex: Io.Mutex = .init,
    /// What it was last told of its plugin.start.
    start: *Start,
    options: std.AutoHashMapUnmanaged(u64, imports.CallOptions) = .empty,
    next_option: u64 = 0,
    inst: ?*runtime.Instance = null,
    core: core_mod.Core,
    ui: views.Ui,
    redraws: screens.Redraws,
    later: screens.Later,
    /// The answers it owes.
    owed: std.atomic.Value(u32) = .init(0),
    stopping: std.atomic.Value(bool) = .init(false),
    /// Why it ended, once `ended` is set.
    why: []const u8 = stopped,
    ended: Io.Event = .unset,

    pub fn io(p: *const Part) Io {
        return p.parts.io;
    }

    pub fn gpa(p: *const Part) Allocator {
        return p.parts.gpa;
    }

    /// Takes `start` (also when it fails).
    pub fn create(parts: *HubParts, start: *Start) Allocator.Error!*Part {
        const g = parts.gpa;
        errdefer start.destroy();
        const p = try g.create(Part);
        errdefer g.destroy(p);
        var arena: std.heap.ArenaAllocator = .init(g);
        errdefer arena.deinit();
        const a = arena.allocator();
        const id = try a.dupe(u8, start.plugin);
        const sha = try a.dupe(u8, start.sha256);
        const data_dir = try a.dupe(u8, start.data_dir);
        p.* = .{
            .parts = parts,
            .arena = arena,
            .id = id,
            .sha256 = sha,
            .data_dir = data_dir,
            .start = start,
            .core = .init(g),
            .ui = undefined,
            .redraws = .{ .gpa = g, .io = parts.io, .ctx = p, .tell = tellRedraw },
            .later = .{ .gpa = g, .io = parts.io, .ctx = p, .tell = tellScreen },
        };
        p.ui = .{ .gpa = g, .io = parts.io, .inst = undefined, .core = &p.core, .revision = 1 };
        return p;
    }

    pub fn ref(p: *Part) *Part {
        _ = p.refs.fetchAdd(1, .monotonic);
        return p;
    }

    pub fn release(p: *Part) void {
        if (p.refs.fetchSub(1, .acq_rel) != 1) return;
        const g = p.gpa();
        // The instance first: no request comes of it any more.
        if (p.inst) |i| i.destroy();
        p.redraws.deinit();
        p.later.deinit();
        p.ui.deinit();
        p.core.deinit();
        var o = p.options.valueIterator();
        while (o.next()) |v| v.deinit(g);
        p.options.deinit(g);
        p.start.destroy();
        p.arena.deinit();
        g.destroy(p);
    }

    /// Keeps a shared value the Gasho server took.
    pub fn keepShared(p: *Part, key: []const u8, value: json.Value) !void {
        p.mutex.lockUncancelable(p.io());
        defer p.mutex.unlock(p.io());
        const next = try p.start.clone(p.gpa());
        errdefer next.destroy();
        next.shared = try runtime.copy(next.arena.allocator(), try withKey(next.arena.allocator(), next.shared, key, value));
        p.start.destroy();
        p.start = next;
    }

    /// Issues lifecycle.changed.
    fn changed(p: *Part, what: []const u8, key: ?[]const u8) void {
        const inst = p.inst orelse return;
        const args = [_]json.Value{ .{ .string = what }, if (key) |k| .{ .string = k } else .null };
        const call = inst.call(lifecycle_iface, "changed", &args, runtime.render_limit_ms, null) catch return;
        // Its answer says nothing: a trap ends the instance.
        call.release();
    }

    /// Tells it what changed in its plugin.start: its version, its permissions, its settings, its shared values.
    /// `was` is what it was told before; `now` is taken as it is now.
    fn tell(p: *Part, was: *const Start, now: *const Start) !void {
        var arena: std.heap.ArenaAllocator = .init(p.gpa());
        defer arena.deinit();
        const a = arena.allocator();
        const settings_changed = !was.settings.eql(now.settings);
        const shared = try changedKeys(a, was.shared, now.shared);
        {
            const next = try now.clone(p.gpa());
            p.mutex.lockUncancelable(p.io());
            defer p.mutex.unlock(p.io());
            p.start.destroy();
            p.start = next;
        }
        if (settings_changed) p.changed("settings", null);
        for (shared) |c| p.changed("shared", c.key);
    }

    /// plugin.settings.
    fn tellSettings(p: *Part, settings: json.Value) !void {
        {
            p.mutex.lockUncancelable(p.io());
            defer p.mutex.unlock(p.io());
            if (p.start.settings.eql(settings)) return;
            const next = try p.start.clone(p.gpa());
            next.settings = runtime.copy(next.arena.allocator(), settings) catch |e| {
                next.destroy();
                return e;
            };
            p.start.destroy();
            p.start = next;
        }
        p.changed("settings", null);
    }

    /// plugin.shared.
    fn tellShared(p: *Part, key: []const u8, value: ?json.Value) !void {
        {
            p.mutex.lockUncancelable(p.io());
            defer p.mutex.unlock(p.io());
            const next = try p.start.clone(p.gpa());
            const a = next.arena.allocator();
            next.shared = runtime.copy(a, withKey(a, next.shared, key, value) catch next.shared) catch |e| {
                next.destroy();
                return e;
            };
            p.start.destroy();
            p.start = next;
        }
        p.changed("shared", key);
    }

    /// Why it no longer answers, once it has said.
    fn whyEnded(p: *Part, arena: Allocator) []const u8 {
        p.ended.waitTimeout(p.io(), timeout(2000)) catch return stopped;
        return arena.dupe(u8, p.why) catch stopped;
    }

    /// Waits until it owes no answer, for at most `ms`.
    fn drained(p: *Part, ms: u64) Io.Cancelable!void {
        const from = Io.Clock.awake.now(p.io());
        while (p.owed.load(.seq_cst) > 0) {
            if (from.untilNow(p.io(), .awake).toMilliseconds() >= ms) return;
            try p.io().sleep(.fromMilliseconds(10), .awake);
        }
    }

    /// lifecycle.stop, then the instance is closed.
    fn stop(p: *Part) void {
        if (p.stopping.swap(true, .seq_cst)) return;
        const inst = p.inst orelse return;
        if (!p.ended.isSet()) {
            if (inst.call(lifecycle_iface, "stop", &.{}, stop_ms, null)) |call| {
                const old = p.io().swapCancelProtection(.blocked);
                defer _ = p.io().swapCancelProtection(old);
                call.waitTimeout(p.io(), stop_ms) catch {};
                call.release();
            } else |_| {}
        }
        inst.close();
    }
};

fn tellRedraw(ctx: *anyopaque, instance: ?[]const u8) void {
    const p: *Part = @ptrCast(@alignCast(ctx));
    p.parts.send(if (instance) |i|
        .{ .@"plugin.view.invalidate" = .{ .instance = i, .plugin = p.id } }
    else
        .{ .@"plugin.view.refresh" = .{ .plugin = p.id } });
}

fn screenActions(arena: Allocator, texts: []const []const u8) ![]const protocol.PluginScreenAction {
    var list: json.Array = .empty;
    for (texts) |t| try list.append(arena, try json.parse(arena, try arena.dupe(u8, t)));
    return protocol.fromJson([]const protocol.PluginScreenAction, arena, .{ .array = list });
}

fn tellScreen(ctx: *anyopaque, instance: []const u8, actions: []const []const u8) void {
    const p: *Part = @ptrCast(@alignCast(ctx));
    var arena: std.heap.ArenaAllocator = .init(p.gpa());
    defer arena.deinit();
    const parsed = screenActions(arena.allocator(), actions) catch |e| {
        say("plugin {s}: what it asks of a screen cannot be told: {t}", .{ p.id, e });
        return;
    };
    p.parts.send(.{ .@"plugin.view.screen" = .{ .actions = parsed, .instance = instance, .plugin = p.id } });
}

const Failed = struct {
    sha: []const u8,
    @"error": []const u8,
};

const Slot = struct {
    serial: u64,
    start: *Start,
    /// The part taking the calls (a ref).
    part: ?*Part = null,
    /// The SHA-256 being started (owned).
    starting: ?[]u8 = null,
    /// Why a version failed (owned).
    failed: ?Failed = null,
    crashes: std.ArrayList(Io.Timestamp) = .empty,
    backoff: u64 = backoff_ms,
    /// Counts the restarts asked for: a later one, or a start, ends an earlier one's wait.
    restart: u64 = 0,

    fn setStarting(s: *Slot, gpa: Allocator, sha: ?[]const u8) Allocator.Error!void {
        const next: ?[]u8 = if (sha) |x| try gpa.dupe(u8, x) else null;
        if (s.starting) |x| gpa.free(x);
        s.starting = next;
    }

    fn isStarting(s: *const Slot, sha: []const u8) bool {
        return if (s.starting) |x| std.mem.eql(u8, x, sha) else false;
    }

    fn setFailed(s: *Slot, gpa: Allocator, failed: ?Failed) Allocator.Error!void {
        const next: ?Failed = if (failed) |f| blk: {
            const sha = try gpa.dupe(u8, f.sha);
            errdefer gpa.free(sha);
            break :blk .{ .sha = sha, .@"error" = try gpa.dupe(u8, f.@"error") };
        } else null;
        if (s.failed) |f| {
            gpa.free(f.sha);
            gpa.free(f.@"error");
        }
        s.failed = next;
    }

    /// Takes the part off the slot (to stop it).
    fn halt(s: *Slot, gpa: Allocator) ?*Part {
        s.restart += 1;
        s.setStarting(gpa, null) catch {};
        const p = s.part;
        s.part = null;
        return p;
    }

    fn destroy(s: *Slot, gpa: Allocator) void {
        s.setStarting(gpa, null) catch {};
        s.setFailed(gpa, null) catch {};
        s.crashes.deinit(gpa);
        s.start.destroy();
        if (s.part) |p| p.release();
        gpa.destroy(s);
    }
};

/// What is asked of a part's views, waited for by the asker and done by a task.
const Job = struct {
    gpa: Allocator,
    refs: std.atomic.Value(u32) = .init(2),
    arena: std.heap.ArenaAllocator,
    done: Io.Event = .unset,
    part: *Part,
    ok: json.Value = .null,
    fail: ?Fail = null,
    /// Of the view it draws: whether it was closed.
    flag: ?*screens.Flag = null,

    fn create(part: *Part) Allocator.Error!*Job {
        const j = try part.gpa().create(Job);
        j.* = .{ .gpa = part.gpa(), .arena = .init(part.gpa()), .part = part.ref() };
        return j;
    }

    fn release(j: *Job) void {
        if (j.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = j.gpa;
        if (j.flag) |f| f.release(gpa);
        j.arena.deinit();
        gpa.destroy(j);
    }

    /// The answer of an error of the views' calls.
    fn failOf(j: *Job, e: views.Error, why: BaseWhy) Fail {
        const a = j.arena.allocator();
        return switch (e) {
            error.Failed, error.Trapped => .{ .@"error" = a.dupe(u8, why.text) catch stopped },
            error.Closed => .{ .@"error" = j.part.whyEnded(a) },
            error.OutOfMemory => .{ .@"error" = "OutOfMemory", .user = false },
            error.Canceled => .{ .@"error" = stopped },
        };
    }

    /// The task's end.
    fn finish(j: *Job) void {
        const io = j.part.io();
        const p = j.part;
        j.done.set(io);
        j.release();
        p.release();
    }
};

pub const HubParts = struct {
    gpa: Allocator,
    io: Io,
    cache_dir: []const u8,
    sender: Sender,
    world: World = .{},
    /// Guards rt and rt_error.
    engine_mutex: Io.Mutex = .init,
    rt: ?*runtime.Runtime = null,
    rt_error: ?[]const u8 = null,
    /// Whose component is compiled.
    turns: cache.Turns = .{},
    /// The views the screens show, whether their parts run or not.
    asked: screens.AskedViews,
    mutex: Io.Mutex = .init,
    slots: std.StringArrayHashMapUnmanaged(*Slot) = .empty,
    serial: u64 = 0,
    closed: bool = false,
    asks: std.StringHashMapUnmanaged(*Waiter) = .empty,
    next_ask: u64 = 0,
    /// Orders the plugin.status messages.
    status_mutex: Io.Mutex = .init,
    group: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, cache_dir: []const u8, sender: Sender) Allocator.Error!*HubParts {
        const h = try gpa.create(HubParts);
        h.* = .{ .gpa = gpa, .io = io, .cache_dir = cache_dir, .sender = sender, .asked = .{ .gpa = gpa, .io = io } };
        return h;
    }

    /// Stops the tasks and frees what there is. `stopAll` first.
    pub fn destroy(h: *HubParts) void {
        const gpa = h.gpa;
        h.stopAll();
        h.group.cancel(h.io);
        for (h.slots.keys(), h.slots.values()) |k, s| {
            s.destroy(gpa);
            gpa.free(k);
        }
        h.slots.deinit(gpa);
        h.asks.deinit(gpa);
        h.asked.deinit();
        h.turns.deinit(gpa);
        h.world.deinit();
        if (h.rt) |rt| rt.destroy();
        if (h.rt_error) |e| gpa.free(e);
        gpa.destroy(h);
    }

    pub fn send(h: *HubParts, m: protocol.PluginHostToHub) void {
        h.sender.send(h.sender.ctx, m);
    }

    fn spawn(h: *HubParts, comptime func: anytype, args: std.meta.ArgsTuple(@TypeOf(func))) bool {
        h.group.concurrent(h.io, func, args) catch |e| {
            say("a task could not be started: {t}", .{e});
            return false;
        };
        return true;
    }

    /// The engine, made once; why not (in `arena`) when it cannot be.
    fn engine(h: *HubParts, arena: Allocator, why: *[]const u8) !*runtime.Runtime {
        h.engine_mutex.lockUncancelable(h.io);
        defer h.engine_mutex.unlock(h.io);
        if (h.rt) |rt| return rt;
        if (h.rt_error == null) {
            var said: []const u8 = "";
            if (runtime.Runtime.create(h.gpa, h.io, &said)) |rt| {
                h.rt = rt;
                return rt;
            } else |e| {
                if (e != error.Failed) said = @errorName(e);
                h.rt_error = try std.fmt.allocPrint(h.gpa, "wasmtime を用意できませんでした：{s}", .{said});
            }
        }
        why.* = try arena.dupe(u8, h.rt_error.?);
        return error.Failed;
    }

    /// What runs, for plugin.status (in `arena`).
    pub fn status(h: *HubParts, arena: Allocator) Allocator.Error![]const protocol.DaemonPluginStatus {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        const out = try arena.alloc(protocol.DaemonPluginStatus, h.slots.count());
        for (out, h.slots.values()) |*o, s| {
            var st: protocol.DaemonPluginStatus = .{
                .id = try arena.dupe(u8, s.start.plugin),
                .sha256 = try arena.dupe(u8, s.start.sha256),
                .state = .stopped,
            };
            if (s.part) |p| {
                st.state = .running;
                st.sha256 = try arena.dupe(u8, p.sha256);
            } else if (s.failed) |f| {
                st.state = .failed;
                st.@"error" = try arena.dupe(u8, f.@"error");
                st.sha256 = try arena.dupe(u8, f.sha);
            }
            o.* = st;
        }
        return out;
    }

    /// What runs changed: plugin.status, whole.
    fn changed(h: *HubParts) void {
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        h.status_mutex.lockUncancelable(h.io);
        defer h.status_mutex.unlock(h.io);
        const plugins = h.status(arena.allocator()) catch return;
        h.send(.{ .@"plugin.status" = .{ .plugins = plugins } });
    }

    /// plugin.start: runs the part, or a new version of it, or takes what changed of the one that runs.
    pub fn start(h: *HubParts, fields: Start.Fields) !void {
        const gpa = h.gpa;
        var serial: u64 = 0;
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            if (h.closed) return;
            const made = try Start.create(gpa, fields);
            var fresh = false;
            const slot = h.slots.get(fields.plugin) orelse blk: {
                errdefer made.destroy();
                const s = try gpa.create(Slot);
                errdefer gpa.destroy(s);
                const key = try gpa.dupe(u8, fields.plugin);
                errdefer gpa.free(key);
                h.serial += 1;
                s.* = .{ .serial = h.serial, .start = made };
                try h.slots.put(gpa, key, s);
                fresh = true;
                break :blk s;
            };
            // What the slot held before this one.
            const was = if (fresh) null else slot.start;
            slot.start = made;
            defer if (was) |w| w.destroy();
            if (slot.part) |p| if (std.mem.eql(u8, p.sha256, made.sha256)) {
                // Another version was starting: it does not run any more. `was` was for that one, not for the one that
                // runs: what that one was told is held by it.
                const other = slot.starting != null;
                try slot.setStarting(gpa, null);
                if (other) {
                    const told = blk: {
                        p.mutex.lockUncancelable(h.io);
                        defer p.mutex.unlock(h.io);
                        break :blk try p.start.clone(gpa);
                    };
                    defer told.destroy();
                    try p.tell(told, made);
                } else if (was) |w| try p.tell(w, made);
                return;
            };
            if (slot.isStarting(made.sha256)) return;
            // A version that failed is not started again by the same plugin.start (it waits for its restart, or for
            // another version).
            if (slot.part == null) if (slot.failed) |f| if (std.mem.eql(u8, f.sha, made.sha256)) return;
            // Another version (or none ran): started anew, with no crashes counted.
            try slot.setFailed(gpa, null);
            slot.crashes.clearRetainingCapacity();
            slot.backoff = backoff_ms;
            slot.restart += 1;
            serial = slot.serial;
        }
        h.launch(fields.plugin, serial);
        h.changed();
    }

    /// The slot of `id` and `serial`. Under the lock.
    fn slotOf(h: *HubParts, id: []const u8, serial: u64) ?*Slot {
        const s = h.slots.get(id) orelse return null;
        return if (s.serial == serial) s else null;
    }

    fn partRef(h: *HubParts, plugin: []const u8) ?*Part {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        const s = h.slots.get(plugin) orelse return null;
        return if (s.part) |p| p.ref() else null;
    }

    /// plugin.settings.
    pub fn settings(h: *HubParts, plugin: []const u8, value: json.Value) !void {
        const p = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slots.get(plugin) orelse return;
            const next = try s.start.clone(h.gpa);
            next.settings = runtime.copy(next.arena.allocator(), value) catch |e| {
                next.destroy();
                return e;
            };
            s.start.destroy();
            s.start = next;
            break :blk if (s.part) |p| p.ref() else null;
        };
        const part = p orelse return;
        defer part.release();
        try part.tellSettings(value);
    }

    /// plugin.shared.
    pub fn shared(h: *HubParts, plugin: []const u8, key: []const u8, value: ?json.Value) !void {
        const p = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slots.get(plugin) orelse return;
            const next = try s.start.clone(h.gpa);
            const a = next.arena.allocator();
            next.shared = runtime.copy(a, withKey(a, next.shared, key, value) catch next.shared) catch |e| {
                next.destroy();
                return e;
            };
            s.start.destroy();
            s.start = next;
            break :blk if (s.part) |p| p.ref() else null;
        };
        const part = p orelse return;
        defer part.release();
        try part.tellShared(key, value);
    }

    /// The lists of `daemons` changed: every part is told.
    pub fn changedAll(h: *HubParts, what: []const u8) void {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        for (h.slots.values()) |s| if (s.part) |p| p.changed(what, null);
    }

    fn stopTask(p: *Part) Io.Cancelable!void {
        defer p.release();
        p.stop();
    }

    /// Stops it in a task; takes the ref.
    fn stopLater(h: *HubParts, p: *Part) void {
        if (!h.spawn(stopTask, .{p})) stopTask(p) catch {};
    }

    /// An old version: it answers what it owes, then stops.
    fn retireTask(p: *Part) Io.Cancelable!void {
        defer p.release();
        defer p.stop();
        try p.drained(drain_ms);
    }

    fn retire(h: *HubParts, p: *Part) void {
        if (!h.spawn(retireTask, .{p})) stopTask(p) catch {};
    }

    /// plugin.stop.
    pub fn stop(h: *HubParts, plugin: []const u8) void {
        const part = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const e = h.slots.fetchOrderedRemove(plugin) orelse return;
            const p = e.value.halt(h.gpa);
            e.value.destroy(h.gpa);
            h.gpa.free(e.key);
            break :blk p;
        };
        if (part) |p| h.stopLater(p);
        h.changed();
    }

    fn launch(h: *HubParts, id: []const u8, serial: u64) void {
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            if (h.closed) return;
            const s = h.slotOf(id, serial) orelse return;
            s.setStarting(h.gpa, s.start.sha256) catch return;
        }
        const owned = h.gpa.dupe(u8, id) catch return;
        if (!h.spawn(runSlot, .{ h, owned, serial })) h.gpa.free(owned);
    }

    /// Reads the component, checks it, and runs it until it ends.
    fn runSlot(h: *HubParts, id: []u8, serial: u64) Io.Cancelable!void {
        const gpa = h.gpa;
        defer gpa.free(id);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const first = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slotOf(id, serial) orelse return;
            break :blk s.start.clone(gpa) catch return;
        };
        defer first.destroy();
        var why: ?Why = null;
        const part = h.instantiate(a, first, serial, &why) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            const w: Why = why orelse Why.print(a, "{t}", .{e}) catch return;
            h.fail(id, serial, first.sha256, w);
            if (why) |x| x.deinit(gpa);
            return;
        };
        defer part.release();
        const inst = part.inst.?;
        // lifecycle.run first, so that what changed while it was starting is told after it has begun.
        var run_task: ?Io.Future(Io.Cancelable!void) = null;
        if (inst.call(lifecycle_iface, "run", &.{}, runtime.render_limit_ms, null)) |call| {
            if (h.io.concurrent(watchRun, .{ h, part, call })) |f| {
                run_task = f;
            } else |_| call.release();
        } else |_| {}
        defer if (run_task) |*f| f.cancel(h.io) catch {};
        {
            var old: ?*Part = null;
            {
                h.mutex.lockUncancelable(h.io);
                defer h.mutex.unlock(h.io);
                const slot = h.slotOf(id, serial);
                if (slot == null or !slot.?.isStarting(first.sha256)) {
                    h.stopLater(part.ref());
                    return;
                }
                const s = slot.?;
                s.setStarting(gpa, null) catch {};
                s.setFailed(gpa, null) catch {};
                // What start, settings and shared changed while it was starting is only in the slot: told in the same
                // lock, so that none is missed.
                part.tell(first, s.start) catch {};
                old = s.part;
                s.part = part.ref();
            }
            if (old) |p| h.retire(p);
        }
        say("plugin {s}: its hub part {s} runs", .{ id, first.sha256[0..@min(12, first.sha256.len)] });
        h.changed();
        try inst.ended.wait(h.io);
        var w: Why = if (!part.stopping.load(.seq_cst) and inst.why != null)
            inst.why.?.dupe(gpa) catch return
        else
            Why.of(gpa, stopped) catch return;
        defer w.deinit(gpa);
        part.why = part.arena.allocator().dupe(u8, w.said) catch stopped;
        part.ended.set(h.io);
        h.ended(id, serial, part, w);
    }

    fn watchRun(h: *HubParts, part: *Part, call: *runtime.Call) Io.Cancelable!void {
        defer call.release();
        try call.wait(h.io);
        const ok = call.ok orelse return;
        const e = ok.get("err") orelse return;
        say("plugin: run failed: {s}", .{json.Value.asString(e.get("val")) orelse ""});
        _ = part;
    }

    /// The component's bytes, read from its file and checked (in `arena`).
    fn componentBytes(h: *HubParts, arena: Allocator, path: []const u8, sha: []const u8, why: *[]const u8) ![]const u8 {
        if (!cache.isSha256(sha)) {
            why.* = cache.sha256_mismatch;
            return error.Failed;
        }
        if (!std.fs.path.isAbsolute(path)) {
            why.* = try std.fmt.allocPrint(arena, "component のパスが絶対パスではありません：{s}", .{path});
            return error.Failed;
        }
        const stat = std.Io.Dir.cwd().statFile(h.io, path, .{}) catch |e| {
            why.* = try std.fmt.allocPrint(arena, "component を読めませんでした：{s}: {t}", .{ path, e });
            return error.Failed;
        };
        if (stat.size > max_component) {
            why.* = try std.fmt.allocPrint(arena, "component が大きすぎます（{d} バイト）。", .{stat.size});
            return error.Failed;
        }
        const bytes = fs.readFile(arena, h.io, path) catch |e| {
            why.* = try std.fmt.allocPrint(arena, "component を読めませんでした：{s}: {t}", .{ path, e });
            return error.Failed;
        };
        if (!cache.verify(bytes, sha)) {
            why.* = cache.sha256_mismatch;
            return error.Failed;
        }
        return bytes;
    }

    /// Whether the start of `sha` is still wanted.
    fn wanted(h: *HubParts, id: []const u8, serial: u64, sha: []const u8) bool {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        const s = h.slotOf(id, serial) orelse return false;
        return !h.closed and s.isStarting(sha);
    }

    /// The component of `sha`: its compiled code when there is some, else compiled in its turn.
    fn component(h: *HubParts, arena: Allocator, rt: *runtime.Runtime, start_: *const Start, serial: u64, bytes: []const u8, why: *[]const u8) !cache.Cache.Loaded {
        const c: cache.Cache = .{ .dir = h.cache_dir };
        if (try c.loadCompiled(arena, h.io, rt, start_.sha256)) |loaded| return .{ .component = loaded, .compiled = false };
        try h.turns.acquire(h.gpa, h.io, bytes.len);
        defer h.turns.release(h.io);
        // Not when it was stopped, or another version was asked for, while it waited for its turn: nobody is told of
        // the error then (`fail`).
        if (!h.wanted(start_.plugin, serial, start_.sha256)) {
            why.* = stopped;
            return error.Failed;
        }
        if (try c.loadCompiled(arena, h.io, rt, start_.sha256)) |loaded| return .{ .component = loaded, .compiled = false };
        var said: []const u8 = "";
        return c.compileAndKeep(arena, h.io, rt, start_.sha256, bytes, &said) catch |e| {
            why.* = try std.fmt.allocPrint(arena, "component を読めませんでした：{s}", .{if (e == error.Failed) said else @errorName(e)});
            return error.Failed;
        };
    }

    /// Compiles (or loads the compiled code of) the component, and starts its instance: the part once init answered.
    /// On error.Failed, `why` (of h.gpa) says.
    fn instantiate(h: *HubParts, a: Allocator, start_: *const Start, serial: u64, why: *?Why) !*Part {
        const gpa = h.gpa;
        var said: []const u8 = "";
        errdefer if (why.* == null and said.len > 0) {
            why.* = Why.of(gpa, said) catch null;
        };
        if (!api.serves(start_.api)) {
            said = try std.fmt.allocPrint(a, "この gasho-plugin-host は plugin API {s} の hub part を動かせません（{s} まで）。", .{ start_.api, api.version });
            return error.Failed;
        }
        if (!std.fs.path.isAbsolute(start_.data_dir)) {
            said = try std.fmt.allocPrint(a, "dataDir が絶対パスではありません：{s}", .{start_.data_dir});
            return error.Failed;
        }
        const rt = try h.engine(a, &said);
        const bytes = try h.componentBytes(a, start_.path, start_.sha256, &said);
        // Its compiled code is loaded from there and run as native code: a folder only this user can write in.
        try privateCacheDir(a, h.io, h.cache_dir, &said);
        const loaded = try h.component(a, rt, start_, serial, bytes, &said);
        defer rt.freeComponent(loaded.component);
        if (loaded.compiled) say("plugin {s}: compiled its hub part", .{start_.plugin});
        try privateDir(a, h.io, start_.data_dir, &said);
        const info = try rt.info(a, loaded.component);
        for ([_][]const u8{ lifecycle_iface, methods_iface }) |iface| {
            if (!runtime.exports(info, iface)) {
                said = try std.fmt.allocPrint(a, "no exported instance named `{s}@{s}`", .{ iface, api.wit });
                return error.Failed;
            }
        }
        const revision = views.Ui.revisionOf(info) orelse {
            said = try std.fmt.allocPrint(a, "no exported instance named `gasho:plugin/ui@{s}`", .{api.wit});
            return error.Failed;
        };
        const part = try Part.create(h, try start_.clone(gpa));
        errdefer part.release();
        part.revision = revision;
        part.ui.revision = revision;
        var cannot: []const u8 = "";
        part.inst = rt.instantiate(a, loaded.component, start_.data_dir, try runtime.importsOf(a, info, wit.hub_world), .{
            .ctx = part,
            .request = imports.onRequest,
            .dropped = imports.onDropped,
            .log = imports.onLog,
        }, &cannot) catch |e| {
            if (e != error.Failed) return e;
            said = try std.fmt.allocPrint(a, "component を始められませんでした：{s}", .{cannot});
            return error.Failed;
        };
        const inst = part.inst.?;
        part.ui.inst = inst;
        inst.ready() catch |e| {
            if (e != error.Failed) return e;
            why.* = try inst.start_error.?.dupe(gpa);
            return error.Failed;
        };
        // Running once init has answered.
        const call = try inst.call(lifecycle_iface, "init", &.{}, runtime.render_limit_ms, null);
        defer call.release();
        try call.wait(h.io);
        if (call.err) |e| {
            why.* = try Why.ended(gpa, e);
            return error.Failed;
        }
        if (call.ok) |ok| if (ok.get("err")) |e| {
            why.* = try Why.of(gpa, json.Value.asString(e.get("val")) orelse "");
            return error.Failed;
        };
        return part;
    }

    fn fail(h: *HubParts, id: []const u8, serial: u64, sha: []const u8, why: Why) void {
        const gpa = h.gpa;
        const old = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slotOf(id, serial) orelse return;
            if (!s.isStarting(sha)) return;
            say("plugin {s}: its hub part does not run: {s}", .{ id, why_mod.cut(why.logged) });
            s.setStarting(gpa, null) catch {};
            s.setFailed(gpa, .{ .sha = sha, .@"error" = why_mod.cut(why.said) }) catch {};
            // The version it was to replace goes too: what runs is what gasho-hub asked for, or nothing.
            const p = s.part;
            s.part = null;
            break :blk p;
        };
        if (old) |p| h.retire(p);
        h.changed();
    }

    /// The part ended: failed with why, and started again later, unless it was stopped or replaced.
    fn ended(h: *HubParts, id: []const u8, serial: u64, part: *Part, why: Why) void {
        const gpa = h.gpa;
        const again = blk: {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slotOf(id, serial) orelse return;
            if (s.part != part) return;
            s.part = null;
            part.release();
            const now = Io.Clock.awake.now(h.io);
            var i: usize = 0;
            while (i < s.crashes.items.len) {
                if (s.crashes.items[i].durationTo(now).toMilliseconds() < crash_window_ms) i += 1 else _ = s.crashes.orderedRemove(i);
            }
            s.crashes.append(gpa, now) catch {};
            say("plugin {s}: its hub part stopped: {s}", .{ id, why_mod.cut(why.logged) });
            const error_text = why_mod.cut(why.said);
            if (s.crashes.items.len >= max_crashes) {
                const text = std.fmt.allocPrint(gpa, "{s} {s}", .{ error_text, too_many_crashes }) catch return;
                defer gpa.free(text);
                s.setFailed(gpa, .{ .sha = part.sha256, .@"error" = text }) catch {};
                break :blk false;
            }
            s.setFailed(gpa, .{ .sha = part.sha256, .@"error" = error_text }) catch {};
            break :blk true;
        };
        if (again) h.restartLater(id, serial);
        h.changed();
    }

    fn restartLater(h: *HubParts, id: []const u8, serial: u64) void {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        const s = h.slotOf(id, serial) orelse return;
        const wait = s.backoff;
        s.backoff = @min(s.backoff * 2, max_backoff_ms);
        s.restart += 1;
        const owned = h.gpa.dupe(u8, id) catch return;
        if (!h.spawn(restartTask, .{ h, owned, serial, s.restart, wait })) h.gpa.free(owned);
    }

    fn restartTask(h: *HubParts, id: []u8, serial: u64, restart: u64, wait: u64) Io.Cancelable!void {
        defer h.gpa.free(id);
        try h.io.sleep(.fromMilliseconds(@intCast(wait)), .awake);
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            const s = h.slotOf(id, serial) orelse return;
            if (s.restart != restart or s.part != null or s.starting != null) return;
            s.setFailed(h.gpa, null) catch {};
        }
        h.launch(id, serial);
        h.changed();
    }

    const Got = union(enum) { part: *Part, fail: Fail };

    /// The part taking the calls of `plugin` (a ref), or why there is none.
    fn partOf(h: *HubParts, arena: Allocator, plugin: []const u8) Got {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        const s = h.slots.get(plugin) orelse return .{ .fail = .{ .@"error" = not_running } };
        if (s.part) |p| return .{ .part = p.ref() };
        const text = if (s.failed) |f| arena.dupe(u8, f.@"error") catch stopped else not_running;
        return .{ .fail = .{ .@"error" = text } };
    }

    /// A call of methods.call under way (plugin.request).
    pub const Request = union(enum) {
        fail: Fail,
        call: struct { part: *Part, call: *runtime.Call, ms: u64 },
    };

    /// plugin.request: methods.call is issued; `finishRequest` waits for it.
    pub fn request(
        h: *HubParts,
        arena: Allocator,
        plugin: []const u8,
        method: []const u8,
        params: ?json.Value,
        context: values.CallContext,
        ms: u64,
    ) Request {
        const part = switch (h.partOf(arena, plugin)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f },
        };
        _ = part.owed.fetchAdd(1, .seq_cst);
        const issued = blk: {
            const text = json.stringifyAlloc(arena, params orelse .null) catch break :blk null;
            const ctx = values.callContext(arena, context) catch break :blk null;
            const args = [_]json.Value{ .{ .string = method }, .{ .string = text }, ctx };
            break :blk part.inst.?.call(methods_iface, "call", &args, ms, null) catch null;
        };
        const call = issued orelse {
            _ = part.owed.fetchSub(1, .seq_cst);
            part.release();
            return .{ .fail = .{ .@"error" = stopped } };
        };
        return .{ .call = .{ .part = part, .call = call, .ms = ms } };
    }

    /// What the call gave (in `arena`), or why it failed.
    pub fn finishRequest(h: *HubParts, arena: Allocator, r: Request) Io.Cancelable!union(enum) { ok: ?json.Value, fail: Fail } {
        const c = switch (r) {
            .fail => |f| return .{ .fail = f },
            .call => |c| c,
        };
        defer {
            _ = c.part.owed.fetchSub(1, .seq_cst);
            c.call.release();
            c.part.release();
        }
        c.call.waitTimeout(h.io, c.ms) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => return .{ .fail = .{ .@"error" = why_mod.timed_out } },
        };
        if (c.call.err) |e| {
            if (json.Value.asBool(e.get("closed")) orelse false) return .{ .fail = .{ .@"error" = c.part.whyEnded(arena) } };
            if (c.call.harmless()) {
                const message = json.Value.asString(e.get("message")) orelse "";
                return .{ .fail = .{ .@"error" = arena.dupe(u8, message) catch stopped, .user = false } };
            }
            const w = Why.ended(h.gpa, e) catch return .{ .fail = .{ .@"error" = stopped } };
            defer w.deinit(h.gpa);
            return .{ .fail = .{ .@"error" = arena.dupe(u8, w.said) catch stopped } };
        }
        const out = c.call.ok orelse .null;
        if (out.get("err")) |e| return .{ .fail = Fail.of(arena, e) catch .{ .@"error" = stopped } };
        const text = json.Value.asString(out.get("ok")) orelse return .{ .ok = null };
        const parsed: ?json.Value = json.parse(arena, arena.dupe(u8, text) catch return .{ .ok = null }) catch null;
        return .{ .ok = parsed };
    }

    pub const Drawn = union(enum) {
        ok: views.Drawn,
        /// The message of the error, for the person.
        fail: []const u8,
    };

    /// Waits for the job; its result copied into `arena`, or what the person sees of its failure.
    fn waitJob(h: *HubParts, arena: Allocator, job: *Job, ms: u64) Io.Cancelable!union(enum) { ok: json.Value, fail: []const u8 } {
        job.done.waitTimeout(h.io, timeout(ms)) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => return .{ .fail = why_mod.timed_out },
        };
        if (job.fail) |f| return .{ .fail = arena.dupe(u8, f.visible()) catch stopped };
        return .{ .ok = runtime.copy(arena, job.ok) catch return .{ .fail = stopped } };
    }

    const DrawWhat = union(enum) {
        view: struct { asked: screens.AskedView, context: values.ViewContext },
        contributions: struct { place: []const u8, session: ?values.Session, worktree: ?values.Worktree },
    };

    /// Renders or gathers the contributions, and checks the tree. What `what` points to is kept by the caller until
    /// this returns, and copied by the task.
    fn drawJob(job: *Job, what: DrawWhat) Io.Cancelable!void {
        defer job.finish();
        const a = job.arena.allocator();
        var why: BaseWhy = .{};
        const part = job.part;
        const raw = switch (what) {
            .view => |v| part.ui.render(a, v.asked.instance, v.context, &v.asked, &why),
            .contributions => |c| part.ui.contributions(a, c.place, c.session, c.worktree, &why),
        } catch |e| {
            job.fail = job.failOf(e, why);
            return;
        };
        const drawn = part.ui.check(a, raw, what == .contributions, &why) catch |e| {
            job.fail = .{ .@"error" = if (e == error.OutOfMemory) "OutOfMemory" else a.dupe(u8, why.text) catch stopped };
            return;
        };
        job.ok = drawn.tree;
    }

    fn drawWith(h: *HubParts, arena: Allocator, part: *Part, what: DrawWhat) Io.Cancelable!Drawn {
        defer part.release();
        _ = part.owed.fetchAdd(1, .seq_cst);
        defer _ = part.owed.fetchSub(1, .seq_cst);
        if (part.ended.isSet()) return .{ .fail = part.whyEnded(arena) };
        const job = Job.create(part) catch return .{ .fail = stopped };
        // The task reads `what` from the job's own copy.
        if (what == .view) {
            _ = what.view.asked.flag.refs.fetchAdd(1, .monotonic);
            job.flag = what.view.asked.flag;
        }
        const owned = copyWhat(job.arena.allocator(), what) catch {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        };
        if (!h.spawn(drawJob, .{ job, owned })) {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        }
        defer job.release();
        return switch (try h.waitJob(arena, job, render_wait_ms)) {
            .ok => |t| .{ .ok = .{ .revision = part.revision, .tree = t } },
            .fail => |f| .{ .fail = f },
        };
    }

    fn copyWhat(a: Allocator, what: DrawWhat) Allocator.Error!DrawWhat {
        return switch (what) {
            .view => |v| .{ .view = .{ .asked = .{
                .plugin = try a.dupe(u8, v.asked.plugin),
                .instance = try a.dupe(u8, v.asked.instance),
                // The job holds a ref of it.
                .flag = v.asked.flag,
            }, .context = try copyContext(a, v.context) } },
            .contributions => |c| .{ .contributions = .{
                .place = try a.dupe(u8, c.place),
                .session = if (c.session) |s| try copyDeep(a, s) else null,
                .worktree = if (c.worktree) |w| try copyDeep(a, w) else null,
            } },
        };
    }

    /// The tree of a view that was asked for, checked. Takes `asked`.
    pub fn draw(h: *HubParts, arena: Allocator, asked: screens.AskedView, view: values.ViewContext) Io.Cancelable!Drawn {
        const part = switch (h.partOf(arena, asked.plugin)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f.@"error" },
        };
        if (views.drawnBy(view.app, part.revision)) |e| {
            part.release();
            return .{ .fail = e };
        }
        return h.drawWith(arena, part, .{ .view = .{ .asked = asked, .context = view } });
    }

    /// plugin.view.contributions, for `app`.
    pub fn contributions(
        h: *HubParts,
        arena: Allocator,
        plugin: []const u8,
        place: []const u8,
        session: ?values.Session,
        worktree: ?values.Worktree,
        app: values.AppInfo,
    ) Io.Cancelable!Drawn {
        const part = switch (h.partOf(arena, plugin)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f.@"error" },
        };
        if (views.drawnBy(app, part.revision)) |e| {
            part.release();
            return .{ .fail = e };
        }
        return h.drawWith(arena, part, .{ .contributions = .{ .place = place, .session = session, .worktree = worktree } });
    }

    fn eventJob(job: *Job, instance: ?[]const u8, place: []const u8, value: json.Value) Io.Cancelable!void {
        defer job.finish();
        const a = job.arena.allocator();
        const part = job.part;
        var why: BaseWhy = .{};
        const answer = screens.Answer.create(part.gpa()) catch return;
        defer answer.release();
        const permissions = blk: {
            part.mutex.lockUncancelable(part.io());
            defer part.mutex.unlock(part.io());
            break :blk screens.Screen.ofEvent(part.gpa(), part.start.permissions, answer) catch return;
        };
        const handled: views.Ui.Handled = if (instance) |i| blk: {
            const r = part.ui.handle(a, i, value, permissions, null, &why) catch |e| {
                job.fail = job.failOf(e, why);
                return;
            };
            switch (r) {
                .no_view => {
                    job.fail = .{ .@"error" = no_view };
                    return;
                },
                .done => |d| break :blk d,
            }
        } else part.ui.contributionEvent(a, place, value, permissions, null, &why) catch |e| {
            job.fail = job.failOf(e, why);
            return;
        };
        if (handled) |e| {
            job.fail = Fail.of(a, e) catch .{ .@"error" = stopped };
            return;
        }
        var list: json.Array = .empty;
        const taken = answer.taken(a) catch return;
        for (taken) |t| list.append(a, json.parse(a, a.dupe(u8, t) catch return) catch return) catch return;
        job.ok = .{ .array = list };
    }

    pub const Screened = union(enum) { ok: []const protocol.PluginScreenAction, fail: []const u8 };

    /// plugin.view.event: what the handler asked of the screen.
    pub fn event(
        h: *HubParts,
        arena: Allocator,
        plugin: []const u8,
        instance: ?[]const u8,
        place: ?[]const u8,
        value: json.Value,
    ) Io.Cancelable!Screened {
        const part = switch (h.partOf(arena, plugin)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f.@"error" },
        };
        defer part.release();
        var why: BaseWhy = .{};
        const read = tree.event(arena, part.revision, value, &why) catch |e| {
            return .{ .fail = if (e == error.OutOfMemory) "OutOfMemory" else why.text };
        };
        _ = part.owed.fetchAdd(1, .seq_cst);
        defer _ = part.owed.fetchSub(1, .seq_cst);
        if (part.ended.isSet()) return .{ .fail = part.whyEnded(arena) };
        const job = Job.create(part) catch return .{ .fail = stopped };
        const a = job.arena.allocator();
        const args = blk: {
            const i = if (instance) |x| a.dupe(u8, x) catch break :blk null else null;
            const p = a.dupe(u8, place orelse "") catch break :blk null;
            break :blk .{ job, i, p, runtime.copy(a, read) catch break :blk null };
        };
        if (args == null or !h.spawn(eventJob, args.?)) {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        }
        defer job.release();
        switch (try h.waitJob(arena, job, event_wait_ms)) {
            .fail => |f| return .{ .fail = f },
            .ok => |list| {
                const actions = protocol.fromJson([]const protocol.PluginScreenAction, arena, list) catch |e| {
                    return .{ .fail = @errorName(e) };
                };
                return .{ .ok = actions };
            },
        }
    }

    fn dropView(p: *Part, view: *views.View) Io.Cancelable!void {
        defer p.release();
        p.ui.release(view);
    }

    /// plugin.view.close.
    pub fn close(h: *HubParts, plugin: []const u8, instance: []const u8) void {
        h.asked.close(plugin, instance);
        const p = h.partRef(plugin) orelse return;
        const view = p.ui.take(instance) orelse return p.release();
        // Its drop is waited for: off the reader.
        if (!h.spawn(dropView, .{ p, view })) dropView(p, view) catch {};
    }

    fn ask(h: *HubParts, arena: Allocator, kind: []const u8, waiter: *Waiter) Allocator.Error![]const u8 {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        h.next_ask += 1;
        const id = try std.fmt.allocPrint(arena, "{s}-{d}", .{ kind, h.next_ask });
        try h.asks.put(h.gpa, id, waiter);
        return id;
    }

    /// A plugin.shared.set ("shared") or a plugin.setting.set ("setting") to send: its requestId.
    pub fn askSet(h: *HubParts, arena: Allocator, kind: []const u8, waiter: *Waiter) Allocator.Error![]const u8 {
        return h.ask(arena, kind, waiter);
    }

    /// A daemons.call to send: its requestId.
    pub fn askDaemons(h: *HubParts, arena: Allocator, waiter: *Waiter) Allocator.Error![]const u8 {
        return h.ask(arena, "daemons", waiter);
    }

    /// The waiter is no longer waited on: called before it goes, also after it was answered.
    pub fn forget(h: *HubParts, id: []const u8) void {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        _ = h.asks.remove(id);
    }

    fn answered(h: *HubParts, id: []const u8, daemons: bool, result: ?json.Value, err: ?[]const u8) void {
        h.mutex.lockUncancelable(h.io);
        defer h.mutex.unlock(h.io);
        if (std.mem.startsWith(u8, id, "daemons-") != daemons) return;
        const e = h.asks.fetchRemove(id) orelse return;
        const w = e.value;
        if (err) |x| {
            w.@"error" = w.arena.dupe(u8, x) catch stopped;
        } else if (result) |v| {
            w.result = runtime.copy(w.arena, v) catch null;
        }
        w.done.set(h.io);
    }

    /// plugin.shared.result and plugin.setting.result.
    pub fn setResult(h: *HubParts, id: []const u8, err: ?[]const u8) void {
        h.answered(id, false, null, err);
    }

    /// daemons.result.
    pub fn daemonsResult(h: *HubParts, id: []const u8, result: ?json.Value, err: ?[]const u8) void {
        h.answered(id, true, result, err);
    }

    /// Stops every part, as gasho-plugin-host is ending; none starts again.
    pub fn stopAll(h: *HubParts) void {
        var stopping: std.ArrayList(*Part) = .empty;
        defer stopping.deinit(h.gpa);
        {
            h.mutex.lockUncancelable(h.io);
            defer h.mutex.unlock(h.io);
            h.closed = true;
            for (h.slots.values()) |s| if (s.halt(h.gpa)) |p| {
                stopping.append(h.gpa, p) catch p.release();
            };
        }
        var group: Io.Group = .init;
        for (stopping.items) |p| {
            group.concurrent(h.io, stopTask, .{p}) catch stopTask(p) catch {};
        }
        const old = h.io.swapCancelProtection(.blocked);
        defer _ = h.io.swapCancelProtection(old);
        group.await(h.io) catch {};
    }
};

fn copyDeep(a: Allocator, value: anytype) Allocator.Error!@TypeOf(value) {
    const T = @TypeOf(value);
    switch (@typeInfo(T)) {
        .@"struct" => |s| {
            var out: T = value;
            inline for (s.field_names) |name| @field(out, name) = try copyDeep(a, @field(value, name));
            return out;
        },
        .optional => return if (value) |v| try copyDeep(a, v) else null,
        .pointer => |p| {
            if (p.size != .slice) return value;
            if (p.child == u8) return a.dupe(u8, value);
            const out = try a.alloc(p.child, value.len);
            for (out, value) |*to, from| to.* = try copyDeep(a, from);
            return out;
        },
        .array => {
            var out: T = value;
            for (&out) |*x| x.* = try copyDeep(a, x.*);
            return out;
        },
        else => return value,
    }
}

fn copyContext(a: Allocator, c: values.ViewContext) Allocator.Error!values.ViewContext {
    return copyDeep(a, c);
}

/// `dir`, made 0700 with the folders above it.
fn privateDir(arena: Allocator, io: Io, dir: []const u8, why: *[]const u8) !void {
    fs.makeDirs(io, dir, 0o700) catch |e| {
        why.* = try std.fmt.allocPrint(arena, "{s}: {t}", .{ dir, e });
        return error.Failed;
    };
}

/// The folder of the compiled code: one there already is taken only when it is this user's, and made private if others
/// could enter it.
fn privateCacheDir(arena: Allocator, io: Io, dir: []const u8, why: *[]const u8) !void {
    try privateDir(arena, io, dir, why);
    const z = try arena.dupeSentinel(u8, dir, 0);
    var st: std.os.linux.Statx = undefined;
    const owned: struct { uid: u32, mode: u32 } = blk: {
        if (@import("builtin").os.tag == .linux) {
            const rc = std.os.linux.statx(std.os.linux.AT.FDCWD, z, 0, .{ .UID = true, .MODE = true }, &st);
            if (std.os.linux.errno(rc) != .SUCCESS) {
                why.* = try std.fmt.allocPrint(arena, "{s}: statx", .{dir});
                return error.Failed;
            }
            break :blk .{ .uid = st.uid, .mode = st.mode };
        } else {
            var s: std.c.Stat = undefined;
            if (std.c.fstatat(std.c.AT.FDCWD, z, &s, 0) != 0) {
                why.* = try std.fmt.allocPrint(arena, "{s}: stat", .{dir});
                return error.Failed;
            }
            break :blk .{ .uid = s.uid, .mode = s.mode };
        }
    };
    if (owned.uid != std.c.geteuid()) {
        why.* = try std.fmt.allocPrint(arena, "{s}: この利用者のフォルダーではありません。", .{dir});
        return error.Failed;
    }
    if (owned.mode & 0o077 != 0) fs.setMode(io, dir, 0o700) catch |e| {
        why.* = try std.fmt.allocPrint(arena, "{s}: {t}", .{ dir, e });
        return error.Failed;
    };
}
