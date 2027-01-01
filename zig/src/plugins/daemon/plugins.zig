// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon part of the hub plugins (daemon/plugins.ts): gets each version's daemon.js from the Gasho server, runs it
//! with Node.js in a process of its own, passes the calls of its web part and Stop events to it and its events back,
//! and restarts it when it stops. A new version is started beside the old one, which is stopped once the calls it took
//! are answered. One that does not start leaves the old one running.
//!
//! Where a plugin has a WebAssembly component of plugin API 2 for its daemon part, that runs in place of its daemon.js
//! (`WasmPlugins`); its calls, Stop events and state go by the same messages.
//!
//! `request` and `sessionStop` block for as long as the plugin takes: call each on a task of its own. The rest return
//! at once (`stopAll` when every daemon part has ended).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const why_zig = @import("../../base/why.zig");
const log = @import("../../base/log.zig").log;
const clone = @import("../../base/clone.zig").clone;
const p = @import("../../proto/protocol.zig");
const github = @import("../../repo/github.zig");
const wasm_api = @import("../wasm/api.zig");
const cut = @import("../wasm/why.zig").cut;
const plugin_host = @import("plugin_host.zig");
const plugin_runs = @import("plugin_runs.zig");

const HostProcess = plugin_host.HostProcess;
pub const Answer = plugin_host.Answer;

pub const plugin_api = "1.31";
/// Calls one plugin answers at once. The rest wait.
const max_concurrent = 8;
/// Restarts after its process ends on its own.
const max_crashes = 5;
const crash_window_ms: i64 = 10 * 60 * 1000;
const backoff_ms: i64 = 1000;
const max_backoff_ms: i64 = 60_000;
/// How long to wait for a version's code.
const code_wait: Io.Duration = .fromSeconds(30);
/// How long onSessionStop may take before Gasho's own notification is sent instead.
pub const session_stop_time: Io.Duration = .fromSeconds(5);
/// What a plugin's notification may hold.
const stop_title_max: usize = 120;
const stop_body_max: usize = 300;
/// An event of one topic goes to the Gasho server at most this often.
const event_every_ms: i64 = 1000;
/// Versions of a plugin kept on disk, to start them again without asking.
const keep_versions = 5;

const failed_text = "処理に失敗しました。詳しくは、working server の gasho-daemon のログを見てください。";
const not_here = "この working server の gasho-daemon は、プラグインを動かさない設定です（GASHO_PLUGINS）。";
const no_session = "このセッションは見つかりません。";
const no_code = "Gasho サーバーから daemon.js を受け取れませんでした。";
const bad_plugin = "プラグインの指定が正しくありません。";
const too_many_crashes = "10分間に5回止まったので、起動し直すのをやめました。";

/// A call of a plugin's web part for its component.
pub const WasmRequest = struct {
    request_id: []const u8,
    plugin: []const u8,
    /// This working server's id, and the session, as the component is told of it (wasm_plugins' session_of).
    machine_id: []const u8,
    session: ?p.SessionWire,
    method: []const u8,
    params: ?json.Value,
    timeout: Io.Duration,
    write: bool,
    caller: []const u8,
};

/// What plugins.zig asks of the components of plugin API 2 (wasm_plugins). What is given is borrowed for the call;
/// `request` answers in `arena` (`err.user`: the text is for the person).
pub const WasmPlugins = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        update: *const fn (ctx: *anyopaque, entries: []const p.DaemonPluginEntry) void,
        has: *const fn (ctx: *anyopaque, plugin: []const u8) bool,
        request: *const fn (ctx: *anyopaque, arena: Allocator, request: WasmRequest) error{ OutOfMemory, Canceled }!Answer,
        hears_session_stop: *const fn (ctx: *anyopaque) bool,
        session_stop: *const fn (ctx: *anyopaque, arena: Allocator, machine_id: []const u8, session: p.SessionWire) error{ OutOfMemory, Canceled }!?p.PluginStopNotification,
        status: *const fn (ctx: *anyopaque, arena: Allocator) error{OutOfMemory}![]const p.DaemonPluginStatus,
        folders_changed: *const fn (ctx: *anyopaque) void,
        stop_all: *const fn (ctx: *anyopaque) void,
    };

    pub fn update(w: WasmPlugins, entries: []const p.DaemonPluginEntry) void {
        w.vtable.update(w.ctx, entries);
    }

    pub fn has(w: WasmPlugins, plugin: []const u8) bool {
        return w.vtable.has(w.ctx, plugin);
    }

    pub fn request(w: WasmPlugins, arena: Allocator, r: WasmRequest) error{ OutOfMemory, Canceled }!Answer {
        return w.vtable.request(w.ctx, arena, r);
    }

    pub fn hearsSessionStop(w: WasmPlugins) bool {
        return w.vtable.hears_session_stop(w.ctx);
    }

    pub fn sessionStop(w: WasmPlugins, arena: Allocator, machine_id: []const u8, session: p.SessionWire) error{ OutOfMemory, Canceled }!?p.PluginStopNotification {
        return w.vtable.session_stop(w.ctx, arena, machine_id, session);
    }

    pub fn status(w: WasmPlugins, arena: Allocator) error{OutOfMemory}![]const p.DaemonPluginStatus {
        return w.vtable.status(w.ctx, arena);
    }

    pub fn foldersChanged(w: WasmPlugins) void {
        w.vtable.folders_changed(w.ctx);
    }

    pub fn stopAll(w: WasmPlugins) void {
        w.vtable.stop_all(w.ctx);
    }
};

/// Sends a message to the Gasho server. Borrowed for the call; it does not block, nor call back into Plugins.
pub const Send = struct {
    ctx: *anyopaque,
    send: *const fn (ctx: *anyopaque, message: p.DaemonToHub) void,
};

/// The session of an id, in `arena`; null when there is none.
pub const Sessions = struct {
    ctx: *anyopaque,
    get: *const fn (ctx: *anyopaque, arena: Allocator, session_id: []const u8) error{ OutOfMemory, Canceled }!?p.SessionWire,
};

/// The folders of this working server, in `arena`. It does not call back into Plugins.
pub const Folders = struct {
    ctx: *anyopaque,
    get: *const fn (ctx: *anyopaque, arena: Allocator) error{OutOfMemory}![]const []const u8,
};

/// What Plugins is made with. The slices and what the pointers reach outlive it.
pub const Options = struct {
    /// Where daemon.js of each version is kept (<cache_dir>/<id>/<hash>/daemon.mjs).
    cache_dir: []const u8,
    /// Where each plugin's data folder is (<data_dir>/<id>).
    data_dir: []const u8,
    machine: p.MachineWire,
    send: Send,
    session: Sessions,
    folders: Folders,
    /// Runs gh for the daemon parts.
    github: *github.Proxy,
    /// The way to run a session's agent (ctx.session.run).
    run: plugin_runs.RunOf,
    /// False: nothing runs here (GASHO_PLUGINS=none).
    enabled: bool,
    /// The components of plugin API 2; null runs only daemon.js.
    wasm: ?WasmPlugins = null,
};

const Failed = struct {
    hash: []const u8,
    @"error": []const u8,
    /// Whether the next plugin list tries again (the code did not come).
    retry: bool,
};

const Slot = struct {
    serial: u64,
    /// Holds `entry`.
    arena: std.heap.ArenaAllocator,
    entry: p.DaemonPluginEntry,
    /// Each counted.
    proc: ?*HostProcess = null,
    starting: ?*HostProcess = null,
    /// Its texts in gpa.
    failed: ?Failed = null,
    /// When its process ended on its own (ms, awake).
    crashes: std.ArrayList(i64) = .empty,
    backoff: i64 = backoff_ms,
    /// Which wait for a restart still counts.
    restart: u64 = 0,
    running: u32 = 0,
};

const Topic = struct {
    serial: u64,
    sent_at: ?i64 = null,
    waiting: ?struct { arena: std.heap.ArenaAllocator, data: json.Value, retain: bool } = null,
    timer: bool = false,
};

/// An ask for a version's code that is awaited.
const CodeWaiter = struct {
    event: Io.Event = .unset,
    /// The code, or why there is none; in gpa.
    answer: ?union(enum) { ok: []const u8, err: []const u8 } = null,
    ask_again: bool = false,
};

/// One fetch of a version's code that every start of it waits for.
const Fetch = struct {
    refs: u32 = 1,
    done: Io.Event = .unset,
    /// Why it failed, in gpa; null when the file is there.
    @"error": ?[]const u8 = null,
};

