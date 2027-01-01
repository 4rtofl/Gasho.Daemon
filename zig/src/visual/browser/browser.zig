// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! IntegratedBrowser (browser.rs, 4rtofl/Gasho.Epic#1554): each session may have a Chromium without a window, whose
//! pages an app shows in a panel and operates. Gasho.Hub's docs/browser.md says how the messages go; docs/browser.md
//! here says how this side is made.
//!
//! `Browsers` hands the messages of each view to the browser of its session (run.zig), a task of its own that holds the
//! Chromium (process.zig, spoken to with cdp.zig), the tabs (tab.zig) and the views (view.zig). The browser is started
//! when a view opens and let go after a while without one. Its cookies are in a folder of the session's
//! (browser/profiles/), which goes with the session.
//!
//!     const b = try Browsers.create(gpa, io, state_dir, env, hooks);   // env: what the Chromiums run with
//!     const opening = try b.begin(view);                               // as browser.open comes
//!     b.openBegun(opening, session, .{ w, h, scale }, url);            // or b.noSession(opening)
//!     b.onMessage(in);                                                 // every other browser.* (takes `in`)
//!     b.info(session);  b.rekey(from, to);  b.remove(session);  b.closeViews();  b.stopAll();  b.destroy();

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Arena = std.heap.ArenaAllocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const why_zig = @import("../../base/why.zig");
const Why = why_zig.Why;
const log = @import("../../base/log.zig").log;
const hub = @import("../../core/hub.zig");
const protocol = @import("../../proto/protocol.zig");
const chromium = @import("chromium.zig");
const ports_zig = @import("ports.zig");
const run_zig = @import("run.zig");
const view_zig = @import("view.zig");
pub const unique = @import("unique.zig").unique;
const replace = @import("unique.zig").replace;
pub const written = @import("address.zig").written;

const Run = run_zig.Run;
const Msg = run_zig.Msg;
const Gate = run_zig.Gate;
const Size = view_zig.Size;

/// The Chromiums that may run on one working server at a time.
pub const max_running = 8;
/// How long a session may be missing from the lists before its browser and its data go: a list that fails to be read
/// for a while takes nothing away.
pub const missing_time: Io.Duration = .fromSeconds(10 * 60);
/// How long the end of gasho-daemon waits for the Chromiums to end.
const stop_wait: Io.Duration = .fromSeconds(6);

pub const no_session = "セッションが見つかりません。";

/// The file in a browser's folder that says whose it is.
const session_file = "session";

/// What the browsers tell and ask of the daemon.
pub const Hooks = struct {
    ctx: *anyopaque,
    /// Sends to the Gasho server.
    send: *const fn (ctx: *anyopaque, m: protocol.DaemonToHub) void,
    /// The bytes waiting to be written to the Gasho server.
    pending: *const fn (ctx: *anyopaque) usize,
    /// Called when what `info` gives has changed.
    changed: *const fn (ctx: *anyopaque) void,
};

/// Where Chromium comes from.
pub const Source = struct {
    ctx: ?*anyopaque = null,
    /// Finds it; given the folder that a download is put in.
    find: *const fn (ctx: ?*anyopaque, a: Allocator, io: Io, dir: []const u8) Allocator.Error!?[]const u8 = findHere,
    download: ?chromium.Download = chromium.forThisMachine(),
    /// Whether this machine would not let a downloaded one have its sandbox.
    barred: *const fn (ctx: ?*anyopaque) bool = barredHere,

    fn findHere(_: ?*anyopaque, a: Allocator, io: Io, dir: []const u8) Allocator.Error!?[]const u8 {
        return chromium.find(a, io, dir);
    }

    fn barredHere(_: ?*anyopaque) bool {
        var threaded: Io.Threaded = .init_single_threaded;
        return chromium.barsSandbox(threaded.io(), "/proc");
    }
};