pub const Plugins = struct {
    gpa: Allocator,
    io: Io,
    options: Options,

    /// Over all below, up to `epoch`.
    mutex: Io.Mutex = .init,
    slots: std.array_hash_map.String(*Slot) = .empty,
    serial: u64 = 0,
    code: std.StringHashMapUnmanaged(*CodeWaiter) = .empty,
    fetching: std.StringHashMapUnmanaged(*Fetch) = .empty,
    /// In gpa.
    last_status: []const u8 = "",
    topics: std.StringHashMapUnmanaged(*Topic) = .empty,
    closed: bool = false,

    /// Changes with every change a waiting call looks for.
    epoch: std.atomic.Value(u32) = .init(0),
    /// Starts, restarts, events held back and retirements.
    tasks: Io.Group = .init,
    reaper: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, options: Options) Allocator.Error!*Plugins {
        const x = try gpa.create(Plugins);
        x.* = .{ .gpa = gpa, .io = io, .options = options };
        return x;
    }

    /// Ends every daemon part and frees it. No other call may be running.
    pub fn destroy(x: *Plugins) void {
        const gpa = x.gpa;
        const io = x.io;
        x.stopAll();
        x.tasks.cancel(io);
        // What a canceled start left.
        x.stopAll();
        x.reaper.await(io) catch {};
        for (x.slots.keys(), x.slots.values()) |key, slot| {
            x.freeSlot(slot);
            gpa.free(key);
        }
        x.slots.deinit(gpa);
        x.code.deinit(gpa);
        x.fetching.deinit(gpa);
        x.dropTopics(null);
        x.topics.deinit(gpa);
        gpa.free(x.last_status);
        gpa.destroy(x);
    }

    fn lock(x: *Plugins) void {
        x.mutex.lockUncancelable(x.io);
    }

    fn unlock(x: *Plugins) void {
        x.mutex.unlock(x.io);
    }

    fn now(x: *Plugins) i64 {
        return Io.Clock.awake.now(x.io).toMilliseconds();
    }

    fn wake(x: *Plugins) void {
        _ = x.epoch.fetchAdd(1, .seq_cst);
        x.io.futexWake(u32, &x.epoch.raw, std.math.maxInt(u32));
    }

    fn wasmHere(x: *Plugins) ?WasmPlugins {
        return if (x.options.enabled) x.options.wasm else null;
    }

    fn freeFailed(x: *Plugins, slot: *Slot) void {
        if (slot.failed) |f| {
            x.gpa.free(f.hash);
            x.gpa.free(f.@"error");
            slot.failed = null;
        }
    }

    fn setFailed(x: *Plugins, slot: *Slot, hash: []const u8, text: []const u8, retry: bool) void {
        // `hash` or `text` may be of what is failed now.
        const own_hash = x.gpa.dupe(u8, hash) catch return;
        const own_text = x.gpa.dupe(u8, text) catch return x.gpa.free(own_hash);
        x.freeFailed(slot);
        slot.failed = .{ .hash = own_hash, .@"error" = own_text, .retry = retry };
    }

    fn freeSlot(x: *Plugins, slot: *Slot) void {
        if (slot.proc) |h| h.release();
        if (slot.starting) |h| h.release();
        x.freeFailed(slot);
        slot.crashes.deinit(x.gpa);
        slot.arena.deinit();
        x.gpa.destroy(slot);
    }

    /// The slot of `id` when it is the one of `serial`.
    fn slotOf(x: *Plugins, id: []const u8, serial: u64) ?*Slot {
        const slot = x.slots.get(id) orelse return null;
        return if (slot.serial == serial) slot else null;
    }

    /// Runs `func(x, args...)` on a task; inline when none can start.
    fn spawn(x: *Plugins, comptime func: anytype, args: std.meta.ArgsTuple(@TypeOf(func))) void {
        x.tasks.concurrent(x.io, func, args) catch log("plugins: a task could not start", .{});
    }

    /// Stops `h` once its calls are answered, and releases it.
    fn retire(x: *Plugins, h: *HostProcess) void {
        x.tasks.concurrent(x.io, retireTask, .{h}) catch {
            h.stop();
            h.release();
        };
    }

    fn retireTask(h: *HostProcess) void {
        h.retire();
        h.release();
    }

    /// What the Gasho server says should run here.
    pub fn update(x: *Plugins, entries: []const p.DaemonPluginEntry) void {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var wasm_entries: std.ArrayList(p.DaemonPluginEntry) = .empty;
        var others: std.ArrayList(p.DaemonPluginEntry) = .empty;
        for (entries) |e| {
            const list = if (x.wasmHere() != null and runsComponent(e)) &wasm_entries else &others;
            list.append(a, e) catch return;
        }
        if (x.options.wasm) |w| w.update(wasm_entries.items);

        var stops: std.ArrayList(*HostProcess) = .empty;
        var ensures: std.ArrayList(Ensure) = .empty;
        {
            x.lock();
            defer x.unlock();
            for (others.items) |e| x.take_entry(a, e, &stops, &ensures) catch return;
            var i: usize = 0;
            while (i < x.slots.count()) {
                const id = x.slots.keys()[i];
                const there = for (others.items) |e| {
                    if (std.mem.eql(u8, e.id, id)) break true;
                } else false;
                if (there) {
                    i += 1;
                    continue;
                }
                const slot = x.slots.values()[i];
                x.halt(a, id, slot, &stops);
                x.slots.orderedRemoveAt(i);
                x.freeSlot(slot);
                x.gpa.free(id);
            }
        }
        for (stops.items) |h| x.retire(h);
        for (ensures.items) |e| x.spawnEnsure(e.id, e.serial);
        x.status(false);
    }

    const Ensure = struct { id: []const u8, serial: u64 };

    fn take_entry(
        x: *Plugins,
        arena: Allocator,
        e: p.DaemonPluginEntry,
        stops: *std.ArrayList(*HostProcess),
        ensures: *std.ArrayList(Ensure),
    ) Allocator.Error!void {
        var next: std.heap.ArenaAllocator = .init(x.gpa);
        var kept = false;
        errdefer if (!kept) next.deinit();
        const entry = try clone(next.allocator(), e);
        var is_new = false;
        const slot = x.slots.get(e.id) orelse blk: {
            const key = try x.gpa.dupe(u8, e.id);
            errdefer x.gpa.free(key);
            const slot = try x.gpa.create(Slot);
            errdefer x.gpa.destroy(slot);
            try x.slots.put(x.gpa, key, slot);
            x.serial += 1;
            slot.* = .{ .serial = x.serial, .arena = .init(x.gpa), .entry = entry };
            is_new = true;
            break :blk slot;
        };
        const was_run = is_new or slot.entry.run;
        const same_hash = is_new or std.mem.eql(u8, slot.entry.hash, entry.hash);
        slot.arena.deinit();
        slot.arena = next;
        slot.entry = entry;
        kept = true;
        const own_id = x.slots.getKey(e.id).?;
        if (!slot.entry.run or !x.options.enabled) {
            // Turned off: forgotten failures, so that turning it on again tries again.
            x.freeFailed(slot);
            slot.crashes.clearRetainingCapacity();
            x.halt(arena, own_id, slot, stops);
            return;
        }
        if (!was_run or !same_hash) {
            x.freeFailed(slot);
            slot.crashes.clearRetainingCapacity();
        } else if (slot.failed != null and slot.failed.?.retry) {
            x.freeFailed(slot);
        }
        // Also to a version still starting: it was given the settings of when it was started.
        for ([_]?*HostProcess{ slot.proc, slot.starting }) |maybe| {
            const h = maybe orelse continue;
            if (std.mem.eql(u8, h.hash, slot.entry.hash)) h.settings(slot.entry.settings);
        }
        try ensures.append(arena, .{ .id = try arena.dupe(u8, e.id), .serial = slot.serial });
    }

    /// The Gasho server's answer to plugin.code.get.
    pub fn onCode(x: *Plugins, plugin: []const u8, hash: []const u8, code: ?[]const u8, err: ?[]const u8) void {
        const key = std.mem.concat(x.gpa, u8, &.{ plugin, "\x00", hash }) catch return;
        defer x.gpa.free(key);
        x.lock();
        defer x.unlock();
        const w = (x.code.fetchRemove(key) orelse return).value;
        w.answer = if (code) |c|
            if (x.gpa.dupe(u8, c)) |own| .{ .ok = own } else |_| null
        else if (x.gpa.dupe(u8, err orelse no_code)) |own| .{ .err = own } else |_| null;
        w.event.set(x.io);
    }

    /// Connected to the Gasho server (again): the code still awaited is asked for again, as an answer on its way is lost
    /// with the old connection.
    pub fn connected(x: *Plugins) void {
        x.lock();
        defer x.unlock();
        var it = x.code.valueIterator();
        while (it.next()) |w| {
            w.*.ask_again = true;
            w.*.event.set(x.io);
        }
    }

    pub const Request = struct {
        request_id: []const u8,
        plugin: []const u8,
        session_id: ?[]const u8 = null,
        method: []const u8,
        params: ?json.Value = null,
        timeout_ms: i64 = 0,
        write: bool = false,
        caller: []const u8 = "",
    };

    fn reply(x: *Plugins, request_id: []const u8, result: ?json.Value, err: ?[]const u8) void {
        x.options.send.send(x.options.send.ctx, .{ .@"plugin.response" = .{ .@"error" = err, .request_id = request_id, .result = result } });
    }

    fn replyAnswer(x: *Plugins, r: Request, answer: Answer) void {
        switch (answer) {
            .ok => |data| x.reply(r.request_id, data, null),
            .err => |f| {
                if (!f.user) log("plugin {s}: {s} failed: {s}", .{ r.plugin, r.method, f.@"error" });
                x.reply(r.request_id, null, if (f.user) f.@"error" else failed_text);
            },
        }
    }

    /// A call from a plugin's web part, answered with plugin.response.
    pub fn request(x: *Plugins, r: Request) Io.Cancelable!void {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        x.answerRequest(arena.allocator(), r) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => x.reply(r.request_id, null, failed_text),
        };
    }

    fn answerRequest(x: *Plugins, arena: Allocator, r: Request) error{ OutOfMemory, Canceled }!void {
        if (!x.options.enabled) return x.reply(r.request_id, null, not_here);
        const runs = blk: {
            x.lock();
            defer x.unlock();
            break :blk if (x.slots.get(r.plugin)) |s| s.entry.run else false;
        };
        const component: ?WasmPlugins = if (x.options.wasm) |w| if (!runs and w.has(r.plugin)) w else null else null;
        if (component == null and !runs) return x.reply(r.request_id, null, plugin_host.not_running);
        var session: ?p.SessionWire = null;
        if (r.session_id) |id| {
            session = try x.options.session.get(x.options.session.ctx, arena, id);
            if (session == null) return x.reply(r.request_id, null, no_session);
        }
        const ms = if (r.timeout_ms == 0) 15_000 else r.timeout_ms;
        const timeout: Io.Duration = .fromMilliseconds(std.math.clamp(ms, 1000, 120_000));
        if (component) |w| {
            return x.replyAnswer(r, try w.request(arena, .{
                .request_id = r.request_id,
                .plugin = r.plugin,
                .machine_id = x.options.machine.id,
                .session = session,
                .method = r.method,
                .params = r.params,
                .timeout = timeout,
                .write = r.write,
                .caller = r.caller,
            }));
        }
        const taken = switch (try x.take(arena, r.plugin, timeout)) {
            .got => |t| t,
            .why => |text| return x.reply(r.request_id, null, text),
        };
        defer {
            {
                x.lock();
                defer x.unlock();
                if (x.slotOf(r.plugin, taken.serial)) |slot| slot.running -= 1;
            }
            x.wake();
            taken.host.release();
        }
        const answer = try taken.host.call(arena, r.method, r.params, session, taken.settings, timeout, r.write, false);
        x.replyAnswer(r, answer);
    }

    const Taken = union(enum) {
        got: struct { host: *HostProcess, serial: u64, settings: json.Object },
        why: []const u8,
    };

    /// The plugin's process, once it runs and has room for one more call.
    fn take(x: *Plugins, arena: Allocator, id: []const u8, timeout: Io.Duration) error{ OutOfMemory, Canceled }!Taken {
        const deadline = x.now() + timeout.toMilliseconds();
        while (true) {
            const seen = x.epoch.load(.seq_cst);
            {
                x.lock();
                defer x.unlock();
                const slot = x.slots.get(id) orelse return .{ .why = plugin_host.not_running };
                if (!slot.entry.run) return .{ .why = plugin_host.not_running };
                const alive: ?*HostProcess = if (slot.proc) |h| if (h.alive()) h else null else null;
                if (alive == null) {
                    if (slot.failed) |f| if (std.mem.eql(u8, f.hash, slot.entry.hash)) {
                        return .{ .why = try std.fmt.allocPrint(arena, "このプラグインを動かせません：{s}", .{f.@"error"}) };
                    };
                } else if (slot.running < max_concurrent) {
                    const settings = try clone(arena, slot.entry.settings);
                    slot.running += 1;
                    return .{ .got = .{ .host = alive.?.acquire(), .serial = slot.serial, .settings = settings } };
                }
            }
            const left = deadline - x.now();
            if (left <= 0) return .{ .why = plugin_host.no_answer };
            try x.io.futexWaitTimeout(u32, &x.epoch.raw, seen, .{ .duration = .{ .raw = .fromMilliseconds(@min(left, 1000)), .clock = .awake } });
        }
    }

    const Heard = struct { id: []const u8, host: *HostProcess, settings: json.Object };

    /// The daemon parts that hear a Stop event, in `arena`, each counted.
    fn hearingStop(x: *Plugins, arena: Allocator) Allocator.Error![]const Heard {
        var list: std.ArrayList(Heard) = .empty;
        if (!x.options.enabled) return list.items;
        x.lock();
        defer x.unlock();
        errdefer for (list.items) |h| h.host.release();
        for (x.slots.keys(), x.slots.values()) |id, s| {
            if (!s.entry.run or s.entry.session_stop != true) continue;
            const h = s.proc orelse continue;
            if (!h.alive()) continue;
            const heard: Heard = .{ .id = try arena.dupe(u8, id), .host = h, .settings = try clone(arena, s.entry.settings) };
            try list.append(arena, heard);
            _ = h.acquire();
        }
        return list.items;
    }

    /// Whether a daemon part running here may have something to say when a session stops.
    pub fn hearsSessionStop(x: *Plugins) bool {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        const heard = x.hearingStop(arena.allocator()) catch return false;
        for (heard) |h| h.host.release();
        return heard.len > 0 or (if (x.options.wasm) |w| w.hearsSessionStop() else false);
    }

    /// What the daemon parts say of a session that ended a turn (onSessionStop, plugin API 1.15): the first answer, in
    /// the order of the plugins, of those asked at the same time. Nothing for a session not started from Gasho, and when
    /// none answers within session_stop_time: Gasho's own notification is sent then. In `arena`.
    pub fn sessionStop(x: *Plugins, arena: Allocator, session_id: []const u8) error{ OutOfMemory, Canceled }!?p.PluginStopNotification {
        const heard = try x.hearingStop(arena);
        defer for (heard) |h| h.host.release();
        const parts: ?WasmPlugins = if (x.options.wasm) |w| if (w.hearsSessionStop()) w else null else null;
        if (heard.len == 0 and parts == null) return null;
        const session = try x.options.session.get(x.options.session.ctx, arena, session_id) orelse return null;
        if (!session.managed) return null;

        const Asked = Io.Future(?p.PluginStopNotification);
        const one = struct {
            fn call(a: *std.heap.ArenaAllocator, h: Heard, s: p.SessionWire) ?p.PluginStopNotification {
                const answer = h.host.call(a.allocator(), "onSessionStop", null, s, h.settings, session_stop_time, false, true) catch return null;
                switch (answer) {
                    .ok => |data| return stopNotification(a.allocator(), h.id, data) catch null,
                    .err => |f| {
                        log("plugin {s}: onSessionStop failed: {s}", .{ h.id, f.@"error" });
                        return null;
                    },
                }
            }
            fn component(w: WasmPlugins, a: *std.heap.ArenaAllocator, machine: []const u8, s: p.SessionWire) ?p.PluginStopNotification {
                return w.sessionStop(a.allocator(), machine, s) catch null;
            }
        };
        // Each in an arena of its own: they run at once.
        const arenas = try arena.alloc(std.heap.ArenaAllocator, heard.len + 1);
        for (arenas) |*a| a.* = .init(x.gpa);
        defer for (arenas) |*a| a.deinit();
        const futures = try arena.alloc(?Asked, heard.len);
        const answers = try arena.alloc(?p.PluginStopNotification, heard.len);
        for (heard, futures, answers, arenas[0..heard.len]) |h, *f, *answer, *a| {
            f.* = x.io.concurrent(one.call, .{ a, h, session }) catch null;
            answer.* = if (f.* == null) one.call(a, h, session) else null;
        }
        const from_components: ?p.PluginStopNotification = if (parts) |w|
            one.component(w, &arenas[heard.len], x.options.machine.id, session)
        else
            null;
        for (futures, answers) |*f, *answer| {
            if (f.*) |*future| answer.* = future.await(x.io);
        }
        for (answers) |answer| if (answer) |said| return try clone(arena, said);
        return if (from_components) |said| try clone(arena, said) else null;
    }

    /// Tells the Gasho server what runs here (also that this gasho-daemon runs plugins at all).
    pub fn status(x: *Plugins, force: bool) void {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        const msg = x.statusMessage(arena.allocator(), force) catch return;
        if (msg) |m| x.options.send.send(x.options.send.ctx, m);
    }

    fn statusMessage(x: *Plugins, arena: Allocator, force: bool) Allocator.Error!?p.DaemonToHub {
        x.lock();
        defer x.unlock();
        var plugins: std.ArrayList(p.DaemonPluginStatus) = .empty;
        for (x.slots.keys(), x.slots.values()) |id, s| {
            var st: p.DaemonPluginStatus = .{ .id = try arena.dupe(u8, id), .state = .off };
            if (x.options.enabled and s.entry.run) {
                if (s.failed) |f| {
                    st.state = .failed;
                    st.@"error" = try arena.dupe(u8, f.@"error");
                    st.hash = if (s.proc) |h| try arena.dupe(u8, h.hash) else null;
                } else if (s.proc != null and s.proc.?.alive()) {
                    st.state = .running;
                    st.hash = try arena.dupe(u8, s.proc.?.hash);
                } else st.state = .stopped;
            }
            try plugins.append(arena, st);
        }
        const wasm_on = x.wasmHere() != null;
        if (x.options.wasm) |w| try plugins.appendSlice(arena, try w.status(arena));
        const msg: p.DaemonToHub = .{
            .@"plugin.status" = .{
                .api = plugin_api,
                .plugins = plugins.items,
                // The plugin API 2 that runs here: the Gasho server sends the views' messages only when it is said.
                .wasm_api = if (wasm_on) wasm_api.version else null,
            },
        };
        const text = try json.stringifyAlloc(arena, try msg.toJson(arena));
        if (!force and std.mem.eql(u8, text, x.last_status)) return null;
        const own = try x.gpa.dupe(u8, text);
        x.gpa.free(x.last_status);
        x.last_status = own;
        return msg;
    }

    pub fn foldersChanged(x: *Plugins) void {
        if (x.options.wasm) |w| w.foldersChanged();
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        const folders = x.options.folders.get(x.options.folders.ctx, arena.allocator()) catch return;
        x.lock();
        defer x.unlock();
        for (x.slots.values()) |slot| {
            for ([_]?*HostProcess{ slot.proc, slot.starting }) |h| if (h) |host| host.folders(folders);
        }
    }

    /// Ends every daemon part, as gasho-daemon is stopping: each runs its `stop` at once, its calls aborted (a service
    /// manager does not wait the drain of a hot reload), and is killed when it takes longer than its stop time. None
    /// starts again.
    pub fn stopAll(x: *Plugins) void {
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        var procs: std.ArrayList(*HostProcess) = .empty;
        {
            x.lock();
            defer x.unlock();
            x.closed = true;
            for (x.slots.keys(), x.slots.values()) |id, slot| x.halt(arena.allocator(), id, slot, &procs);
        }
        const one = struct {
            fn stop(h: *HostProcess) void {
                h.stop();
                h.release();
            }
        };
        var group: Io.Group = .init;
        for (procs.items) |h| group.concurrent(x.io, one.stop, .{h}) catch one.stop(h);
        if (x.options.wasm) |w| w.stopAll();
        group.await(x.io) catch group.cancel(x.io);
    }

    /// The components of plugin API 2, when they run here.
    pub fn components(x: *Plugins) ?WasmPlugins {
        return x.wasmHere();
    }

    /// What runs the components, whether they run now or not (what the Gasho server says it relays is kept there).
    pub fn componentHost(x: *Plugins) ?WasmPlugins {
        return x.options.wasm;
    }

    // ---- events ----

    fn onHost(ctx: *anyopaque, h: *HostProcess, event: plugin_host.HostEvent) void {
        const x: *Plugins = @ptrCast(@alignCast(ctx));
        switch (event) {
            .event => |e| x.onEvent(h, e.topic, e.data, e.retain),
            .exit => |code| x.ended(h, code),
        }
    }

    /// An event of a daemon part: passed on to the Gasho server at once when its topic had none in the last second;
    /// else the last one is passed on when the second ends.
    fn onEvent(x: *Plugins, h: *HostProcess, topic: []const u8, data: json.Value, retain: bool) void {
        x.lock();
        defer x.unlock();
        const i = for (x.slots.values(), 0..) |s, i| {
            if (s.proc == h or s.starting == h) break i;
        } else return;
        if (!x.slots.values()[i].entry.run) return;
        const id = x.slots.keys()[i];
        const key = std.mem.concat(x.gpa, u8, &.{ id, "\x00", topic }) catch return;
        const t = x.topics.get(key) orelse blk: {
            const t = x.gpa.create(Topic) catch return x.gpa.free(key);
            x.serial += 1;
            t.* = .{ .serial = x.serial };
            x.topics.put(x.gpa, key, t) catch {
                x.gpa.destroy(t);
                return x.gpa.free(key);
            };
            break :blk t;
        };
        // The map keeps its own key.
        defer if (x.topics.getKey(key).?.ptr != key.ptr) x.gpa.free(key);
        const wait = if (t.sent_at) |at| @max(at + event_every_ms - x.now(), 0) else 0;
        if (!t.timer and wait == 0) {
            t.sent_at = x.now();
            return x.pass(id, topic, data, retain);
        }
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        const own = clone(arena.allocator(), data) catch return arena.deinit();
        if (t.waiting) |*w| w.arena.deinit();
        t.waiting = .{ .arena = arena, .data = own, .retain = retain };
        if (t.timer) return;
        const task_key = x.gpa.dupe(u8, key) catch return;
        t.timer = true;
        x.tasks.concurrent(x.io, held, .{ x, task_key, t.serial, x.slots.values()[i].serial, wait }) catch {
            t.timer = false;
            x.gpa.free(task_key);
        };
    }

    /// Passes on the event a topic held back, when its second ends. `key` (in gpa) is "plugin\x00topic".
    fn held(x: *Plugins, key: []const u8, topic_serial: u64, serial: u64, wait: i64) Io.Cancelable!void {
        defer x.gpa.free(key);
        try x.io.sleep(.fromMilliseconds(wait), .awake);
        x.lock();
        defer x.unlock();
        const t = x.topics.get(key) orelse return;
        if (t.serial != topic_serial) return;
        t.timer = false;
        const at = std.mem.findScalar(u8, key, 0).?;
        const id = key[0..at];
        const slot = x.slotOf(id, serial) orelse return;
        if (!slot.entry.run) return;
        var waiting = t.waiting orelse return;
        t.waiting = null;
        defer waiting.arena.deinit();
        t.sent_at = x.now();
        x.pass(id, key[at + 1 ..], waiting.data, waiting.retain);
    }

    fn pass(x: *Plugins, plugin: []const u8, topic: []const u8, data: json.Value, retain: bool) void {
        x.options.send.send(x.options.send.ctx, .{ .@"plugin.event" = .{
            .data = data,
            .plugin = plugin,
            .retain = if (retain) true else null,
            .topic = topic,
        } });
    }

    /// Drops the topics of `plugin` (all with null), and what they held back.
    fn dropTopics(x: *Plugins, plugin: ?[]const u8) void {
        again: while (true) {
            var it = x.topics.iterator();
            while (it.next()) |e| {
                const key = e.key_ptr.*;
                if (plugin) |id| {
                    if (!(key.len > id.len and std.mem.startsWith(u8, key, id) and key[id.len] == 0)) continue;
                }
                const t = e.value_ptr.*;
                x.topics.removeByPtr(e.key_ptr);
                if (t.waiting) |*w| w.arena.deinit();
                x.gpa.destroy(t);
                x.gpa.free(key);
                continue :again;
            }
            break;
        }
    }

    // ---- processes ----

    /// Takes a slot's processes out, to be stopped (each counted, in `stops`), and forgets its restart and its events.
    fn halt(x: *Plugins, arena: Allocator, id: []const u8, slot: *Slot, stops: *std.ArrayList(*HostProcess)) void {
        x.dropTopics(id);
        slot.restart += 1;
        slot.backoff = backoff_ms;
        for ([_]*?*HostProcess{ &slot.proc, &slot.starting }) |place| {
            const h = place.* orelse continue;
            place.* = null;
            stops.append(arena, h) catch h.release();
        }
        x.wake();
    }

    fn spawnEnsure(x: *Plugins, id: []const u8, serial: u64) void {
        const own = x.gpa.dupe(u8, id) catch return;
        x.tasks.concurrent(x.io, ensureTask, .{ x, own, serial }) catch {
            x.gpa.free(own);
            log("plugins: a task could not start", .{});
        };
    }

    fn ensureTask(x: *Plugins, id: []const u8, serial: u64) Io.Cancelable!void {
        defer x.gpa.free(id);
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        defer arena.deinit();
        x.ensure(arena.allocator(), id, serial) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => log("plugin {s}: out of memory", .{id}),
        };
    }

    /// Whether the slot should be started for its version: nothing runs or starts it, and it did not fail.
    fn wantsStart(x: *Plugins, slot: *Slot) bool {
        if (!slot.entry.run or !x.options.enabled or x.closed) return false;
        const hash = slot.entry.hash;
        if (slot.proc) |h| if (h.alive() and std.mem.eql(u8, h.hash, hash)) return false;
        if (slot.starting) |h| if (std.mem.eql(u8, h.hash, hash)) return false;
        if (slot.failed) |f| if (std.mem.eql(u8, f.hash, hash)) return false;
        return true;
    }

    /// Starts the version the slot wants, unless it runs, starts, or failed already.
    fn ensure(x: *Plugins, arena: Allocator, id: []const u8, serial: u64) error{ OutOfMemory, Canceled }!void {
        const hash = blk: {
            x.lock();
            defer x.unlock();
            const slot = x.slotOf(id, serial) orelse return;
            if (!x.wantsStart(slot)) return;
            break :blk try arena.dupe(u8, slot.entry.hash);
        };
        const data_dir = try std.fs.path.join(arena, &.{ x.options.data_dir, id });
        var why: why_zig.Why = .{};
        const file = x.codeFile(arena, id, hash, &why) catch |e| switch (e) {
            error.Failed => return x.failEarly(id, serial, hash, why.text),
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        fs.makeDirs(x.io, data_dir, 0o700) catch |e| return x.failEarly(id, serial, hash, try why_zig.osError(arena, e));

        const host = blk: {
            x.lock();
            defer x.unlock();
            const slot = x.slotOf(id, serial) orelse return;
            if (x.closed or !std.mem.eql(u8, slot.entry.hash, hash) or !slot.entry.run) return;
            if (slot.starting) |h| if (std.mem.eql(u8, h.hash, hash)) return;
            const folders = try x.options.folders.get(x.options.folders.ctx, arena);
            const host = HostProcess.start(.{
                .gpa = x.gpa,
                .io = x.io,
                .github = x.options.github,
                .run_of = x.options.run,
                .events = .{ .ctx = x, .on = onHost },
                .reaper = &x.reaper,
            }, arena, id, hash, file, .{
                .machine = x.options.machine,
                .settings = slot.entry.settings,
                .local = .{ .folders = folders, .data_dir = data_dir },
            }, &why) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Failed => break :blk null,
            };
            if (slot.starting) |previous| x.tasks.concurrent(x.io, stopTask, .{previous}) catch previous.release();
            slot.starting = host.acquire();
            break :blk host;
        } orelse return x.failEarly(id, serial, hash, why.text);
        defer host.release();

        const not_started = try host.ready();
        // Ended on a task: it may ignore `stop`, and what failed is told without waiting for its end.
        if (not_started != null) {
            const ending = host.acquire();
            x.tasks.concurrent(x.io, stopTask, .{ending}) catch stopTask(ending);
        }
        var old: ?*HostProcess = null;
        var stop = false;
        {
            x.lock();
            defer x.unlock();
            const slot = x.slotOf(id, serial);
            if (slot == null) {
                stop = true;
            } else if (not_started) |text| {
                const s = slot.?;
                if (s.starting == host) {
                    s.starting = null;
                    host.release();
                }
                if (std.mem.eql(u8, s.entry.hash, hash)) {
                    const said = cut(text);
                    log("plugin {s}: version {s} did not start: {s}", .{ id, hash, said });
                    x.setFailed(s, hash, said, false);
                    x.wake();
                }
            } else {
                const s = slot.?;
                if (s.starting != host or !std.mem.eql(u8, s.entry.hash, hash) or !s.entry.run) {
                    if (s.starting == host) {
                        s.starting = null;
                        host.release();
                    }
                    stop = true;
                } else {
                    // Its count moves from `starting` to `proc`.
                    s.starting = null;
                    old = s.proc;
                    s.proc = host;
                    x.freeFailed(s);
                    if (old) |o| {
                        log("plugin {s}: version {s} runs (replacing {s})", .{ id, hash, o.hash });
                    } else log("plugin {s}: version {s} runs", .{ id, hash });
                    x.wake();
                }
            }
        }
        if (stop) return host.stop();
        if (old) |o| x.retire(o);
        x.status(false);
    }

    fn stopTask(h: *HostProcess) void {
        h.stop();
        h.release();
    }

    /// The version could not be started at all (no code, no folder, no Node.js): tried again with the next list.
    fn failEarly(x: *Plugins, id: []const u8, serial: u64, hash: []const u8, err: []const u8) void {
        const text = cut(err);
        {
            x.lock();
            defer x.unlock();
            if (x.slotOf(id, serial)) |slot| if (std.mem.eql(u8, slot.entry.hash, hash)) {
                log("plugin {s}: version {s} cannot start: {s}", .{ id, hash, text });
                x.setFailed(slot, hash, text, true);
                x.wake();
            };
        }
        x.status(false);
    }

    /// The running process of a plugin ended.
    fn ended(x: *Plugins, h: *HostProcess, code: ?i32) void {
        {
            x.lock();
            defer x.unlock();
            const i = for (x.slots.values(), 0..) |s, i| {
                if (s.proc == h) break i;
            } else return;
            const slot = x.slots.values()[i];
            const id = x.slots.keys()[i];
            slot.proc = null;
            defer h.release();
            var buf: [16]u8 = undefined;
            const code_text = if (code) |c| std.fmt.bufPrint(&buf, "{d}", .{c}) catch "?" else "null";
            log("plugin {s}: its process ended (exit code {s})", .{ id, code_text });
            const at = x.now();
            var k: usize = 0;
            while (k < slot.crashes.items.len) {
                if (at - slot.crashes.items[k] < crash_window_ms) k += 1 else _ = slot.crashes.orderedRemove(k);
            }
            slot.crashes.append(x.gpa, at) catch {};
            if (slot.crashes.items.len >= max_crashes) {
                x.setFailed(slot, h.hash, too_many_crashes, false);
                x.wake();
            } else {
                slot.restart += 1;
                const wait = slot.backoff;
                slot.backoff = @min(wait * 2, max_backoff_ms);
                if (x.gpa.dupe(u8, id)) |own| {
                    x.tasks.concurrent(x.io, restartLater, .{ x, own, slot.serial, slot.restart, wait }) catch x.gpa.free(own);
                } else |_| {}
            }
        }
        x.status(false);
    }

    fn restartLater(x: *Plugins, id: []const u8, serial: u64, restart: u64, wait: i64) Io.Cancelable!void {
        x.io.sleep(.fromMilliseconds(wait), .awake) catch |e| {
            x.gpa.free(id);
            return e;
        };
        const still = blk: {
            x.lock();
            defer x.unlock();
            break :blk if (x.slotOf(id, serial)) |s| s.restart == restart else false;
        };
        if (!still) return x.gpa.free(id);
        return x.ensureTask(id, serial);
    }

    // ---- code ----

    /// daemon.js of a version, from the cache or from the Gasho server. One fetch for all who want it at once.
    fn codeFile(x: *Plugins, arena: Allocator, id: []const u8, hash: []const u8, why: *why_zig.Why) error{ Failed, OutOfMemory, Canceled }![]const u8 {
        const key = try std.mem.concat(arena, u8, &.{ id, "\x00", hash });
        const file = try std.fs.path.join(arena, &.{ x.options.cache_dir, id, hash, "daemon.mjs" });
        var first = false;
        const fetch = blk: {
            x.lock();
            defer x.unlock();
            if (x.fetching.get(key)) |f| {
                f.refs += 1;
                break :blk f;
            }
            const f = try x.gpa.create(Fetch);
            f.* = .{};
            errdefer x.gpa.destroy(f);
            const own = try x.gpa.dupe(u8, key);
            errdefer x.gpa.free(own);
            try x.fetching.put(x.gpa, own, f);
            first = true;
            break :blk f;
        };
        defer {
            x.lock();
            fetch.refs -= 1;
            const last = fetch.refs == 0;
            x.unlock();
            if (last) {
                if (fetch.@"error") |e| x.gpa.free(e);
                x.gpa.destroy(fetch);
            }
        }
        if (!first) {
            try fetch.done.wait(x.io);
            if (fetch.@"error") |e| return why.fail(arena, "{s}", .{e});
            return file;
        }
        var failure: ?[]const u8 = no_code;
        defer {
            x.lock();
            if (failure) |f| fetch.@"error" = x.gpa.dupe(u8, f) catch null;
            const own = if (x.fetching.fetchRemove(key)) |kv| kv.key else null;
            x.unlock();
            if (own) |k| x.gpa.free(k);
            fetch.done.set(x.io);
        }
        x.fetchCode(arena, id, hash, key, file, why) catch |e| {
            if (e == error.Failed) failure = why.text;
            return e;
        };
        failure = null;
        return file;
    }

    fn fetchCode(
        x: *Plugins,
        arena: Allocator,
        id: []const u8,
        hash: []const u8,
        key: []const u8,
        file: []const u8,
        why: *why_zig.Why,
    ) error{ Failed, OutOfMemory, Canceled }!void {
        if (!valid(id, hash)) return why.fail(arena, "{s}", .{bad_plugin});
        if (fs.exists(x.io, file)) return;
        const code = try x.askCode(arena, id, hash, key, why);
        const dir = std.fs.path.dirname(file).?;
        const tmp = try std.fmt.allocPrint(arena, "{s}/daemon.mjs.{d}.tmp", .{ dir, std.c.getpid() });
        Io.Dir.cwd().createDirPath(x.io, dir) catch |e| return why.fail(arena, "{s}", .{try why_zig.osError(arena, e)});
        fs.write(x.io, tmp, code, .{}) catch |e| return why.fail(arena, "{s}", .{try why_zig.osError(arena, e)});
        fs.rename(x.io, tmp, file) catch |e| return why.fail(arena, "{s}", .{try why_zig.osError(arena, e)});
        prune(arena, x.io, try std.fs.path.join(arena, &.{ x.options.cache_dir, id }), hash) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    /// Sends plugin.code.get and waits for the code.
    fn askCode(x: *Plugins, arena: Allocator, id: []const u8, hash: []const u8, key: []const u8, why: *why_zig.Why) error{ Failed, OutOfMemory, Canceled }![]const u8 {
        var waiter: CodeWaiter = .{};
        {
            x.lock();
            defer x.unlock();
            try x.code.put(x.gpa, key, &waiter);
        }
        defer {
            x.lock();
            if (x.code.get(key) == &waiter) _ = x.code.remove(key);
            x.unlock();
            if (waiter.answer) |answer| switch (answer) {
                inline else => |text| x.gpa.free(text),
            };
        }
        const get: p.DaemonToHub = .{ .@"plugin.code.get" = .{ .hash = hash, .plugin = id } };
        while (true) {
            x.options.send.send(x.options.send.ctx, get);
            waiter.event.waitTimeout(x.io, .{ .duration = .{ .raw = code_wait, .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => {},
            };
            x.lock();
            defer x.unlock();
            waiter.event.reset();
            if (waiter.answer) |answer| switch (answer) {
                .ok => |code| return arena.dupe(u8, code),
                .err => |text| return why.fail(arena, "{s}", .{text}),
            };
            // Not asked again and no answer: its time is over.
            if (!waiter.ask_again) return why.fail(arena, "{s}", .{no_code});
            waiter.ask_again = false;
        }
    }
};

/// Whether the plugin has a daemon component that runs here.
pub fn runsComponent(entry: p.DaemonPluginEntry) bool {
    const w = entry.wasm orelse return false;
    if (!wasm_api.serves(w.api)) return false;
    for (w.components) |c| if (c.part == .daemon) return true;
    return false;
}

/// The names that may make folders: a plugin's id and a version's hash.
fn valid(id: []const u8, hash: []const u8) bool {
    if (id.len < 2 or id.len > 32 or !std.ascii.isLower(id[0])) return false;
    for (id[1..]) |c| if (!(std.ascii.isLower(c) or std.ascii.isDigit(c) or c == '-')) return false;
    if (hash.len != 16) return false;
    for (hash) |c| if (!(std.ascii.isDigit(c) or (c >= 'a' and c <= 'f'))) return false;
    return true;
}

/// The first `max` characters (UTF-16 code units, as `slice` counts them), in `arena` or of `s`. A pair cut in half
/// becomes U+FFFD.
pub fn jsSlice(arena: Allocator, s: []const u8, max: usize) Allocator.Error![]const u8 {
    var units: usize = 0;
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const wide: usize = if (n == 4) 2 else 1;
        if (units + wide > max) {
            if (units == max) return s[0..i];
            return std.mem.concat(arena, u8, &.{ s[0..i], "\u{FFFD}" });
        }
        units += wide;
        i += n;
    }
    return s;
}

/// What onSessionStop answered, as a notification: none without a title.
fn stopNotification(arena: Allocator, plugin: []const u8, said: ?json.Value) Allocator.Error!?p.PluginStopNotification {
    const v = said orelse return null;
    if (v != .object) return null;
    const title = trimmed(json.Value.asString(v.get("title")) orelse return null);
    if (title.len == 0) return null;
    var body: ?[]const u8 = null;
    if (json.Value.asString(v.get("body"))) |b| {
        const t = try jsSlice(arena, trimmed(b), stop_body_max);
        if (t.len != 0) body = t;
    }
    return .{ .body = body, .plugin = plugin, .title = try jsSlice(arena, title, stop_title_max) };
}

/// `str::trim`: the Unicode White_Space.
pub fn trimmed(s: []const u8) []const u8 {
    var start: usize = 0;
    var end: usize = 0;
    var i: usize = 0;
    var seen = false;
    while (i < s.len) {
        const n: usize = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const c: u21 = if (i + n <= s.len) std.unicode.utf8Decode(s[i..][0..n]) catch 0xfffd else 0xfffd;
        const space = switch (c) {
            0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
            else => false,
        };
        if (!space) {
            if (!seen) start = i;
            seen = true;
            end = @min(i + n, s.len);
        }
        i += n;
    }
    return if (seen) s[start..end] else "";
}

/// Keeps the newest `keep_versions` folders of a plugin's code, and `keep`.
fn prune(arena: Allocator, io: Io, base: []const u8, keep: []const u8) !void {
    var dir = try Io.Dir.cwd().openDir(io, base, .{ .iterate = true });
    defer dir.close(io);
    const Version = struct {
        name: []const u8,
        modified: i96,
        fn newer(_: void, a: @This(), b: @This()) bool {
            return a.modified > b.modified;
        }
    };
    var list: std.ArrayList(Version) = .empty;
    var it = dir.iterate();
    while (try it.next(io)) |e| {
        const st = dir.statFile(io, e.name, .{ .follow_symlinks = false }) catch continue;
        try list.append(arena, .{ .name = try arena.dupe(u8, e.name), .modified = st.mtime.nanoseconds });
    }
    std.mem.sort(Version, list.items, {}, Version.newer);
    if (list.items.len <= keep_versions) return;
    for (list.items[keep_versions..]) |v| {
        if (!std.mem.eql(u8, v.name, keep)) dir.deleteTree(io, v.name) catch {};
    }
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const Hub = @import("../../core/hub.zig").Hub;
const hub_answer_too_large = @import("../../core/hub.zig").answer_too_large;
const support = plugin_host.support;

test "plugins and versions that name folders" {
    try testing.expect(valid("github-review", "0123456789abcdef"));
    try testing.expect(!valid("G", "0123456789abcdef"));
    try testing.expect(!valid("a", "0123456789abcdef"));
    try testing.expect(!valid("../x", "0123456789abcdef"));
    try testing.expect(!valid("ok", "0123456789ABCDEF"));
    try testing.expect(!valid("ok", "0123"));
}

test "what a plugin says of a stop" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn said(al: Allocator, text: []const u8) !?p.PluginStopNotification {
            return stopNotification(al, "p", try json.parse(al, text));
        }
    }.said;
    try testing.expect(try stopNotification(a, "p", null) == null);
    try testing.expect(try of(a, "{\"title\":\"  \"}") == null);
    try testing.expect(try of(a, "{\"title\":5}") == null);
    const long = times("あ", 130);
    var n = (try of(a, "{\"title\":\" " ++ long ++ " \",\"body\":\" b \"}")).?;
    try testing.expectEqual(@as(usize, 120), try std.unicode.utf8CountCodepoints(n.title));
    try testing.expectEqualStrings("b", n.body.?);
    try testing.expectEqualStrings("p", n.plugin);
    n = (try of(a, "{\"title\":\"t\",\"body\":\"  \"}")).?;
    try testing.expect(n.body == null);
}