/// What a browser's task tells the others.
const Slot = struct {
    run: *Run,
    /// Its Chromium runs or starts.
    live: bool = false,
    /// Run.inUse.
    in_use: bool = false,
    used: Io.Timestamp,
    /// The number of its tabs, while it is ready.
    tabs: ?usize = null,
    /// The process group of its Chromium.
    group: ?i32 = null,
};

/// A session's browser: its folder, and its task once a view opened it.
pub const Session = struct {
    folder: []u8,
    key: ?u64 = null,
    missing_since: ?Io.Timestamp = null,
};

/// A view being opened (`begin`), by its ID: each has one of its own.
pub const Opening = struct { view: []u8 };

pub const Browsers = struct {
    gpa: Allocator,
    io: Io,
    /// The state folder's browser/.
    dir: []const u8,
    env: []const util.EnvVar,
    /// Holds `dir`, `env` and `made`.
    own: Arena,
    source: Source,
    hooks: Hooks,
    /// How a download's bytes are asked for.
    web: chromium.Web = .{},
    /// When this gasho-daemon started, for the IDs of the tabs.
    made: []const u8,
    slots_mutex: Io.Mutex = .init,
    slots: std.array_hash_map.Auto(u64, Slot) = .empty,
    views_mutex: Io.Mutex = .init,
    /// The browser (its slot) of each view.
    views: std.array_hash_map.String(u64) = .empty,
    installing: Io.Mutex = .init,
    sessions_mutex: Io.Mutex = .init,
    /// By session.
    sessions: std.array_hash_map.String(Session) = .empty,
    /// The views being opened: one closed meanwhile is taken out, and then not opened.
    opening_mutex: Io.Mutex = .init,
    opening: std.array_hash_map.String(void) = .empty,
    keys: u64 = 1,
    /// Every browser's task that was made, freed by `destroy`.
    runs: std.ArrayList(*Run) = .empty,
    /// The browsers' tasks and what they start.
    tasks: Io.Group = .init,
    /// What reads and writes the Chromiums' pipes: ends once each Chromium is let go.
    pipes: Io.Group = .init,

    /// `state_dir`: the browsers' files are in its browser/. `env`: what the Chromiums run with (copied).
    pub fn create(gpa: Allocator, io: Io, state_dir: []const u8, env: []const util.EnvVar, hooks: Hooks) !*Browsers {
        const dir = try std.fmt.allocPrint(gpa, "{s}/browser", .{state_dir});
        defer gpa.free(dir);
        return createWith(gpa, io, dir, env, .{}, hooks);
    }

    pub fn createWith(gpa: Allocator, io: Io, dir: []const u8, env: []const util.EnvVar, source: Source, hooks: Hooks) !*Browsers {
        const b = try gpa.create(Browsers);
        errdefer gpa.destroy(b);
        var own: Arena = .init(gpa);
        errdefer own.deinit();
        const a = own.allocator();
        const vars = try a.alloc(util.EnvVar, env.len);
        for (env, vars) |v, *o| o.* = .{ try a.dupe(u8, v[0]), try a.dupe(u8, v[1]) };
        const own_dir = try a.dupe(u8, dir);
        const made = try std.fmt.allocPrint(a, "{x}", .{@as(u64, @intCast(util.nowMs()))});
        b.* = .{ .gpa = gpa, .io = io, .dir = own_dir, .env = vars, .own = own, .source = source, .hooks = hooks, .made = made };
        b.scan() catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => {},
        };
        return b;
    }

    /// The folders that an earlier run left.
    fn scan(b: *Browsers) !void {
        var arena: Arena = .init(b.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const profiles = try std.fmt.allocPrint(a, "{s}/profiles", .{b.dir});
        var d = try Io.Dir.cwd().openDir(b.io, profiles, .{ .iterate = true });
        defer d.close(b.io);
        var it = d.iterate();
        var folders: std.ArrayList([]const u8) = .empty;
        while (try it.next(b.io)) |e| try folders.append(a, try std.fmt.allocPrint(a, "{s}/{s}", .{ profiles, e.name }));
        for (folders.items) |folder| {
            const file = try std.fmt.allocPrint(a, "{s}/" ++ session_file, .{folder});
            const session = fs.readText(a, b.io, file) catch |e| {
                // Nobody's: its making or its removal was cut off.
                if (e == error.FileNotFound) Io.Dir.cwd().deleteTree(b.io, folder) catch {};
                continue;
            };
            try b.insertSession(session, folder);
        }
    }

    /// Adds or replaces. The sessions' lock is held, or nobody else is there.
    fn insertSession(b: *Browsers, session: []const u8, folder: []const u8) Allocator.Error!void {
        const gpa = b.gpa;
        const own_folder = try gpa.dupe(u8, folder);
        errdefer gpa.free(own_folder);
        if (b.sessions.getPtr(session)) |s| {
            gpa.free(s.folder);
            s.* = .{ .folder = own_folder };
            return;
        }
        const key = try gpa.dupe(u8, session);
        errdefer gpa.free(key);
        try b.sessions.put(gpa, key, .{ .folder = own_folder });
    }

    /// Lets go of everything, killing what still runs. After `stopAll`, or instead of it.
    pub fn destroy(b: *Browsers) void {
        const gpa = b.gpa;
        const io = b.io;
        b.tasks.cancel(io);
        for (b.runs.items) |r| r.destroy();
        b.runs.deinit(gpa);
        b.pipes.cancel(io);
        b.slots.deinit(gpa);
        for (b.views.keys()) |k| gpa.free(k);
        b.views.deinit(gpa);
        for (b.opening.keys()) |k| gpa.free(k);
        b.opening.deinit(gpa);
        for (b.sessions.keys(), b.sessions.values()) |k, s| {
            gpa.free(k);
            gpa.free(s.folder);
        }
        b.sessions.deinit(gpa);
        b.own.deinit();
        gpa.destroy(b);
    }

    pub fn send(b: *Browsers, m: protocol.DaemonToHub) void {
        b.hooks.send(b.hooks.ctx, m);
    }

    pub fn pending(b: *Browsers) usize {
        return b.hooks.pending(b.hooks.ctx);
    }

    /// Makes room for the browser `key` to run, if need be by letting go of the one that has not been used for the
    /// longest. False when all are in use.
    pub fn takeRoom(b: *Browsers, key: u64) bool {
        b.slots_mutex.lockUncancelable(b.io);
        defer b.slots_mutex.unlock(b.io);
        if (b.slots.get(key)) |s| if (s.live) return true;
        var live: usize = 0;
        var oldest: ?*Slot = null;
        for (b.slots.values()) |*s| {
            if (!s.live) continue;
            live += 1;
            if (!s.in_use and (oldest == null or s.used.nanoseconds < oldest.?.used.nanoseconds)) oldest = s;
        }
        if (live >= max_running) {
            const s = oldest orelse return false;
            s.live = false;
            _ = s.run.mail.put(b.io, b.gpa, .rest);
        }
        if (b.slots.getPtr(key)) |s| s.live = true;
        return true;
    }

    pub fn publish(b: *Browsers, key: u64, live: bool, in_use: bool, tabs: ?usize, group: ?i32) void {
        {
            b.slots_mutex.lockUncancelable(b.io);
            defer b.slots_mutex.unlock(b.io);
            const s = b.slots.getPtr(key) orelse return;
            if (in_use or s.in_use) s.used = Io.Clock.awake.now(b.io);
            s.live = live;
            s.in_use = in_use;
            s.group = group;
            const same = s.tabs == tabs;
            s.tabs = tabs;
            if (same) return;
        }
        b.hooks.changed(b.hooks.ctx);
    }

    /// The view did not open.
    pub fn forgetView(b: *Browsers, view: []const u8) void {
        b.views_mutex.lockUncancelable(b.io);
        defer b.views_mutex.unlock(b.io);
        if (b.views.fetchSwapRemove(view)) |kv| b.gpa.free(kv.key);
    }

    /// browser.open, as soon as it comes: from now on a close finds the view, though its session is still to be looked
    /// for (then `openBegun`, or `noSession`).
    pub fn begin(b: *Browsers, view: []const u8) Allocator.Error!Opening {
        const gpa = b.gpa;
        const own = try gpa.dupe(u8, view);
        errdefer gpa.free(own);
        b.opening_mutex.lockUncancelable(b.io);
        defer b.opening_mutex.unlock(b.io);
        if (!b.opening.contains(view)) {
            const key = try gpa.dupe(u8, view);
            errdefer gpa.free(key);
            try b.opening.put(gpa, key, {});
        }
        return .{ .view = own };
    }

    /// Takes the view out of those being opened; false when it is not there. The lock is held.
    fn takeOpening(b: *Browsers, view: []const u8) bool {
        const kv = b.opening.fetchSwapRemove(view) orelse return false;
        b.gpa.free(kv.key);
        return true;
    }

    /// Opens a view of the session's browser, starting it if it does not run; answered with browser.opened. The caller
    /// has made sure that there is such a session. One closed meanwhile is not opened, and gets no answer.
    pub fn openBegun(b: *Browsers, o: Opening, session: []const u8, size: struct { i64, i64, f64 }, url: ?[]const u8) void {
        const gpa = b.gpa;
        const view = o.view;
        defer gpa.free(view);
        // Held until the browser is told of it: a close finds it here, or there.
        b.opening_mutex.lockUncancelable(b.io);
        defer b.opening_mutex.unlock(b.io);
        if (!b.takeOpening(view)) return;
        var arena: Arena = .init(gpa);
        defer arena.deinit();
        const key = b.keyOf(arena.allocator(), session) catch |e| {
            const a = arena.allocator();
            const text = why_zig.osError(a, e) catch return;
            log("browser: could not make a session's folder: {s}", .{text});
            const told = std.fmt.allocPrint(a, "ブラウザーのフォルダーを作れませんでした：{s}", .{text}) catch return;
            return b.refuse(view, .failed, told);
        };
        {
            b.views_mutex.lockUncancelable(b.io);
            defer b.views_mutex.unlock(b.io);
            if (b.views.getPtr(view)) |k| k.* = key else {
                const own = gpa.dupe(u8, view) catch return;
                b.views.put(gpa, own, key) catch return gpa.free(own);
            }
        }
        const job = gpa.create(Arena) catch return;
        job.* = .init(gpa);
        const a = job.allocator();
        const own_view = a.dupe(u8, view) catch return freeArena(job);
        const own_url: ?[]const u8 = if (url) |u| a.dupe(u8, u) catch return freeArena(job) else null;
        if (!b.tell(key, .{ .open = .{ .arena = job, .view = own_view, .size = Size.init(size[0], size[1], size[2]), .url = own_url } })) freeArena(job);
    }

    fn freeArena(a: *Arena) void {
        const gpa = a.child_allocator;
        a.deinit();
        gpa.destroy(a);
    }

    pub fn noSession(b: *Browsers, o: Opening) void {
        defer b.gpa.free(o.view);
        const there = there: {
            b.opening_mutex.lockUncancelable(b.io);
            defer b.opening_mutex.unlock(b.io);
            break :there b.takeOpening(o.view);
        };
        if (there) b.refuse(o.view, .noSession, no_session);
    }

    fn refuse(b: *Browsers, view: []const u8, reason: protocol.BrowserRefusalReason, text: []const u8) void {
        b.send(.{ .@"browser.opened" = .{ .@"error" = text, .reason = reason, .view = view } });
    }

    /// The task of the session's browser, made if there is none.
    fn keyOf(b: *Browsers, a: Allocator, session: []const u8) !u64 {
        const gpa = b.gpa;
        const io = b.io;
        b.sessions_mutex.lockUncancelable(io);
        defer b.sessions_mutex.unlock(io);
        const folder = if (b.sessions.getPtr(session)) |s| folder: {
            if (s.key) |k| return k;
            break :folder try a.dupe(u8, s.folder);
        } else try newFolder(a, io, b.dir, session);
        const key = b.keys;
        b.keys += 1;
        const r = try Run.create(b, key, folder);
        b.runs.append(gpa, r) catch |e| {
            r.destroy();
            return e;
        };
        {
            b.slots_mutex.lockUncancelable(io);
            defer b.slots_mutex.unlock(io);
            try b.slots.put(gpa, key, .{ .run = r, .used = Io.Clock.awake.now(io) });
        }
        try b.tasks.concurrent(io, Run.run, .{r});
        try b.insertSession(session, folder);
        b.sessions.getPtr(session).?.key = key;
        return key;
    }

    /// Puts a message to the browser `key`; false when it is not taken (and still the caller's).
    fn tell(b: *Browsers, key: u64, m: Msg) bool {
        b.slots_mutex.lockUncancelable(b.io);
        defer b.slots_mutex.unlock(b.io);
        const s = b.slots.get(key) orelse return false;
        return s.run.mail.put(b.io, b.gpa, m);
    }

    /// A message of the Gasho server about a view (every browser.* but browser.open). It takes `in`.
    pub fn onMessage(b: *Browsers, in: *hub.Incoming) void {
        var kept = false;
        defer if (!kept) in.deinit();
        // A refusal of a message whose view the Gasho server could not read has none.
        const view = run_zig.viewOf(in.msg) orelse return;
        if (in.msg == .@"browser.close") {
            b.opening_mutex.lockUncancelable(b.io);
            defer b.opening_mutex.unlock(b.io);
            _ = b.takeOpening(view);
        }
        const key = key: {
            b.views_mutex.lockUncancelable(b.io);
            defer b.views_mutex.unlock(b.io);
            if (in.msg == .@"browser.close") {
                const kv = b.views.fetchSwapRemove(view) orelse break :key null;
                b.gpa.free(kv.key);
                break :key kv.value;
            }
            break :key b.views.get(view);
        } orelse return;
        switch (in.msg) {
            .@"browser.ports.get" => |x| b.ports(view, x.request_id),
            else => kept = b.tell(key, .{ .hub = in }),
        }
    }

    /// The ports the person's processes listen on, whether or not there is a Chromium.
    fn ports(b: *Browsers, view: []const u8, request_id: []const u8) void {
        const job = b.gpa.create(Arena) catch return;
        job.* = .init(b.gpa);
        const a = job.allocator();
        const own_view = a.dupe(u8, view) catch return freeArena(job);
        const own_request = a.dupe(u8, request_id) catch return freeArena(job);
        var groups: std.ArrayList(i32) = .empty;
        {
            b.slots_mutex.lockUncancelable(b.io);
            defer b.slots_mutex.unlock(b.io);
            for (b.slots.values()) |s| if (s.group) |g| groups.append(a, g) catch {};
        }
        b.tasks.concurrent(b.io, portsTask, .{ b, job, own_view, own_request, groups.items }) catch freeArena(job);
    }

    fn portsTask(b: *Browsers, job: *Arena, view: []const u8, request_id: []const u8, groups: []const i32) Io.Cancelable!void {
        defer freeArena(job);
        var why: Why = .{};
        var text: ?[]const u8 = null;
        const found: []const protocol.BrowserPort = ports_zig.listening(job.allocator(), b.io, groups, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return,
            error.Failed => failed: {
                text = why.text;
                break :failed &.{};
            },
        };
        b.send(.{ .@"browser.ports" = .{ .@"error" = text, .ports = found, .request_id = request_id, .view = view } });
    }

    /// The connection to the Gasho server ended, and every view with it. The browsers go on.
    pub fn closeViews(b: *Browsers) void {
        {
            b.opening_mutex.lockUncancelable(b.io);
            defer b.opening_mutex.unlock(b.io);
            for (b.opening.keys()) |k| b.gpa.free(k);
            b.opening.clearRetainingCapacity();
        }
        {
            b.views_mutex.lockUncancelable(b.io);
            defer b.views_mutex.unlock(b.io);
            for (b.views.keys()) |k| b.gpa.free(k);
            b.views.clearRetainingCapacity();
        }
        b.slots_mutex.lockUncancelable(b.io);
        defer b.slots_mutex.unlock(b.io);
        for (b.slots.values()) |s| _ = s.run.mail.put(b.io, b.gpa, .unwatched);
    }

    /// SessionInfo.browser, while the session's browser runs.
    pub fn info(b: *Browsers, session: []const u8) ?protocol.SessionBrowser {
        const key = key: {
            b.sessions_mutex.lockUncancelable(b.io);
            defer b.sessions_mutex.unlock(b.io);
            const s = b.sessions.get(session) orelse return null;
            break :key s.key orelse return null;
        };
        b.slots_mutex.lockUncancelable(b.io);
        defer b.slots_mutex.unlock(b.io);
        const slot = b.slots.get(key) orelse return null;
        const tabs = slot.tabs orelse return null;
        return .{ .tabs = std.math.cast(i64, tabs) orelse std.math.maxInt(i64) };
    }

    /// The session has another ID now.
    pub fn rekey(b: *Browsers, from: []const u8, to: []const u8) void {
        const gpa = b.gpa;
        b.sessions_mutex.lockUncancelable(b.io);
        defer b.sessions_mutex.unlock(b.io);
        if (b.sessions.contains(to)) return;
        const own = gpa.dupe(u8, to) catch return;
        const kv = b.sessions.fetchSwapRemove(from) orelse return gpa.free(own);
        gpa.free(kv.key);
        var arena: Arena = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        written_to: {
            const file = std.fmt.allocPrint(a, "{s}/" ++ session_file, .{kv.value.folder}) catch break :written_to;
            replace(a, b.io, file, to) catch |e| {
                log("browser: could not write whose a folder is: {s}", .{why_zig.osError(a, e) catch ""});
            };
        }
        b.sessions.put(gpa, own, kv.value) catch {
            gpa.free(own);
            gpa.free(kv.value.folder);
        };
    }

    /// The sessions that have a browser or its data, in `a`.
    pub fn sessionIds(b: *Browsers, a: Allocator) Allocator.Error![]const []const u8 {
        b.sessions_mutex.lockUncancelable(b.io);
        defer b.sessions_mutex.unlock(b.io);
        const out = try a.alloc([]const u8, b.sessions.count());
        for (b.sessions.keys(), out) |k, *o| o.* = try a.dupe(u8, k);
        return out;
    }

    /// Tells whether a session of `sessionIds` is still in the lists. One that is not for `missing_time` is over.
    pub fn seen(b: *Browsers, session: []const u8, there: bool) void {
        const over = over: {
            b.sessions_mutex.lockUncancelable(b.io);
            defer b.sessions_mutex.unlock(b.io);
            const s = b.sessions.getPtr(session) orelse return;
            const at = Io.Clock.awake.now(b.io);
            if (there) {
                s.missing_since = null;
            } else if (s.missing_since == null) s.missing_since = at;
            break :over if (s.missing_since) |t| at.nanoseconds - t.nanoseconds >= missing_time.nanoseconds else false;
        };
        if (over) b.remove(session);
    }

    /// The session is over: its Chromium ends, and its data goes.
    pub fn remove(b: *Browsers, session: []const u8) void {
        const gpa = b.gpa;
        const kv = kv: {
            b.sessions_mutex.lockUncancelable(b.io);
            defer b.sessions_mutex.unlock(b.io);
            break :kv b.sessions.fetchSwapRemove(session) orelse return;
        };
        gpa.free(kv.key);
        defer gpa.free(kv.value.folder);
        const key = kv.value.key orelse {
            Io.Dir.cwd().deleteTree(b.io, kv.value.folder) catch |e| {
                var arena: Arena = .init(gpa);
                defer arena.deinit();
                log("browser: could not remove a session's data folder: {s}", .{why_zig.osError(arena.allocator(), e) catch ""});
            };
            return;
        };
        if (b.askEnd(key, true)) |done| {
            done.event.waitUncancelable(b.io);
            done.release(gpa);
        }
        b.forget(key);
    }

    /// Asks the browser `key` to end: what is set once it has, to be released. Null when it is gone already.
    fn askEnd(b: *Browsers, key: u64, forget_data: bool) ?*Gate {
        const done = b.gpa.create(Gate) catch return null;
        done.* = .{ .refs = .init(2) };
        if (b.tell(key, .{ .end = .{ .forget = forget_data, .done = done } })) return done;
        done.release(b.gpa);
        done.release(b.gpa);
        return null;
    }

    /// Takes the browser `key` out of the slots and the views.
    fn forget(b: *Browsers, key: u64) void {
        {
            b.slots_mutex.lockUncancelable(b.io);
            defer b.slots_mutex.unlock(b.io);
            _ = b.slots.swapRemove(key);
        }
        b.views_mutex.lockUncancelable(b.io);
        defer b.views_mutex.unlock(b.io);
        var i: usize = 0;
        while (i < b.views.count()) {
            if (b.views.values()[i] == key) {
                const view = b.views.keys()[i];
                b.views.swapRemoveAt(i);
                b.gpa.free(view);
            } else i += 1;
        }
    }

    /// gasho-daemon ends: no Chromium stays. (One whose gasho-daemon was killed ends by itself, as its pipes close.)
    pub fn stopAll(b: *Browsers) void {
        const gpa = b.gpa;
        var keys: std.ArrayList(u64) = .empty;
        defer keys.deinit(gpa);
        {
            b.slots_mutex.lockUncancelable(b.io);
            defer b.slots_mutex.unlock(b.io);
            keys.appendSlice(gpa, b.slots.keys()) catch return;
        }
        var waits: std.ArrayList(*Gate) = .empty;
        defer {
            for (waits.items) |g| g.release(gpa);
            waits.deinit(gpa);
        }
        for (keys.items) |k| if (b.askEnd(k, false)) |done| waits.append(gpa, done) catch done.release(gpa);
        const deadline = Io.Clock.awake.now(b.io).addDuration(stop_wait);
        for (waits.items) |g| {
            g.event.waitTimeout(b.io, .{ .deadline = .{ .raw = deadline, .clock = .awake } }) catch break;
        }
        for (keys.items) |k| b.forget(k);
    }
};

/// Makes a browser's folder, which only this user may read: a session's cookies are in it. In `a`.
fn newFolder(a: Allocator, io: Io, dir: []const u8, session: []const u8) ![]const u8 {
    const profiles = try std.fmt.allocPrint(a, "{s}/profiles", .{dir});
    try fs.makeDirs(io, profiles, 0o700);
    var hash: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(session, &hash, .{});
    const name = std.fmt.bytesToHex(hash[0..8].*, .lower);
    // A session that had this ID before may have kept its folder under another (rekey).
    var folder: []const u8 = try std.fmt.allocPrint(a, "{s}/{s}", .{ profiles, &name });
    var n: usize = 1;
    while (fs.exists(io, folder)) : (n += 1) folder = try std.fmt.allocPrint(a, "{s}/{s}-{d}", .{ profiles, &name, n });
    try Io.Dir.cwd().createDir(io, folder, .fromMode(0o700));
    try fs.write(io, try std.fmt.allocPrint(a, "{s}/" ++ session_file, .{folder}), session, .{ .mode = 0o666 });
    return folder;
}