/// Components that cannot be got: each entry it is handed is a failure "offline".
const FakeWasm = struct {
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    entries: []const p.DaemonPluginEntry = &.{},

    fn of(ctx: *anyopaque) *FakeWasm {
        return @ptrCast(@alignCast(ctx));
    }
    fn update(ctx: *anyopaque, entries: []const p.DaemonPluginEntry) void {
        const f = of(ctx);
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        f.entries = clone(f.arena.allocator(), entries) catch &.{};
    }
    fn has(_: *anyopaque, _: []const u8) bool {
        return false;
    }
    fn request(_: *anyopaque, _: Allocator, _: WasmRequest) error{ OutOfMemory, Canceled }!Answer {
        return .{ .ok = null };
    }
    fn hears(_: *anyopaque) bool {
        return false;
    }
    fn sessionStop(_: *anyopaque, _: Allocator, _: []const u8, _: p.SessionWire) error{ OutOfMemory, Canceled }!?p.PluginStopNotification {
        return null;
    }
    fn status(ctx: *anyopaque, arena: Allocator) error{OutOfMemory}![]const p.DaemonPluginStatus {
        const f = of(ctx);
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        const out = try arena.alloc(p.DaemonPluginStatus, f.entries.len);
        for (f.entries, out) |e, *st| st.* = .{ .id = e.id, .sha256 = e.wasm.?.components[0].sha256, .state = .failed, .@"error" = "offline" };
        return out;
    }
    fn nothing(_: *anyopaque) void {}

    const vtable: WasmPlugins.VTable = .{
        .update = update,
        .has = has,
        .request = request,
        .hears_session_stop = hears,
        .session_stop = sessionStop,
        .status = status,
        .folders_changed = nothing,
        .stop_all = nothing,
    };
};

/// `text`, `n` times.
inline fn times(comptime text: []const u8, comptime n: usize) *const [text.len * n]u8 {
    return comptime blk: {
        @setEvalBranchQuota(n * 4 + 1000);
        var out: [text.len * n]u8 = undefined;
        for (0..n) |i| @memcpy(out[i * text.len ..][0..text.len], text);
        const done = out;
        break :blk &done;
    };
}

const v1 = "0000000000000001";
const v2 = "0000000000000002";
const old_version = "00000000000000ff";

fn entryOf(hash: []const u8) p.DaemonPluginEntry {
    return .{ .hash = hash, .id = "probe", .run = true, .session_stop = true, .settings = .empty };
}

const Response = struct { result: ?json.Value, @"error": ?[]const u8 };

/// A Plugins with what it sends.
const Probe = struct {
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,
    dir: []const u8 = "",
    gh: github.GhRunner = undefined,
    proxy: github.Proxy = undefined,
    wasm: FakeWasm,
    hub: ?*Hub = null,
    runner: *Plugins = undefined,
    mutex: Io.Mutex = .init,
    sent: std.ArrayList(p.DaemonToHub) = .empty,
    read: usize = 0,
    /// The events sent, with when.
    events: std.ArrayList(struct { topic: []const u8, data: json.Value, at: i64 }) = .empty,

    fn init(t: *Probe, enabled: bool, with_hub: bool) !void {
        const io = testing.io;
        t.* = .{
            .tmp = try fs.TempDir.init(io, testing.allocator, "plugins"),
            .arena = .init(testing.allocator),
            .wasm = .{ .arena = .init(testing.allocator) },
        };
        const a = t.arena.allocator();
        t.dir = std.mem.trimEnd(u8, try t.tmp.join(a, ""), "/");
        t.gh = .{ .bin = try support.fakeGh(a, t.dir) };
        t.proxy = .init(testing.allocator, io, t.gh.runner(), github.system_clock);
        if (with_hub) {
            t.hub = try Hub.init(testing.allocator, io);
            t.hub.?.ready.store(true, .seq_cst);
        }
        t.runner = try Plugins.create(testing.allocator, io, .{
            .cache_dir = try t.tmp.join(a, "cache"),
            .data_dir = try t.tmp.join(a, "data"),
            .machine = .{ .id = "m", .name = "host" },
            .send = .{ .ctx = t, .send = send },
            .session = .{ .ctx = t, .get = sessionOf },
            .folders = .{ .ctx = t, .get = foldersOf },
            .github = &t.proxy,
            .run = support.no_runs,
            .enabled = enabled,
            .wasm = .{ .ctx = &t.wasm, .vtable = &FakeWasm.vtable },
        });
    }

    fn deinit(t: *Probe) void {
        t.runner.destroy();
        if (t.hub) |h| h.deinit();
        t.proxy.deinit();
        t.wasm.arena.deinit();
        t.arena.deinit();
        t.tmp.deinit();
    }

    fn send(ctx: *anyopaque, m: p.DaemonToHub) void {
        const t: *Probe = @ptrCast(@alignCast(ctx));
        {
            t.mutex.lockUncancelable(testing.io);
            defer t.mutex.unlock(testing.io);
            const a = t.arena.allocator();
            const own = clone(a, m) catch return;
            t.sent.append(a, own) catch return;
            if (own == .@"plugin.event") {
                const e = own.@"plugin.event";
                t.events.append(a, .{
                    .topic = e.topic,
                    .data = e.data orelse json.Value{ .null = {} },
                    .at = Io.Clock.awake.now(testing.io).toMilliseconds(),
                }) catch return;
            }
        }
        if (t.hub) |h| h.send(m);
    }

    fn sessionOf(_: *anyopaque, _: Allocator, id: []const u8) error{ OutOfMemory, Canceled }!?p.SessionWire {
        if (!std.mem.eql(u8, id, "s1")) return null;
        return .{ .cwd = "/w", .managed = true, .repos = &.{}, .session_id = "s1" };
    }

    fn foldersOf(_: *anyopaque, _: Allocator) error{OutOfMemory}![]const []const u8 {
        return &.{"/f"};
    }

    /// The next message sent that is not passed over yet, for at most 10 s.
    fn next(t: *Probe) !p.DaemonToHub {
        for (0..1000) |_| {
            {
                t.mutex.lockUncancelable(testing.io);
                defer t.mutex.unlock(testing.io);
                if (t.read < t.sent.items.len) {
                    t.read += 1;
                    return t.sent.items[t.read - 1];
                }
            }
            try testing.io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.NothingSent;
    }

    fn status(t: *Probe, state: p.DaemonPluginStatusState) !p.DaemonPluginStatus {
        while (true) {
            const m = try t.next();
            if (m != .@"plugin.status") continue;
            for (m.@"plugin.status".plugins) |s| if (s.state == state) return s;
        }
    }

    fn running(t: *Probe, hash: []const u8) !void {
        while (true) {
            const s = try t.status(.running);
            if (std.mem.eql(u8, s.hash.?, hash)) return;
        }
    }

    fn codeAsked(t: *Probe, hash: []const u8) !void {
        while (true) {
            const m = try t.next();
            if (m == .@"plugin.code.get" and std.mem.eql(u8, m.@"plugin.code.get".hash, hash)) return;
        }
    }

    /// Hands over `code` as version `hash` once it is asked for.
    fn giveCode(t: *Probe, hash: []const u8, code: []const u8) !void {
        try t.codeAsked(hash);
        t.runner.onCode("probe", hash, code, null);
    }

    fn give(t: *Probe, hash: []const u8, file: []const u8) !void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        try t.giveCode(hash, try support.fixture(arena.allocator(), file));
    }

    fn call(t: *Probe, method: []const u8, session: ?[]const u8, params: ?[]const u8) !Response {
        t.mutex.lockUncancelable(testing.io);
        const value: ?json.Value = if (params) |text| try json.parse(t.arena.allocator(), text) else null;
        t.mutex.unlock(testing.io);
        var asked = try testing.io.concurrent(Plugins.request, .{ t.runner, Plugins.Request{
            .request_id = "r1",
            .plugin = "probe",
            .session_id = session,
            .method = method,
            .params = value,
            .timeout_ms = 10_000,
            .caller = "app",
        } });
        defer asked.await(testing.io) catch {};
        while (true) {
            const m = try t.next();
            if (m == .@"plugin.response") return .{ .result = m.@"plugin.response".result, .@"error" = m.@"plugin.response".@"error" };
        }
    }

    fn data(t: *Probe, name: []const u8) ![]const u8 {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        return t.tmp.join(t.arena.allocator(), name);
    }

    /// The last plugin.status sent, as JSON.
    fn lastStatus(t: *Probe) !json.Value {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        var i = t.sent.items.len;
        while (i > 0) {
            i -= 1;
            if (t.sent.items[i] == .@"plugin.status") return t.sent.items[i].toJson(t.arena.allocator());
        }
        return error.NoStatus;
    }
};

fn fileThere(file: []const u8) bool {
    return fs.exists(testing.io, file);
}

// 4rtofl/Gasho.Daemon#343: with no Beta feature to enable, a plugin with a component runs it (here it cannot be got, so
// it fails with why) and plugin.status says the plugin API 2 served. A component of a plugin API 2 this gasho-daemon
// does not serve is not run, and with GASHO_PLUGINS=none nothing runs: daemon.js, as before.
test "the component runs in place of daemon js with no beta feature" {
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    const sha = times("a", 64);
    var with = entryOf("0123456789abcdef");
    with.wasm = .{ .api = "2.0", .components = &.{.{ .part = .daemon, .sha256 = sha, .size = 10 }} };
    t.runner.update(&.{with});
    t.runner.status(true);
    var st = try t.lastStatus();
    try testing.expectEqualStrings(wasm_api.version, json.Value.asString(st.get("wasmApi")).?);
    var plugins = json.Value.asArray(st.get("plugins")).?;
    try testing.expectEqual(@as(usize, 1), plugins.len);
    try testing.expectEqualStrings(sha, json.Value.asString(plugins[0].get("sha256")).?);
    try testing.expectEqualStrings("failed", json.Value.asString(plugins[0].get("state")).?);
    try testing.expectEqualStrings("offline", json.Value.asString(plugins[0].get("error")).?);
    // A component of a plugin API 2 this gasho-daemon does not serve is not run: daemon.js is.
    var newer = with;
    newer.wasm.?.api = "2.99";
    t.runner.update(&.{newer});
    t.runner.status(true);
    st = try t.lastStatus();
    plugins = json.Value.asArray(st.get("plugins")).?;
    try testing.expect(plugins[0].get("sha256") == null);

    // With GASHO_PLUGINS=none, no component runs, and no plugin API 2 is said.
    var none: Probe = undefined;
    try none.init(false, false);
    defer none.deinit();
    none.runner.update(&.{with});
    none.runner.status(true);
    st = try none.lastStatus();
    try testing.expect(st.get("wasmApi") == null);
    try testing.expectEqual(@as(usize, 0), none.wasm.entries.len);
}

// A daemon part that says it failed and does not end: plugin.status says so at once, not after its process is killed.
test "a daemon part that fails to start is told of before its process ends" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    t.runner.update(&.{entryOf(v1)});
    try t.giveCode(v1,
        \\import fs from "node:fs";
        \\process.on("SIGTERM", () => {});
        \\fs.writeSync(3, '{"t":"failed","error":"no"}\n');
        \\setInterval(() => {}, 1000);
        \\
    );
    const from = Io.Clock.awake.now(testing.io);
    const s = try t.status(.failed);
    try testing.expectEqualStrings("no", s.@"error".?);
    try testing.expect(from.untilNow(testing.io, .awake).toSeconds() < 4);
}

test "runs reloads restarts and stops a daemon part" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    t.runner.update(&.{entryOf(v1)});
    try t.give(v1, support.v1_32);
    var s = try t.status(.running);
    try testing.expectEqualStrings(v1, s.hash.?);
    try testing.expect(fs.exists(io, try t.data("cache/probe/" ++ v1 ++ "/daemon.mjs")));

    // A call, and one about a session.
    var r = try t.call("echo", null, "{\"x\":1}");
    try testing.expect(json.Value.eql(try json.parse(a, "{\"x\":1}"), r.result.?.get("params").?));
    try testing.expect(r.@"error" == null);
    r = try t.call("echo", "s1", null);
    try testing.expectEqualStrings("/w", json.Value.asString(r.result.?.get("session").?.get("cwd")).?);
    r = try t.call("echo", "s9", null);
    try testing.expect(r.result == null);
    try testing.expectEqualStrings(no_session, r.@"error".?);
    try testing.expectEqualStrings(failed_text, (try t.call("crash", null, null)).@"error".?);
    try testing.expectEqualStrings("not like this", (try t.call("fail", null, null)).@"error".?);

    // What the plugins say of a session that stopped.
    try testing.expect(t.runner.hearsSessionStop());
    const n = (try t.runner.sessionStop(a, "s1")).?;
    try testing.expectEqualStrings("probe", n.plugin);
    try testing.expectEqualStrings("done s1", n.title);
    try testing.expectEqualStrings("/w", n.body.?);
    try testing.expect(try t.runner.sessionStop(a, "s9") == null);

    // Events: at most one a second for each topic, the last of those in between.
    for ([_][]const u8{ "1", "2", "3" }) |number| {
        _ = try t.call("emit", null, try std.fmt.allocPrint(a, "{{\"topic\":\"t\",\"data\":{s}}}", .{number}));
    }
    var seen: [8]i64 = undefined;
    var at: [8]i64 = undefined;
    var count: usize = 0;
    for (0..300) |_| {
        {
            t.mutex.lockUncancelable(io);
            defer t.mutex.unlock(io);
            count = 0;
            for (t.events.items) |e| if (std.mem.eql(u8, e.topic, "t")) {
                seen[count] = json.Value.asInt(e.data).?;
                at[count] = e.at;
                count += 1;
            };
        }
        if (count > 0 and seen[count - 1] == 3) break;
        try io.sleep(.fromMilliseconds(10), .awake);
    }
    try testing.expectEqualSlices(i64, &.{ 1, 3 }, seen[0..count]);
    try testing.expect(at[1] - at[0] >= 900);

    // A new version replaces the old one (hot reload).
    t.runner.update(&.{entryOf(v2)});
    try t.give(v2, support.v1_32);
    try t.running(v2);

    // One that ends by itself is started again.
    try testing.expectEqualStrings("exiting", json.Value.asString((try t.call("exit", null, null)).result).?);
    _ = try t.status(.stopped);
    s = try t.status(.running);
    try testing.expectEqualStrings(v2, s.hash.?);

    // A daemon.js of an older SDK fails with its reason; the version before goes on taking the calls.
    t.runner.update(&.{entryOf(old_version)});
    try t.give(old_version, support.v1_31);
    s = try t.status(.failed);
    try testing.expectEqualStrings("このプラグインの daemon.js は古い SDK でビルドされています。SDK 1.32 以降でビルドし直してください。", s.@"error".?);

    // gasho-daemon stops: the daemon part runs its `stop`.
    const stopped_file = try t.data("data/probe/stopped");
    fs.removeQuietly(io, stopped_file);
    const from = Io.Clock.awake.now(io);
    t.runner.stopAll();
    try testing.expect(fs.exists(io, stopped_file));
    try testing.expect(from.untilNow(io, .awake).toSeconds() < 5);
}

// 4rtofl/Gasho.Daemon#456, 2: the SDK says so itself past 15 MB, and it is not said again; gasho-daemon does for a
// daemon.js whose SDK does not.
test "an answer of a daemon js too large for the gasho server is an error said once" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init(true, true);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const checks = try support.replaced(a, try support.fixture(a, support.v1_32), "nothing: () => void 0,", "nothing: () => \"x\".repeat(17 * 1024 * 1024),");
    const does_not = try support.replaced(a, checks, "var MAX_RESULT_BYTES = 15728640;", "var MAX_RESULT_BYTES = Infinity;");
    const cases = [_]struct { version: []const u8, code: []const u8, said: []const u8 }{
        .{ .version = v1, .code = checks, .said = "nothing の答えが大きすぎます（JSON にして 15MB まで）。" },
        .{ .version = v2, .code = does_not, .said = hub_answer_too_large },
    };
    const hub = t.hub.?;
    for (cases) |case| {
        t.runner.update(&.{entryOf(case.version)});
        try t.giveCode(case.version, case.code);
        try t.running(case.version);
        _ = try t.call("nothing", null, null);
        // What the Gasho server got.
        const sent = blk: {
            for (0..1000) |_| {
                {
                    hub.mutex.lockUncancelable(io);
                    defer hub.mutex.unlock(io);
                    while (hub.out.items.len > 0) {
                        const text = hub.out.orderedRemove(0);
                        defer testing.allocator.free(text);
                        if (std.mem.find(u8, text, "\"type\":\"plugin.response\"") != null) break :blk try a.dupe(u8, text);
                    }
                }
                try io.sleep(.fromMilliseconds(10), .awake);
            }
            return error.NothingSent;
        };
        try testing.expect(sent.len < 1000);
        const want = try std.fmt.allocPrint(a, "{{\"type\":\"plugin.response\",\"requestId\":\"r1\",\"error\":\"{s}\"}}", .{case.said});
        try testing.expect(json.Value.eql(try json.parse(a, want), try json.parse(a, sent)));
    }
    // The daemon part goes on.
    const r = try t.call("echo", null, "1");
    try testing.expectEqual(@as(?i64, 1), json.Value.asInt(r.result.?.get("params")));
}

// 4rtofl/Gasho.Epic#1652: the version that runs is asked for again while a new one starts, and goes on running; the new
// one, asked for again after that, starts.
test "a version taken back while it started starts when it is asked for again" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    t.runner.update(&.{entryOf(v1)});
    try t.give(v1, support.v1_32);
    _ = try t.status(.running);

    // The new version starts once the file "go" is in its data-dir.
    const start = "\t\tdataDir$1 = ctx.dataDir;\n";
    const held_start = start ++ "\t\tfs.writeFileSync(path.join(dataDir$1, \"starting\"), \"\");\n" ++
        "\t\twhile (!fs.existsSync(path.join(dataDir$1, \"go\"))) await new Promise((r) => setTimeout(r, 20));\n";
    t.runner.update(&.{entryOf(v2)});
    try t.giveCode(v2, try support.replaced(a, try support.fixture(a, support.v1_32), start, held_start));
    try support.until(try t.data("data/probe/starting"), fileThere);
    t.runner.update(&.{entryOf(v1)});
    try fs.write(testing.io, try t.data("data/probe/go"), "", .{});
    // It has started, and is stopped: it is not asked for any more.
    try support.until(try t.data("data/probe/stopped"), fileThere);
    var r = try t.call("echo", null, "1");
    try testing.expectEqual(@as(?i64, 1), json.Value.asInt(r.result.?.get("params")));

    t.runner.update(&.{entryOf(v2)});
    try t.running(v2);
    r = try t.call("echo", null, "2");
    try testing.expectEqual(@as(?i64, 2), json.Value.asInt(r.result.?.get("params")));
    t.runner.stopAll();
}

/// Runs a daemon part with `on_session_stop` in place of its own onSessionStop.
fn stoppingWith(t: *Probe, on_session_stop: []const u8) !void {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    t.runner.update(&.{entryOf(v1)});
    try t.giveCode(v1, try support.replaced(a, try support.fixture(a, support.v1_32), support.on_session_stop, on_session_stop));
    _ = try t.status(.running);
}

// plugins.test.ts:214
test "on session stops long notification is cut before it goes to the gasho server" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    try stoppingWith(&t, "\tonSessionStop: () => ({ title: \"  \" + \"長\".repeat(1000), body: \"本\".repeat(1000) }),\n");
    const n = (try t.runner.sessionStop(arena.allocator(), "s1")).?;
    try testing.expectEqualStrings(times("本", stop_body_max), n.body.?);
    try testing.expectEqualStrings("probe", n.plugin);
    try testing.expectEqualStrings(times("長", stop_title_max), n.title);
    t.runner.stopAll();
}

// plugins.test.ts:225
test "on session stop that does not answer in time leaves gashos own notification" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    try stoppingWith(&t, "\tonSessionStop: (ctx) => new Promise((r) => ctx.signal.addEventListener(\"abort\", () => r({ title: \"遅い\" }))),\n");
    const from = Io.Clock.awake.now(testing.io);
    try testing.expect(try t.runner.sessionStop(arena.allocator(), "s1") == null);
    try testing.expect(from.untilNow(testing.io, .awake).toMilliseconds() < session_stop_time.toMilliseconds() + 1000);
    t.runner.stopAll();
}

test "turned off by GASHO_PLUGINS none" {
    var t: Probe = undefined;
    try t.init(false, false);
    defer t.deinit();
    t.runner.update(&.{entryOf(v1)});
    const s = try t.status(.off);
    try testing.expectEqualStrings("probe", s.id);
    const r = try t.call("echo", null, null);
    try testing.expect(r.result == null);
    try testing.expectEqualStrings(not_here, r.@"error".?);
}

// 4rtofl/Gasho.Daemon#487, 2: a daemon.js that fails with an error larger than a message may be does not keep the state
// of the other plugins from the Gasho server.
test "a long error of daemon js leaves plugin status with every plugin" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init(true, true);
    defer t.deinit();
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    t.runner.update(&.{entryOf(v1)});
    try t.give(v1, support.v1_32);
    _ = try t.status(.running);

    var bad = entryOf(v2);
    bad.id = "bad";
    try bad.settings.put(a, "failStart", .{ .bool = true });
    t.runner.update(&.{ entryOf(v1), bad });
    try t.codeAsked(v2);
    var code = try support.replaced(a, try support.fixture(a, support.v1_32), "\"start failed\"", "\"x\".repeat(17 * 1024 * 1024)");
    // It ends soon after it has told why: later here, for a slow machine to have read all of it.
    code = try support.replaced(a, code, "setTimeout(() => process.exit(1), 100);", "setTimeout(() => process.exit(1), 60000);");
    t.runner.onCode("bad", v2, code, null);
    const hub = t.hub.?;
    for (0..6000) |_| {
        {
            hub.mutex.lockUncancelable(io);
            defer hub.mutex.unlock(io);
            while (hub.out.items.len > 0) {
                const text = hub.out.orderedRemove(0);
                defer testing.allocator.free(text);
                const m = try json.parse(a, text);
                if (!std.mem.eql(u8, json.Value.asString(m.get("type")) orelse "", "plugin.status")) continue;
                var failed: ?json.Value = null;
                var runs: ?json.Value = null;
                for (json.Value.asArray(m.get("plugins")).?) |plugin| {
                    const id = json.Value.asString(plugin.get("id")).?;
                    if (std.mem.eql(u8, id, "bad")) failed = plugin;
                    if (std.mem.eql(u8, id, "probe")) runs = plugin;
                }
                const f = failed orelse continue;
                const r = runs orelse continue;
                if (!std.mem.eql(u8, json.Value.asString(f.get("state")).?, "failed")) continue;
                try testing.expectEqualStrings(times("x", 2000), json.Value.asString(f.get("error")).?);
                try testing.expectEqualStrings("running", json.Value.asString(r.get("state")).?);
                return;
            }
        }
        try io.sleep(.fromMilliseconds(10), .awake);
    }
    return error.NotSaid;
}

test "code not handed over is a failure tried again" {
    var t: Probe = undefined;
    try t.init(true, false);
    defer t.deinit();
    t.runner.update(&.{entryOf(v1)});
    try t.codeAsked(v1);
    t.runner.onCode("probe", v1, null, "gone");
    const s = try t.status(.failed);
    try testing.expectEqualStrings("gone", s.@"error".?);
    const r = try t.call("echo", null, null);
    try testing.expect(r.result == null);
    try testing.expectEqualStrings("このプラグインを動かせません：gone", r.@"error".?);
    // The next list asks again.
    t.runner.update(&.{entryOf(v1)});
    try t.codeAsked(v1);
}
