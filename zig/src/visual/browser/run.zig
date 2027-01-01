// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The browser of one session (browser/run.rs): its Chromium, its tabs and the views on them, all held by one task.
//! What the apps ask, what Chromium tells, and what comes of anything that takes time arrive here as messages, so
//! nothing here waits: a page that hangs holds up nobody. Whatever operates a tab does it through this task, and through
//! the tab's queue of inputs.
//!
//! Nothing of what a page shows, what is typed, or where a tab goes is logged.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Arena = std.heap.ArenaAllocator;
const json = @import("../../base/json.zig");
const clone = @import("../../base/clone.zig").clone;
const why_zig = @import("../../base/why.zig");
const Why = why_zig.Why;
const log = @import("../../base/log.zig").log;
const hub = @import("../../core/hub.zig");
const protocol = @import("../../proto/protocol.zig");
const address = @import("address.zig");
const cdp_zig = @import("cdp.zig");
const chromium_zig = @import("chromium.zig");
const page_zig = @import("page.zig");
const process = @import("process.zig");
const tab_zig = @import("tab.zig");
const view_zig = @import("view.zig");
const Mailbox = @import("mailbox.zig").Mailbox;
const Browsers = @import("browser.zig").Browsers;

const Cdp = cdp_zig.Cdp;
const Event = cdp_zig.Event;
const Page = page_zig.Page;
const Tab = tab_zig.Tab;
const View = view_zig.View;
const Size = view_zig.Size;
const Frame = view_zig.Frame;
const Status_ = protocol.BrowserStatus;
const Reason = protocol.BrowserRefusalReason;
const Kind = protocol.BrowserPageErrorKind;

/// How long changes of the state are gathered.
const state_gather: Io.Duration = .fromMilliseconds(50);
/// Pictures wait while this much waits to be written to the Gasho server: the conversations and terminals go first.
pub const pending_limit: usize = 512 * 1024;
const pending_check: Io.Duration = .fromMilliseconds(100);
/// The most base64 characters of a picture that the Gasho server passes on.
pub const picture_limit: usize = 4 * 1024 * 1024;
/// How long Chromium runs while it is not in use (Run.inUse).
const idle_time: Io.Duration = .fromSeconds(30 * 60);
pub const tabs_max = 20;
/// A page may take as long as Chromium lets it to begin to answer.
const go_wait: Io.Duration = .fromSeconds(300);
/// A window that a page opens this soon after something was pressed in it is shown to who pressed.
const pressed_time: Io.Duration = .fromSeconds(5);
/// How often the progress of the download is told.
const progress_every: Io.Duration = .fromMilliseconds(200);

const no_tab = "そのタブは、もうありません。";
pub const too_many = "この working server で同時に動かせるブラウザーの数を超えました。使っていないブラウザーを閉じてください。";

// --- Messages -------------------------------------------------------------------------------------------------------

pub const Msg = union(enum) {
    /// browser.open, once its session is known. All is in `arena`.
    open: struct { arena: *Arena, view: []const u8, size: Size, url: ?[]const u8 },
    /// A message of a view, or an answer of the Gasho server about one.
    hub: *hub.Incoming,
    /// The connection to the Gasho server ended: with it, every view.
    unwatched,
    /// Another browser needs the room, and this one is not in use.
    rest,
    /// The end of this task and its Chromium. `forget`: the session is gone, and the data folder goes too.
    end: struct { forget: bool, done: *Gate },
    /// What came of what this Chromium (counted) was asked.
    done: Done,
    progress: u64,
    /// Why the download failed (of the gpa), or null.
    installed: ?[]u8,
    event: struct { epoch: u64, event: *Event },
    lost: u64,
};

pub const Done = struct {
    epoch: u64,
    /// What `what` points to.
    arena: *Arena,
    what: union(enum) {
        started: Started,
        created: struct { tab: []const u8, target: ?[]const u8 },
        /// The first document of a tab's target answered: it may be told to go.
        settled: struct { tab: []const u8, session: []const u8 },
        /// Chromium's answer to where a tab was told to go: its name for why it did not.
        went: struct { tab: []const u8, trip: u64, failed: ?[]const u8 },
        history: struct { tab: []const u8, back: bool, forward: bool },
        measured: struct { view: []const u8, tab: []const u8, frame: *Frame, marks: []const protocol.BrowserMarkRect },
    },
};

pub const Started = union(enum) {
    ok: *Running,
    missing,
    failed: []const u8,
};

/// A Chromium that runs. It holds the data folder (`hold`) until it has ended.
pub const Running = struct {
    chromium: process.Chromium,
    /// The targets that are no tab: the page it was started with, which keeps it running without a tab, and those that
    /// were closed.
    others: std.array_hash_map.String(void) = .empty,
    hold: *Io.Mutex,

    const addOther = addOtherImpl;

    fn free(r: *Running, gpa: Allocator, io: Io) void {
        for (r.others.keys()) |k| gpa.free(k);
        r.others.deinit(gpa);
        r.hold.unlock(io);
        gpa.destroy(r);
    }

    /// Kills it at once (Rust's Drop).
    fn drop(r: *Running, gpa: Allocator, io: Io) void {
        r.chromium.cdp.detach();
        r.chromium.deinit();
        r.free(gpa, io);
    }

    /// Ends it, then lets go of the data folder.
    fn end(gpa: Allocator, io: Io, r: *Running) Io.Cancelable!void {
        r.chromium.end(gpa);
        r.free(gpa, io);
    }
};

/// Set once something is done; counted, as who waits may go first.
pub const Gate = struct {
    refs: std.atomic.Value(usize) = .init(1),
    event: Io.Event = .unset,

    pub fn release(g: *Gate, gpa: Allocator) void {
        if (g.refs.fetchSub(1, .seq_cst) == 1) gpa.destroy(g);
    }
};

fn newArena(gpa: Allocator) Allocator.Error!*Arena {
    const a = try gpa.create(Arena);
    a.* = .init(gpa);
    return a;
}

fn freeArena(a: *Arena) void {
    const gpa = a.child_allocator;
    a.deinit();
    gpa.destroy(a);
}

const Status = union(enum) {
    /// Let go while it was not in use.
    resting,
    starting,
    ready,
    missing: ?[]u8,
    installing: u64,
    failed: []u8,
};

/// Which open lists close.
const Which = struct {
    tab: ?[]const u8 = null,
    not_tab: ?[]const u8 = null,
    view: ?[]const u8 = null,
    world: ?i64 = null,
};

pub const Run = struct {
    ctx: *Browsers,
    gpa: Allocator,
    io: Io,
    /// Its place in Browsers.slots.
    key: u64,
    folder: []u8,
    /// Held by whoever uses the data folder: one Chromium at a time, and none while it is removed.
    hold: Io.Mutex = .init,
    mail: Mailbox(Msg) = .{},
    status: Status = .resting,
    running: ?*Running = null,
    starting: ?Io.Future(void) = null,
    /// Counts the Chromiums: what is told of one before is late.
    epoch: u64 = 0,
    tabs: std.ArrayList(Tab) = .empty,
    tab_ids: u64 = 0,
    last_tab: ?[]u8 = null,
    /// Targets that came before the answer to who asked for them, with their sessions.
    unclaimed: std.array_hash_map.String([]u8) = .empty,
    views: std.array_hash_map.String(View) = .empty,
    frames: u64 = 0,
    lists: u64 = 0,
    state_due: ?Io.Timestamp = null,
    frames_due: ?Io.Timestamp = null,
    unused_since: ?Io.Timestamp = null,
    /// What lasts only while one message is taken.
    scratch: Arena,

    pub fn create(ctx: *Browsers, key: u64, folder: []const u8) Allocator.Error!*Run {
        const r = try ctx.gpa.create(Run);
        errdefer ctx.gpa.destroy(r);
        r.* = .{ .ctx = ctx, .gpa = ctx.gpa, .io = ctx.io, .key = key, .folder = try ctx.gpa.dupe(u8, folder), .scratch = .init(ctx.gpa) };
        return r;
    }

    /// After its task and those it started have ended.
    pub fn destroy(r: *Run) void {
        const gpa = r.gpa;
        r.drain();
        r.mail.deinit(gpa);
        if (r.running) |x| x.drop(gpa, r.io);
        r.release();
        r.scratch.deinit();
        gpa.free(r.folder);
        gpa.destroy(r);
    }

    fn now(r: *const Run) Io.Timestamp {
        return Io.Clock.awake.now(r.io);
    }

    pub fn run(r: *Run) Io.Cancelable!void {
        defer r.close();
        while (true) {
            _ = r.scratch.reset(.retain_capacity);
            const idle: ?Io.Timestamp = if (r.running != null) if (r.unused_since) |t| t.addDuration(idle_time) else null else null;
            var due: ?Io.Timestamp = null;
            for ([_]?Io.Timestamp{ r.state_due, r.frames_due, idle }) |t| due = earlier(due, t);
            for (r.tabs.items) |t| if (t.target) |x| {
                due = earlier(due, x.recast);
            };
            if (try r.mail.get(r.io, due)) |m| {
                if (m == .end) {
                    r.quit(m.end.forget);
                    r.ended(m.end.done);
                    return;
                }
                r.onMsg(m);
            }
            const at = r.now();
            const is_due = struct {
                fn f(t: ?Io.Timestamp, n: Io.Timestamp) bool {
                    return if (t) |x| x.nanoseconds <= n.nanoseconds else false;
                }
            }.f;
            if (is_due(r.state_due, at)) r.sendStates();
            if (is_due(r.frames_due, at)) {
                r.frames_due = null;
                var i: usize = 0;
                while (i < r.views.count()) : (i += 1) r.deliver(r.views.keys()[i]);
            }
            for (r.tabs.items) |*t| t.recastIfDue(at);
            if (is_due(idle, at) and !r.inUse()) r.rest();
            r.publish();
        }
    }

    fn ended(r: *Run, done: *Gate) void {
        done.event.set(r.io);
        done.release(r.gpa);
    }

    fn earlier(a: ?Io.Timestamp, b: ?Io.Timestamp) ?Io.Timestamp {
        const x = a orelse return b;
        const y = b orelse return a;
        return if (y.nanoseconds < x.nanoseconds) y else x;
    }

    /// Nothing more is taken; who waits for its end is told.
    fn close(r: *Run) void {
        r.mail.close(r.io);
        if (r.starting) |*s| s.cancel(r.io);
        r.starting = null;
        r.drain();
        if (r.running) |x| x.drop(r.gpa, r.io);
        r.running = null;
        // `destroy` comes only with the daemon's end: what the browser held (pictures, consoles, views) goes now.
        r.release();
    }

    /// Lets go of the tabs, the views and what goes with them.
    fn release(r: *Run) void {
        const gpa = r.gpa;
        for (r.tabs.items) |*t| t.deinit();
        r.tabs.clearAndFree(gpa);
        for (r.views.keys(), r.views.values()) |k, *v| {
            gpa.free(k);
            v.deinit(gpa);
        }
        r.views.clearAndFree(gpa);
        r.clearUnclaimed();
        r.unclaimed.clearAndFree(gpa);
        if (r.last_tab) |t| gpa.free(t);
        r.last_tab = null;
        r.setStatus(.resting);
        _ = r.scratch.reset(.free_all);
    }

    /// Lets go of what still waits to be taken.
    fn drain(r: *Run) void {
        while (r.mail.tryGet(r.io)) |m| r.dispose(m);
    }

    fn dispose(r: *Run, m: Msg) void {
        switch (m) {
            .open => |o| freeArena(o.arena),
            .hub => |in| in.deinit(),
            .end => |e| r.ended(e.done),
            .done => |d| r.disposeDone(d),
            .installed => |e| if (e) |x| r.gpa.free(x),
            .event => |e| e.event.deinit(),
            .unwatched, .rest, .progress, .lost => {},
        }
    }

    fn disposeDone(r: *Run, d: Done) void {
        switch (d.what) {
            .started => |s| if (s == .ok) s.ok.drop(r.gpa, r.io),
            .measured => |x| x.frame.release(r.gpa),
            else => {},
        }
        freeArena(d.arena);
    }

    /// Puts a message of what this task started; what is not taken any more is let go.
    fn put(r: *Run, m: Msg) void {
        if (!r.mail.put(r.io, r.gpa, m)) r.dispose(m);
    }

    fn send(r: *Run, m: protocol.DaemonToHub) void {
        r.ctx.send(m);
    }

    fn refuse(r: *Run, view: []const u8, message: []const u8, text: []const u8) void {
        r.send(.{ .@"browser.refused" = .{ .@"error" = text, .message = message, .view = view } });
    }

    fn setStatus(r: *Run, s: Status) void {
        switch (r.status) {
            .missing => |e| if (e) |x| r.gpa.free(x),
            .failed => |e| r.gpa.free(e),
            else => {},
        }
        r.status = s;
    }

    fn fail(r: *Run, text: []const u8) void {
        const copy = r.gpa.dupe(u8, text) catch return;
        r.setStatus(.{ .failed = copy });
    }

    fn onMsg(r: *Run, m: Msg) void {
        switch (m) {
            .open => |o| {
                defer freeArena(o.arena);
                r.open(o.view, o.size, o.url);
            },
            .hub => |in| {
                defer in.deinit();
                r.onHub(&in.msg);
            },
            .unwatched => {
                for (r.views.keys(), r.views.values()) |k, *v| {
                    r.gpa.free(k);
                    v.deinit(r.gpa);
                }
                r.views.clearRetainingCapacity();
                r.closeLists(.{});
                r.tendAll();
            },
            .rest => if (!r.inUse()) r.rest(),
            .end => unreachable,
            .done => |d| if (d.epoch == r.epoch) {
                r.onDone(d);
            } else r.disposeDone(d),
            .progress => |received| if (r.status == .installing) {
                r.status.installing = received;
                r.changed();
            },
            .installed => |e| if (e) |text| {
                r.setStatus(.{ .missing = text });
                r.changed();
            } else r.begin(),
            .event => |x| {
                defer x.event.deinit();
                if (x.epoch == r.epoch) r.onEvent(x.event);
            },
            .lost => |epoch| if (epoch == r.epoch and r.running != null) r.lost(),
        }
    }

    // --- Chromium ---

    /// Starts Chromium, if there is room for one more.
    fn begin(r: *Run) void {
        if (r.ctx.takeRoom(r.key)) {
            r.start(null);
        } else {
            r.fail(too_many);
            r.changed();
        }
    }

    /// Starts Chromium once `after` is done and no other uses the data folder.
    fn start(r: *Run, after: ?*Gate) void {
        r.epoch += 1;
        r.setStatus(.starting);
        if (r.starting) |*s| s.cancel(r.io);
        r.starting = r.io.concurrent(launchTask, .{ r, r.epoch, after }) catch null;
        if (r.starting == null) {
            if (after) |g| g.release(r.gpa);
            r.fail("Chromium を起動できませんでした。");
        }
        r.changed();
    }

    fn launchTask(r: *Run, epoch: u64, after: ?*Gate) void {
        if (after) |g| {
            defer g.release(r.gpa);
            g.event.wait(r.io) catch return;
        }
        const arena = newArena(r.gpa) catch return;
        const started = launch(r, arena.allocator()) catch |e| switch (e) {
            error.Canceled => return freeArena(arena),
            else => Started{ .failed = "Chromium を起動できませんでした：OutOfMemory" },
        };
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .started = started } } });
    }

    /// Starts Chromium in the session's folder and has it tell of every page.
    fn launch(r: *Run, a: Allocator) error{ Canceled, OutOfMemory }!Started {
        const gpa = r.gpa;
        const io = r.io;
        const ctx = r.ctx;
        try r.hold.lock(io);
        var held = true;
        defer if (held) r.hold.unlock(io);
        const chromium_dir = try std.fmt.allocPrint(a, "{s}/chromium", .{ctx.dir});
        const program = (ctx.source.find(ctx.source.ctx, a, io, chromium_dir) catch return .missing) orelse return .missing;
        const data = try std.fmt.allocPrint(a, "{s}/data", .{r.folder});
        const shim = try std.fmt.allocPrint(a, "{s}/shim", .{ctx.dir});
        var why: Why = .{};
        var chromium = process.start(gpa, a, io, &ctx.pipes, program, data, shim, ctx.env, &why) catch |e| switch (e) {
            error.Failed => return .{ .failed = why.text },
            else => |x| return x,
        };
        const running = gpa.create(Running) catch |e| {
            chromium.deinit();
            return e;
        };
        running.* = .{ .chromium = chromium, .hold = &r.hold };
        held = false;
        var keep = false;
        defer if (!keep) running.drop(gpa, io);
        const cdp = running.chromium.cdp;
        const failed = struct {
            fn f(al: Allocator, text: []const u8) Allocator.Error!Started {
                return .{ .failed = try std.fmt.allocPrint(al, "Chromium を起動できませんでした：{s}", .{text}) };
            }
        }.f;
        const targets = cdp.call(a, null, "Target.getTargets", json.empty_object, &why) catch |e| switch (e) {
            error.Failed => return failed(a, why.text),
            else => |x| return x,
        };
        for (json.Value.asArray(targets.get("targetInfos")) orelse &.{}) |t| {
            const id = json.Value.asString(t.get("targetId")) orelse continue;
            try running.addOther(gpa, id);
        }
        const deny = try json.from(a, .{ .behavior = "deny" });
        const Filter = struct { type: []const u8 };
        const pages = try json.from(a, .{
            .autoAttach = true,
            .waitForDebuggerOnStart = true,
            .flatten = true,
            .filter = @as([]const Filter, &.{.{ .type = "page" }}),
        });
        for ([_]struct { []const u8, json.Value }{
            .{ "Browser.setDownloadBehavior", deny },
            .{ "Target.setAutoAttach", pages },
        }) |c| {
            _ = cdp.call(a, null, c[0], c[1], &why) catch |e| switch (e) {
                error.Failed => return failed(a, why.text),
                else => |x| return x,
            };
        }
        keep = true;
        return .{ .ok = running };
    }

    /// Empties the data folder once Chromium has let go of it, and answers the view: the cookies, what the sites keep
    /// and the cache are all there.
    fn wipe(r: *Run, view: []const u8, request_id: []const u8) ?*Gate {
        const gate = r.gpa.create(Gate) catch return null;
        gate.* = .{};
        const arena = newArena(r.gpa) catch {
            gate.release(r.gpa);
            return null;
        };
        const a = arena.allocator();
        const v = a.dupe(u8, view) catch "";
        const q = a.dupe(u8, request_id) catch "";
        _ = gate.refs.fetchAdd(1, .seq_cst);
        r.ctx.tasks.concurrent(r.io, wipeTask, .{ r, arena, v, q, gate }) catch {
            gate.release(r.gpa);
            gate.release(r.gpa);
            freeArena(arena);
            return null;
        };
        return gate;
    }

    fn wipeTask(r: *Run, arena: *Arena, view: []const u8, request_id: []const u8, gate: *Gate) Io.Cancelable!void {
        defer freeArena(arena);
        defer {
            gate.event.set(r.io);
            gate.release(r.gpa);
        }
        try r.hold.lock(r.io);
        defer r.hold.unlock(r.io);
        const a = arena.allocator();
        const data = std.fmt.allocPrint(a, "{s}/data", .{r.folder}) catch return;
        var text: ?[]const u8 = null;
        remove(r.io, data) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {
                const os = why_zig.osError(a, e) catch return;
                text = std.fmt.allocPrint(a, "cookie と保存したデータを消せませんでした：{s}", .{os}) catch return;
            },
        };
        r.send(.{ .@"browser.data.cleared" = .{ .@"error" = text, .request_id = request_id, .view = view } });
    }

    /// Lets go of Chromium, or of its start; the tabs stay. What runs ends beside, and the next waits for it.
    fn stop(r: *Run) void {
        r.closeLists(.{});
        r.epoch += 1;
        if (r.starting) |*s| s.cancel(r.io);
        r.starting = null;
        if (r.running) |x| {
            x.chromium.cdp.detach();
            r.ctx.tasks.concurrent(r.io, Running.end, .{ r.gpa, r.io, x }) catch {
                x.chromium.end(r.gpa);
                x.free(r.gpa, r.io);
            };
        }
        r.running = null;
        r.clearUnclaimed();
        for (r.tabs.items) |*t| t.lose();
        // What is still told of this Chromium is not heard (epoch): the pictures of the next wait for no marks of it.
        for (r.views.values()) |*v| v.measuring = false;
    }

    fn clearUnclaimed(r: *Run) void {
        for (r.unclaimed.keys(), r.unclaimed.values()) |k, v| {
            r.gpa.free(k);
            r.gpa.free(v);
        }
        r.unclaimed.clearRetainingCapacity();
    }

    fn rest(r: *Run) void {
        if (r.status == .ready or r.status == .starting) {
            r.stop();
            r.setStatus(.resting);
        }
    }

    /// Chromium ended by itself.
    fn lost(r: *Run) void {
        log("browser: a session's Chromium ended by itself", .{});
        r.stop();
        r.fail("Chromium が途中で終わりました。開き直してください。");
        r.changed();
    }

    fn quit(r: *Run, forget: bool) void {
        const old = r.io.swapCancelProtection(.blocked);
        defer _ = r.io.swapCancelProtection(old);
        if (forget) {
            for (r.views.keys(), r.views.values()) |k, *v| {
                r.send(.{ .@"browser.closed" = .{ .@"error" = "セッションが終わりました。", .view = k } });
                r.gpa.free(k);
                v.deinit(r.gpa);
            }
            r.views.clearRetainingCapacity();
        }
        r.stop();
        // A Chromium that started meanwhile waits here with the hold.
        r.drain();
        r.hold.lockUncancelable(r.io);
        defer r.hold.unlock(r.io);
        if (forget) {
            remove(r.io, r.folder) catch |e| {
                const a = r.scratch.allocator();
                log("browser: could not remove a session's data folder: {s}", .{why_zig.osError(a, e) catch ""});
            };
        }
    }

    fn onStarted(r: *Run, s: Started) void {
        if (r.starting) |*f| f.await(r.io);
        r.starting = null;
        switch (s) {
            .ok => |running| {
                r.running = running;
                r.setStatus(.ready);
                running.chromium.cdp.attach(.{ .ctx = r, .tag = r.epoch, .event = sinkEvent, .ended = sinkEnded });
                r.tendAll();
            },
            .missing => {
                const downloadable = r.ctx.source.download != null;
                // Said before the download, which would be of no use.
                if (downloadable and r.ctx.source.barred(r.ctx.source.ctx)) {
                    r.fail(process.install_one);
                } else {
                    const text: ?[]u8 = if (downloadable) null else r.gpa.dupe(u8, "この working server 用の Chromium は配られていません。Chrome か Chromium を入れてください。") catch null;
                    r.setStatus(.{ .missing = text });
                }
            },
            .failed => |e| {
                log("browser: a session's Chromium did not start", .{});
                r.fail(e);
            },
        }
        r.changed();
    }

    fn sinkEvent(ctx: *anyopaque, epoch: u64, e: *Event) void {
        const r: *Run = @ptrCast(@alignCast(ctx));
        r.put(.{ .event = .{ .epoch = epoch, .event = e } });
    }

    fn sinkEnded(ctx: *anyopaque, epoch: u64) void {
        const r: *Run = @ptrCast(@alignCast(ctx));
        r.put(.{ .lost = epoch });
    }

    fn install(r: *Run) void {
        const d = r.ctx.source.download orelse return;
        if (r.status != .missing) return;
        r.setStatus(.{ .installing = 0 });
        // At once: it may be over before a state that waits would go.
        r.sendStates();
        r.ctx.tasks.concurrent(r.io, installTask, .{ r, d }) catch {
            r.setStatus(.{ .missing = null });
        };
    }

    const Progress = struct {
        run: *Run,
        last: Io.Timestamp,

        fn told(ctx: *anyopaque, received: u64) void {
            const p: *Progress = @ptrCast(@alignCast(ctx));
            const at = p.run.now();
            if (at.nanoseconds - p.last.nanoseconds >= progress_every.nanoseconds) {
                p.last = at;
                p.run.put(.{ .progress = received });
            }
        }
    };

    fn installTask(r: *Run, d: chromium_zig.Download) Io.Cancelable!void {
        // One at a time: the next finds it there.
        try r.ctx.installing.lock(r.io);
        defer r.ctx.installing.unlock(r.io);
        var arena: Arena = .init(r.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var progress: Progress = .{ .run = r, .last = r.now() };
        var why: Why = .{};
        var failed: ?[]u8 = null;
        const dir = std.fmt.allocPrint(a, "{s}/chromium", .{r.ctx.dir}) catch return;
        _ = chromium_zig.fetch(a, r.io, dir, d, r.ctx.web, .{ .ctx = &progress, .f = Progress.told }, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Failed => {
                failed = r.gpa.dupe(u8, why.text) catch return;
            },
            error.OutOfMemory => {
                failed = r.gpa.dupe(u8, "Chromium を置けませんでした：OutOfMemory") catch return;
            },
        };
        r.put(.{ .installed = failed });
    }

    // --- The state ---

    /// Whether it is being used, so that it is let go neither after a while nor for the room of another: an app shows
    /// it. (An agent that operates it without a view is to count here: 4rtofl/Gasho.Daemon#430.)
    fn inUse(r: *const Run) bool {
        for (r.views.values()) |v| if (v.shown) return true;
        return false;
    }

    /// Tells the others of gasho-daemon what they see of it (Browsers.slots).
    fn publish(r: *Run) void {
        const in_use = r.inUse();
        if (in_use) {
            r.unused_since = null;
        } else if (r.unused_since == null) r.unused_since = r.now();
        const live = r.status == .ready or r.status == .starting;
        const told: ?usize = if (r.status == .ready) r.tabs.items.len else null;
        const group: ?i32 = if (r.running) |x| x.chromium.processGroup() else null;
        r.ctx.publish(r.key, live, in_use, told, group);
    }

    /// The state is sent soon, with what else changes meanwhile.
    fn changed(r: *Run) void {
        if (r.state_due == null) r.state_due = r.now().addDuration(state_gather);
    }

    fn sendStates(r: *Run) void {
        r.state_due = null;
        var arena: Arena = .init(r.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const tabs = a.alloc(protocol.BrowserTab, r.tabs.items.len) catch return;
        for (r.tabs.items, tabs) |*t, *o| o.* = t.info(a) catch return;
        var status: Status_ = .starting;
        var text: ?[]const u8 = null;
        var install_of: ?protocol.BrowserInstall = null;
        switch (r.status) {
            .resting, .starting => {},
            .ready => status = .ready,
            .missing => |e| {
                status = .missing;
                text = e;
            },
            .failed => |e| {
                status = .failed;
                text = e;
            },
            .installing => |received| {
                status = .installing;
                const int = struct {
                    fn f(n: u64) i64 {
                        return std.math.cast(i64, n) orelse std.math.maxInt(i64);
                    }
                }.f;
                install_of = .{ .received = int(received), .total = if (r.ctx.source.download) |d| int(d.asset.size) else null };
            },
        }
        for (r.views.keys(), r.views.values()) |id, *v| {
            setOpt(r.gpa, &v.told_tab, v.tab);
            r.send(.{ .@"browser.state" = .{
                .@"error" = text,
                .install = install_of,
                .status = status,
                .tab = v.tab,
                .tabs = tabs,
                .view = id,
            } });
        }
    }

    fn setOpt(gpa: Allocator, field: *?[]u8, value: ?[]const u8) void {
        const copy: ?[]u8 = if (value) |v| gpa.dupe(u8, v) catch return else null;
        if (field.*) |old| gpa.free(old);
        field.* = copy;
    }

    fn same(a: ?[]const u8, b: ?[]const u8) bool {
        const x = a orelse return b == null;
        const y = b orelse return false;
        return std.mem.eql(u8, x, y);
    }

    // --- The views ---

    fn open(r: *Run, view: []const u8, size: Size, url_text: ?[]const u8) void {
        const a = r.scratch.allocator();
        var url: ?[]const u8 = null;
        if (url_text) |u| {
            url = (address.toOpen(a, u) catch null) orelse {
                r.ctx.forgetView(view);
                return r.send(.{ .@"browser.opened" = .{ .@"error" = address.only_web, .reason = .invalid, .view = view } });
            };
        }
        if (!(r.status == .starting or r.status == .ready or r.status == .installing)) {
            if (!r.ctx.takeRoom(r.key)) {
                r.ctx.forgetView(view);
                return r.send(.{ .@"browser.opened" = .{ .@"error" = too_many, .reason = .limit, .view = view } });
            }
            r.start(null);
        }
        var chosen: ?[]const u8 = null;
        if (url) |u| for (r.tabs.items) |*t| {
            if (std.mem.eql(u8, t.addressNow(), u)) {
                chosen = a.dupe(u8, t.id) catch return;
                break;
            }
        };
        const tab: []const u8 = chosen orelse if (r.tabs.items.len == 0 or (url != null and r.tabs.items.len < tabs_max)) added: {
            const id = r.addTab(size, null) orelse return;
            if (url) |u| r.go(id, u);
            break :added id;
        } else last: {
            const l = if (r.last_tab) |l| if (r.findTab(l) != null) l else null else null;
            break :last a.dupe(u8, l orelse r.tabs.items[0].id) catch return;
        };
        r.send(.{ .@"browser.opened" = .{ .view = view } });
        const gpa = r.gpa;
        if (r.views.getPtr(view)) |v| {
            v.deinit(gpa);
            v.* = View.init(size);
        } else {
            const key = gpa.dupe(u8, view) catch return;
            r.views.put(gpa, key, View.init(size)) catch return gpa.free(key);
        }
        r.look(view, tab);
        r.sendStates();
        r.deliver(view);
    }

    /// The view shows the tab, which takes its size.
    fn look(r: *Run, view: []const u8, tab: []const u8) void {
        const a = r.scratch.allocator();
        const v = r.views.getPtr(view) orelse return;
        const before: ?[]const u8 = if (v.tab) |t| a.dupe(u8, t) catch return else null;
        setOpt(r.gpa, &v.tab, tab);
        v.again();
        r.closeLists(.{ .view = view, .not_tab = tab });
        setOpt(r.gpa, &r.last_tab, tab);
        r.takeSize(view);
        if (before) |b| if (!std.mem.eql(u8, b, tab)) r.tend(b);
        r.changed();
        if (r.findTab(tab)) |t| if (t.field) |field| r.sendField(view, tab, @as(??protocol.BrowserRect, field));
    }

    /// The tab that the view shows takes the view's size: that of who looked last.
    fn takeSize(r: *Run, view: []const u8) void {
        const v = r.views.getPtr(view) orelse return;
        const size = v.size;
        const shown = v.shown;
        const tab = r.scratch.allocator().dupe(u8, v.tab orelse return) catch return;
        if (shown) if (r.findTab(tab)) |t| if (!t.size.eql(size)) {
            r.closeLists(.{ .tab = tab });
            t.level = 0;
            t.size = size;
        };
        r.tend(tab);
    }

    /// Sends the view the newest picture of its tab, if it wants one and it may go now.
    fn deliver(r: *Run, view: []const u8) void {
        const v = r.views.getPtr(view) orelse return;
        const tab = v.tab orelse return;
        const t = r.findTab(tab) orelse return;
        const frame = t.latest orelse return;
        if (!v.wants(frame.n)) return;
        if (r.ctx.pending() > pending_limit) {
            if (r.frames_due == null) r.frames_due = r.now().addDuration(pending_check);
            return;
        }
        const marks: []const protocol.BrowserMark = if (v.marks.getPtr(tab)) |m| m.items else &.{};
        v.takes(frame.n);
        const a = r.scratch.allocator();
        const tab_id = a.dupe(u8, tab) catch return;
        if (marks.len == 0) {
            _ = frame.retain();
            defer frame.release(r.gpa);
            return r.sendPicture(view, tab_id, frame, null);
        }
        v.measuring = true;
        const arena = newArena(r.gpa) catch return;
        const al = arena.allocator();
        const own_view = al.dupe(u8, view) catch return freeArena(arena);
        const own_tab = al.dupe(u8, tab_id) catch return freeArena(arena);
        const own_marks = clone(al, marks) catch return freeArena(arena);
        const page = t.page();
        _ = frame.retain();
        r.ctx.tasks.concurrent(r.io, measureTask, .{ r, r.epoch, arena, own_view, own_tab, frame, own_marks, page }) catch {
            v.measuring = false;
            frame.release(r.gpa);
            if (page) |p| p.deinit();
            freeArena(arena);
        };
    }

    /// Without a page to read, each mark is told without a place.
    fn measureTask(r: *Run, epoch: u64, arena: *Arena, view: []const u8, tab: []const u8, frame: *Frame, marks: []const protocol.BrowserMark, page: ?Page) Io.Cancelable!void {
        var handed = false;
        defer if (!handed) {
            frame.release(r.gpa);
            freeArena(arena);
        };
        defer if (page) |p| p.deinit();
        const a = arena.allocator();
        const placed: []const protocol.BrowserMarkRect = placed: {
            if (page) |p| {
                if (p.marks(a, marks, frame.scroll)) |x| break :placed x else |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => {},
                }
            }
            const out = a.alloc(protocol.BrowserMarkRect, marks.len) catch return;
            for (marks, out) |m, *o| o.* = .{ .id = m.id };
            break :placed out;
        };
        handed = true;
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .measured = .{ .view = view, .tab = tab, .frame = frame, .marks = placed } } } });
    }

    fn sendPicture(r: *Run, view: []const u8, tab: []const u8, frame: *const Frame, marks: ?[]const protocol.BrowserMarkRect) void {
        if (frame.data.len > picture_limit) return r.coarser(tab);
        const before = r.views.getPtr(view) orelse return;
        if (!same(before.tab, tab) or !before.shown) return;
        // The app drops the pictures of another tab than the state's.
        if (!same(before.told_tab, before.tab)) r.sendStates();
        const v = r.views.getPtr(view) orelse return;
        const seq = v.next(r.gpa);
        r.send(.{ .@"browser.frame" = .{
            .css_height = frame.css_height,
            .css_width = frame.css_width,
            .data = frame.data,
            .height = frame.height,
            .marks = marks,
            .mime = .@"image/jpeg",
            .seq = seq,
            .tab = tab,
            .view = view,
            .width = frame.width,
        } });
    }

    /// A picture of the tab was too large: the next is smaller, and comes at once.
    fn coarser(r: *Run, tab: []const u8) void {
        const t = r.findTab(tab) orelse return;
        if (t.coarser()) {
            for (r.views.values()) |*v| if (same(v.tab, tab)) v.again();
            r.tend(tab);
        }
    }

    /// Tells the views that show the tab (or `only` one) of the text field that has the focus.
    fn sendField(r: *Run, only: ?[]const u8, tab: []const u8, field: ??protocol.BrowserRect) void {
        for (r.views.keys(), r.views.values()) |id, v| {
            if (same(v.tab, tab) and v.shown and (only == null or std.mem.eql(u8, only.?, id))) {
                r.send(.{ .@"browser.focus" = .{
                    .editable = field != null,
                    .rect = if (field) |f| f else null,
                    .tab = tab,
                    .view = id,
                } });
            }
        }
    }

    // --- The lists of <select>s ---

    /// A page tells of a list of the document `world`: that it is open, or not any more.
    fn onList(r: *Run, tab: []const u8, world: i64, told: json.Value) void {
        const a = r.scratch.allocator();
        const n = json.Value.asInt(told.get("n")) orelse return;
        const t = r.findTab(tab) orelse return;
        const target = if (t.target) |*x| x else return;
        const here: ?*tab_zig.List = if (t.list) |*l| if (l.page.world == world) l else null else null;
        const list: ?protocol.BrowserSelectList = if (told.get("list")) |l|
            protocol.BrowserSelectList.parse(a, l) catch null
        else {
            // One that was closed here meanwhile is not it.
            if (here) |h| if (h.n == n) r.closeLists(.{ .tab = tab });
            return;
        };
        // It is for who pressed something just now, or has the one it takes the place of.
        var view: ?[]const u8 = null;
        if (json.Value.asBool(told.get("again")) == true) {
            if (here) |h| view = a.dupe(u8, h.view) catch return;
        } else if (t.touched) |x| {
            if (r.now().nanoseconds - x.at.nanoseconds < pressed_time.nanoseconds) view = a.dupe(u8, x.view) catch return;
        }
        if (view) |w| {
            const ok = if (r.views.getPtr(w)) |v| v.shown and same(v.tab, tab) else false;
            if (!ok) view = null;
        }
        var page = Page.init(r.gpa, target.cdp, target.session, world) catch return;
        r.closeLists(.{ .tab = tab });
        if (view == null or list == null) return r.chooseAside(page, n);
        r.lists += 1;
        const disabled = r.gpa.alloc(bool, list.?.options.len) catch return page.deinit();
        for (list.?.options, disabled) |o, *d| d.* = o.disabled == true;
        const id = std.fmt.allocPrint(r.gpa, "{s}-{d}", .{ r.ctx.made, r.lists }) catch {
            r.gpa.free(disabled);
            return page.deinit();
        };
        const owner = r.gpa.dupe(u8, view.?) catch {
            r.gpa.free(id);
            r.gpa.free(disabled);
            return page.deinit();
        };
        const again = r.findTab(tab) orelse unreachable;
        again.list = .{ .id = id, .view = owner, .page = page, .n = n, .disabled = disabled };
        r.send(.{ .@"browser.select" = .{ .id = id, .list = list, .tab = tab, .view = owner } });
    }

    /// Ends a list in the page with no choice, beside. It takes `page`.
    fn chooseAside(r: *Run, page: Page, n: i64) void {
        r.ctx.tasks.concurrent(r.io, chooseNone, .{ page, n }) catch page.deinit();
    }

    fn chooseNone(page: Page, n: i64) Io.Cancelable!void {
        defer page.deinit();
        _ = try page.choose(n, null);
    }

    /// Closes the open lists that `which` takes, in the page and in the app. (An agent that begins to operate a tab
    /// closes its list: 4rtofl/Gasho.Daemon#430.)
    fn closeLists(r: *Run, which: Which) void {
        for (r.tabs.items) |*t| {
            const l = t.list orelse continue;
            if (which.tab) |x| if (!std.mem.eql(u8, t.id, x)) continue;
            if (which.not_tab) |x| if (std.mem.eql(u8, t.id, x)) continue;
            if (which.view) |x| if (!std.mem.eql(u8, l.view, x)) continue;
            if (which.world) |x| if (l.page.world != x) continue;
            t.list = null;
            if (r.views.contains(l.view)) r.send(.{ .@"browser.select" = .{ .id = l.id, .list = null, .tab = t.id, .view = l.view } });
            const page = l.page.copy() catch null;
            if (page) |p| r.chooseAside(p, l.n);
            l.deinit(r.gpa);
        }
    }

    fn choose(r: *Run, view: []const u8, tab: []const u8, id: []const u8, selected: ?[]const i64) void {
        const t = r.findTab(tab) orelse return;
        const l = t.list orelse return;
        // Closed meanwhile.
        if (!std.mem.eql(u8, l.id, id) or !std.mem.eql(u8, l.view, view)) return;
        t.list = null;
        defer l.deinit(r.gpa);
        const gave_up = selected == null;
        var choice: ?usize = null;
        if (selected) |s| if (s.len == 1) {
            if (std.math.cast(usize, s[0])) |n| if (n < l.disabled.len and !l.disabled[n]) {
                choice = n;
            };
        };
        const arena = newArena(r.gpa) catch return;
        const own = arena.allocator().dupe(u8, view) catch return freeArena(arena);
        const page = l.page.copy() catch return freeArena(arena);
        r.ctx.tasks.concurrent(r.io, chooseTask, .{ r, arena, own, page, l.n, gave_up, choice }) catch {
            page.deinit();
            freeArena(arena);
        };
    }

    fn chooseTask(r: *Run, arena: *Arena, view: []const u8, page: Page, n: i64, gave_up: bool, choice: ?usize) Io.Cancelable!void {
        defer freeArena(arena);
        defer page.deinit();
        const chosen = try page.choose(n, choice);
        // Given up, or chosen.
        if (gave_up or (chosen and choice != null)) return;
        r.refuse(view, "browser.select.choose", "それは選べませんでした。もう一度開いて選んでください。");
    }

    // --- The tabs ---

    fn findTab(r: *Run, id: []const u8) ?*Tab {
        for (r.tabs.items) |*t| if (std.mem.eql(u8, t.id, id)) return t;
        return null;
    }

    /// Adds an empty tab, after another or as the last; its ID (in `scratch`).
    fn addTab(r: *Run, size: Size, after: ?[]const u8) ?[]const u8 {
        r.tab_ids += 1;
        // Not one that a gasho-daemon before used.
        const id = std.fmt.allocPrint(r.scratch.allocator(), "{s}-{d}", .{ r.ctx.made, r.tab_ids }) catch return null;
        var at = r.tabs.items.len;
        if (after) |x| for (r.tabs.items, 0..) |t, i| {
            if (std.mem.eql(u8, t.id, x)) at = i + 1;
        };
        var t = Tab.init(r.gpa, r.io, &r.ctx.tasks, id, size) catch return null;
        r.tabs.insert(r.gpa, at, t) catch {
            t.deinit();
            return null;
        };
        r.changed();
        return id;
    }

    /// Takes the tab out. Who showed it shows the one that takes its place.
    fn dropTab(r: *Run, tab: []const u8) void {
        const a = r.scratch.allocator();
        const id = a.dupe(u8, tab) catch return;
        const at = for (r.tabs.items, 0..) |t, i| {
            if (std.mem.eql(u8, t.id, id)) break i;
        } else return;
        r.closeLists(.{ .tab = id });
        var gone = r.tabs.orderedRemove(at);
        gone.deinit();
        const len = r.tabs.items.len;
        const next: ?[]const u8 = if (len == 0) null else a.dupe(u8, r.tabs.items[@min(at, len - 1)].id) catch return;
        if (same(r.last_tab, id)) setOpt(r.gpa, &r.last_tab, next);
        var showed: std.ArrayList([]const u8) = .empty;
        for (r.views.keys(), r.views.values()) |view, *v| {
            if (v.marks.fetchOrderedRemove(id)) |kv| {
                r.gpa.free(kv.key);
                var m = kv.value;
                m.arena.deinit();
            }
            if (same(v.tab, id)) {
                setOpt(r.gpa, &v.tab, null);
                showed.append(a, view) catch {};
            }
        }
        if (next) |n| for (showed.items) |view| {
            r.look(view, n);
            r.deliver(view);
        };
        r.changed();
    }

    /// Tells the tab to go to `url` (address.toOpen's), now or once it has a target.
    fn go(r: *Run, id: []const u8, url: []const u8) void {
        const t = r.findTab(id) orelse return;
        t.trip += 1;
        t.clearError();
        t.put_back = false;
        t.loading = true;
        const arena = newArena(r.gpa) catch return;
        const a = arena.allocator();
        const own_url = a.dupe(u8, url) catch return freeArena(arena);
        const own_tab = a.dupe(u8, id) catch return freeArena(arena);
        t.setGoing(own_url);
        const trip = t.trip;
        const target = if (t.target) |x| if (x.ready) x else null else null;
        const x = target orelse {
            freeArena(arena);
            r.tend(id);
            return r.changed();
        };
        const session = a.dupe(u8, x.session) catch return freeArena(arena);
        x.cdp.retain();
        r.ctx.tasks.concurrent(r.io, goTask, .{ r, r.epoch, arena, x.cdp, session, own_tab, trip, own_url }) catch {
            x.cdp.release();
            freeArena(arena);
        };
        r.changed();
    }

    fn goTask(r: *Run, epoch: u64, arena: *Arena, cdp: *Cdp, session: []const u8, tab: []const u8, trip: u64, url: []const u8) Io.Cancelable!void {
        defer cdp.release();
        var handed = false;
        defer if (!handed) freeArena(arena);
        const a = arena.allocator();
        var why: Why = .{};
        const params = json.from(a, .{ .url = url }) catch return;
        var failed: ?[]const u8 = null;
        if (cdp.callWithin(a, go_wait, session, "Page.navigate", params, &why)) |v| {
            if (json.Value.asString(v.get("errorText"))) |e| if (e.len > 0) {
                failed = e;
            };
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => failed = "FAILED",
        }
        handed = true;
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .went = .{ .tab = tab, .trip = trip, .failed = failed } } } });
    }

    fn tendAll(r: *Run) void {
        var i: usize = 0;
        while (i < r.tabs.items.len) : (i += 1) r.tend(r.tabs.items[i].id);
    }

    /// Gives the tab a target once somebody looks at it or it is to go somewhere, and has its pictures taken while
    /// somebody looks.
    fn tend(r: *Run, id: []const u8) void {
        var watched = false;
        for (r.views.values()) |v| if (v.shown and same(v.tab, id)) {
            watched = true;
        };
        const running = r.running orelse return;
        const t = r.findTab(id) orelse return;
        if (t.target != null) return t.cast(watched);
        if (t.creating or !(watched or t.going != null)) return;
        const arena = newArena(r.gpa) catch return;
        const own = arena.allocator().dupe(u8, id) catch return freeArena(arena);
        t.creating = true;
        const cdp = running.chromium.cdp;
        cdp.retain();
        r.ctx.tasks.concurrent(r.io, createTask, .{ r, r.epoch, arena, cdp, own }) catch {
            t.creating = false;
            cdp.release();
            freeArena(arena);
        };
    }

    fn createTask(r: *Run, epoch: u64, arena: *Arena, cdp: *Cdp, tab: []const u8) Io.Cancelable!void {
        defer cdp.release();
        var handed = false;
        defer if (!handed) freeArena(arena);
        const a = arena.allocator();
        var why: Why = .{};
        const params = json.from(a, .{ .url = "about:blank" }) catch return;
        var target: ?[]const u8 = null;
        if (cdp.call(a, null, "Target.createTarget", params, &why)) |v| {
            target = json.Value.asString(v.get("targetId"));
        } else |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        }
        handed = true;
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .created = .{ .tab = tab, .target = target } } } });
    }

    /// The tab has its target: it goes where it was told to, or back to where it was.
    fn takeTarget(r: *Run, id: []const u8, target: []const u8, session: []const u8) void {
        const running = r.running orelse return;
        const cdp = running.chromium.cdp;
        const t = r.findTab(id) orelse return;
        t.take(cdp, target, session);
        if (t.going == null and t.at.len > 0) t.setGoing(t.at);
        t.loading = t.loading or t.going != null;
        r.tend(id);
        const arena = newArena(r.gpa) catch return;
        const a = arena.allocator();
        const tab = a.dupe(u8, id) catch return freeArena(arena);
        const own_session = a.dupe(u8, session) catch return freeArena(arena);
        cdp.retain();
        r.ctx.tasks.concurrent(r.io, settleTask, .{ r, r.epoch, arena, cdp, tab, own_session }) catch {
            cdp.release();
            freeArena(arena);
        };
    }

    fn settleTask(r: *Run, epoch: u64, arena: *Arena, cdp: *Cdp, tab: []const u8, session: []const u8) Io.Cancelable!void {
        defer cdp.release();
        var handed = false;
        defer if (!handed) freeArena(arena);
        try tab_zig.settled(r.gpa, cdp, session);
        handed = true;
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .settled = .{ .tab = tab, .session = session } } } });
    }

    /// Closes a target that is no tab's any more; what is still told of it is not heard.
    fn closeTarget(r: *Run, target: []const u8) void {
        const running = r.running orelse return;
        const a = r.scratch.allocator();
        const params = json.from(a, .{ .targetId = target }) catch return;
        running.chromium.cdp.tell(null, "Target.closeTarget", params);
        running.addOther(r.gpa, target) catch {};
    }

    /// A page opened a window: it becomes a tab beside the page's.
    fn onWindow(r: *Run, opener: ?[]const u8, target: []const u8, session: []const u8) void {
        const a = r.scratch.allocator();
        var from: ?struct { id: []const u8, size: Size, view: ?[]const u8, at: Io.Timestamp } = null;
        if (opener) |o| for (r.tabs.items) |t| {
            const x = t.target orelse continue;
            if (!std.mem.eql(u8, x.id, o)) continue;
            from = .{
                .id = a.dupe(u8, t.id) catch return,
                .size = t.size,
                .view = if (t.touched) |p| a.dupe(u8, p.view) catch return else null,
                .at = if (t.touched) |p| p.at else .zero,
            };
            break;
        };
        if (r.tabs.items.len >= tabs_max) {
            r.closeTarget(target);
            if (from) |f| if (r.findTab(f.id)) |t| {
                t.log(.warning, std.fmt.comptimePrint("タブは {d} までなので、ページが開こうとした窓を開きませんでした。", .{tabs_max}), null);
            };
            return;
        }
        const size = if (from) |f| f.size else Size.init(1280, 800, 1.0);
        const id = r.addTab(size, if (from) |f| f.id else null) orelse return;
        if (r.findTab(id)) |t| t.loading = true;
        r.takeTarget(id, target, session);
        // Who pressed the link looks at where it leads.
        if (from) |f| if (f.view) |view| {
            if (r.now().nanoseconds - f.at.nanoseconds < pressed_time.nanoseconds) {
                if (r.views.getPtr(view)) |v| if (same(v.tab, f.id)) r.look(view, id);
            }
        };
    }

    fn creatingUnknown(r: *const Run) bool {
        for (r.tabs.items) |t| if (t.creating and t.made == null) return true;
        return false;
    }

    fn onDone(r: *Run, d: Done) void {
        defer freeArena(d.arena);
        const a = r.scratch.allocator();
        switch (d.what) {
            .started => |s| r.onStarted(s),
            .created => |c| {
                if (c.target) |target| {
                    const session = r.unclaimed.fetchOrderedRemove(target);
                    defer if (session) |kv| {
                        r.gpa.free(kv.key);
                        r.gpa.free(kv.value);
                    };
                    if (r.findTab(c.tab)) |t| {
                        if (session) |kv| r.takeTarget(c.tab, target, kv.value) else t.setMade(target);
                    } else {
                        // The tab was closed meanwhile.
                        r.closeTarget(target);
                    }
                } else if (r.findTab(c.tab)) |t| {
                    t.creating = false;
                    t.loading = false;
                    t.fail(.failed, "タブを開けませんでした。");
                }
                // Whatever no tab asked for, a page opened.
                if (!r.creatingUnknown()) {
                    var left = r.unclaimed;
                    r.unclaimed = .empty;
                    defer left.deinit(r.gpa);
                    for (left.keys(), left.values()) |target, session| {
                        r.onWindow(null, target, session);
                        r.gpa.free(target);
                        r.gpa.free(session);
                    }
                }
                r.changed();
            },
            .settled => |s| {
                const t = r.findTab(s.tab) orelse return;
                const target = if (t.target) |*x| x else return;
                if (!std.mem.eql(u8, target.session, s.session)) return;
                target.ready = true;
                if (t.going) |url| {
                    const own = a.dupe(u8, url) catch return;
                    r.go(s.tab, own);
                }
            },
            .went => |w| {
                const t = r.findTab(w.tab) orelse return;
                if (t.trip != w.trip) return;
                // Without a failure, the document tells that it came.
                const why = w.failed orelse return;
                t.loading = false;
                // Stopped, or a download: it stays where it was. Else Chromium's page of the error comes at that address.
                if (std.mem.find(u8, why, "ERR_ABORTED") == null) {
                    if (t.going) |to| t.setAt(to);
                    const said = address.why(a, why) catch return;
                    t.fail(said.kind, said.text);
                }
                t.setGoing(null);
                r.changed();
            },
            .history => |h| if (r.findTab(h.tab)) |t| {
                t.back = h.back;
                t.forward = h.forward;
                r.changed();
            },
            .measured => |m| {
                defer m.frame.release(r.gpa);
                if (r.views.getPtr(m.view)) |v| {
                    v.measuring = false;
                    r.sendPicture(m.view, m.tab, m.frame, m.marks);
                    r.deliver(m.view);
                }
            },
        }
    }

    // --- What Chromium tells ---

    fn onEvent(r: *Run, e: *Event) void {
        const p = e.params;
        const str = struct {
            fn f(v: json.Value, key: []const u8) ?[]const u8 {
                return json.Value.asString(v.get(key));
            }
        }.f;
        if (std.mem.eql(u8, e.method, "Target.attachedToTarget")) {
            const info = p.get("targetInfo") orelse .null;
            const target = str(info, "targetId") orelse return;
            const session = str(p, "sessionId") orelse return;
            const running = r.running orelse return;
            if (running.others.contains(target)) return;
            for (r.tabs.items) |t| {
                if (same(t.made, target)) {
                    const id = r.scratch.allocator().dupe(u8, t.id) catch return;
                    return r.takeTarget(id, target, session);
                }
            }
            const opener = str(info, "openerId");
            if (opener == null and r.creatingUnknown()) {
                const k = r.gpa.dupe(u8, target) catch return;
                const v = r.gpa.dupe(u8, session) catch return r.gpa.free(k);
                const slot = r.unclaimed.getOrPut(r.gpa, k) catch {
                    r.gpa.free(k);
                    return r.gpa.free(v);
                };
                if (slot.found_existing) {
                    r.gpa.free(k);
                    r.gpa.free(slot.value_ptr.*);
                }
                slot.value_ptr.* = v;
            } else r.onWindow(opener, target, session);
            return;
        }
        if (std.mem.eql(u8, e.method, "Target.detachedFromTarget")) {
            // The page closed itself.
            if (str(p, "sessionId")) |s| if (r.ofSession(s)) |id| r.dropTab(id);
            return;
        }
        const session = e.session orelse return;
        if (std.mem.eql(u8, e.method, "Page.javascriptDialogOpening")) {
            // At once, whoever it is of: the page waits for it.
            const kind = str(p, "type") orelse "";
            const accept = std.mem.eql(u8, kind, "alert") or std.mem.eql(u8, kind, "beforeunload");
            if (r.running) |running| {
                const answer = json.from(r.scratch.allocator(), .{ .accept = accept }) catch return;
                running.chromium.cdp.tell(session, "Page.handleJavaScriptDialog", answer);
            }
        }
        if (r.ofSession(session)) |id| r.onPageEvent(id, e.method, p);
    }

    fn ofSession(r: *Run, session: []const u8) ?[]const u8 {
        for (r.tabs.items) |t| {
            const x = t.target orelse continue;
            if (std.mem.eql(u8, x.session, session)) return r.scratch.allocator().dupe(u8, t.id) catch null;
        }
        return null;
    }

    fn onPageEvent(r: *Run, id: []const u8, method: []const u8, p: json.Value) void {
        const a = r.scratch.allocator();
        const t = r.findTab(id) orelse return;
        const target = if (t.target) |*x| x else return;
        const eql = struct {
            fn f(x: []const u8, y: []const u8) bool {
                return std.mem.eql(u8, x, y);
            }
        }.f;
        const get = struct {
            fn f(v: json.Value, key: []const u8) json.Value {
                return v.get(key) orelse .null;
            }
        }.f;
        const str = struct {
            fn f(v: json.Value, key: []const u8) ?[]const u8 {
                return json.Value.asString(v.get(key));
            }
        }.f;
        // The outermost frame has the target's ID.
        const main = struct {
            fn f(v: json.Value, key: []const u8, own: []const u8) bool {
                const s = json.Value.asString(v.get(key)) orelse return false;
                return std.mem.eql(u8, s, own);
            }
        }.f;
        if (eql(method, "Page.screencastFrame")) {
            t.tell("Page.screencastFrameAck", .{ .sessionId = get(p, "sessionId") });
            const data = str(p, "data") orelse return;
            const m = get(p, "metadata");
            const size = view_zig.jpegSize(data) orelse return;
            if (!t.casts()) return;
            const number = struct {
                fn f(v: json.Value, key: []const u8) f64 {
                    return json.Value.asFloat(v.get(key)) orelse 0;
                }
            }.f;
            r.frames += 1;
            const frame = Frame.create(r.gpa, .{
                .n = r.frames,
                .data = data,
                .width = size[0],
                .height = size[1],
                .css_width = number(m, "deviceWidth"),
                .css_height = number(m, "deviceHeight"),
                .scroll = .{ number(m, "scrollOffsetX"), number(m, "scrollOffsetY") },
            }) catch return;
            t.show(frame);
            var i: usize = 0;
            while (i < r.views.count()) : (i += 1) {
                if (same(r.views.values()[i].tab, id)) r.deliver(r.views.keys()[i]);
            }
            return;
        } else if (eql(method, "Page.frameStartedLoading") and main(p, "frameId", target.id)) {
            t.loading = true;
        } else if (eql(method, "Page.frameStoppedLoading") and main(p, "frameId", target.id)) {
            t.loading = false;
        } else if (eql(method, "Page.frameNavigated") and main(get(p, "frame"), "id", target.id)) {
            _ = t.arrived(get(p, "frame"));
            r.readHistory(id);
            r.tend(id);
        } else if (eql(method, "Page.navigatedWithinDocument") and main(p, "frameId", target.id)) {
            if (str(p, "url")) |url| if (address.isWeb(url)) {
                t.setAt(url);
                t.setGoing(null);
            };
            r.readHistory(id);
        } else if (eql(method, "Network.loadingFailed")) {
            if (str(p, "type")) |kind| if (eql(kind, "Document")) {
                if (str(p, "requestId")) |loader| if (str(p, "errorText")) |why| t.setFailure(loader, why);
            };
            return;
        } else if (eql(method, "Fetch.requestPaused")) {
            t.tell("Fetch.failRequest", .{ .requestId = get(p, "requestId"), .errorReason = "BlockedByClient" });
            return;
        } else if (eql(method, "Inspector.targetCrashed")) {
            t.crashed = true;
            t.loading = false;
            t.dropLatest();
            target.world = null;
            target.recast = null;
            t.fail(.crashed, "ページが落ちました。読み直してください。");
            r.closeLists(.{ .tab = id });
        } else if (eql(method, "Runtime.executionContextCreated")) {
            const c = get(p, "context");
            const name = str(c, "name") orelse return;
            if (!eql(name, page_zig.world_name) or !main(get(c, "auxData"), "frameId", target.id)) return;
            target.world = json.Value.asInt(c.get("id"));
            const had = t.field != null;
            t.begins();
            if (had) r.sendField(null, id, null);
        } else if (eql(method, "Runtime.executionContextsCleared")) {
            target.world = null;
            return r.closeLists(.{ .tab = id });
        } else if (eql(method, "Runtime.executionContextDestroyed")) {
            const gone = json.Value.asInt(p.get("executionContextId"));
            if (target.world == gone) target.world = null;
            if (gone) |w| r.closeLists(.{ .tab = id, .world = w });
            return;
        } else if (eql(method, "Runtime.bindingCalled") and eql(str(p, "name") orelse "", page_zig.tell_name)) {
            const told: json.Value = if (str(p, "payload")) |s| json.parse(a, a.dupe(u8, s) catch return) catch .null else .null;
            if (told.get("select")) |select| {
                const world = json.Value.asInt(p.get("executionContextId")) orelse 0;
                return r.onList(id, world, select);
            }
            if (str(told, "title")) |title| {
                t.setTitle(title);
            } else {
                const field: ??protocol.BrowserRect = if (json.Value.asBool(told.get("editable")) == true)
                    @as(?protocol.BrowserRect, page_zig.rect(get(told, "rect")))
                else
                    null;
                t.field = field;
                return r.sendField(null, id, field);
            }
        } else if (eql(method, "Runtime.consoleAPICalled") or eql(method, "Runtime.exceptionThrown") or eql(method, "Log.entryAdded")) {
            t.onConsole(method, p);
        } else if (eql(method, "Page.javascriptDialogOpening")) {
            if (str(p, "message")) |said| if (said.len > 0) t.log(.info, said, null);
            return;
        } else return;
        r.changed();
    }

    /// Reads whether the tab can go back and forward.
    fn readHistory(r: *Run, id: []const u8) void {
        const t = r.findTab(id) orelse return;
        const x = t.target orelse return;
        const arena = newArena(r.gpa) catch return;
        const a = arena.allocator();
        const tab = a.dupe(u8, id) catch return freeArena(arena);
        const session = a.dupe(u8, x.session) catch return freeArena(arena);
        x.cdp.retain();
        r.ctx.tasks.concurrent(r.io, historyTask, .{ r, r.epoch, arena, x.cdp, session, tab }) catch {
            x.cdp.release();
            freeArena(arena);
        };
    }

    fn historyTask(r: *Run, epoch: u64, arena: *Arena, cdp: *Cdp, session: []const u8, tab: []const u8) Io.Cancelable!void {
        defer cdp.release();
        var handed = false;
        defer if (!handed) freeArena(arena);
        const h = try tab_zig.history(arena.allocator(), cdp, session) orelse return;
        handed = true;
        r.put(.{ .done = .{ .epoch = epoch, .arena = arena, .what = .{ .history = .{
            .tab = tab,
            .back = beside(h, false) != null,
            .forward = beside(h, true) != null,
        } } } });
    }

    // --- What the apps ask ---

    fn onHub(r: *Run, m: *const protocol.HubToDaemon) void {
        const view = viewOf(m.*) orelse return;
        if (!r.views.contains(view)) return;
        // Asked for while it rests: it starts again.
        const passive = switch (m.*) {
            .@"browser.close", .@"browser.frame.ack" => true,
            .@"browser.show" => |x| !x.shown,
            else => false,
        };
        if (r.status == .resting and !passive) r.begin();
        const a = r.scratch.allocator();
        switch (m.*) {
            .@"browser.close" => {
                var kv = r.views.fetchOrderedRemove(view) orelse return;
                const tab: ?[]const u8 = if (kv.value.tab) |t| a.dupe(u8, t) catch null else null;
                r.gpa.free(kv.key);
                kv.value.deinit(r.gpa);
                if (tab) |t| {
                    r.closeLists(.{ .view = view });
                    r.tend(t);
                }
            },
            .@"browser.show" => |x| {
                if (r.views.getPtr(view)) |v| {
                    v.shown = x.shown;
                    v.again();
                }
                if (!x.shown) r.closeLists(.{ .view = view });
                r.takeSize(view);
                r.deliver(view);
            },
            .@"browser.resize" => |x| {
                if (r.views.getPtr(view)) |v| {
                    v.size = Size.init(x.width, x.height, x.scale);
                    v.again();
                }
                r.takeSize(view);
                r.deliver(view);
            },
            .@"browser.frame.ack" => |x| {
                if (r.views.getPtr(view)) |v| v.acked(x.seq);
                r.deliver(view);
            },
            .@"browser.refused" => |x| {
                if (std.mem.eql(u8, x.message, "browser.select")) return r.closeLists(.{ .view = view });
                if (!std.mem.eql(u8, x.message, "browser.frame")) return log("browser: the Gasho server refused a message of a view", .{});
                if (r.views.getPtr(view)) |v| {
                    v.acked(x.seq orelse std.math.maxInt(i64));
                    if (v.tab) |t| {
                        const tab = a.dupe(u8, t) catch return;
                        r.coarser(tab);
                    }
                }
            },
            .@"browser.tab.add" => |x| {
                var url: ?[]const u8 = null;
                if (x.url) |u| {
                    url = (address.toOpen(a, u) catch return) orelse return r.refuse(view, "browser.tab.add", address.only_web);
                }
                if (r.tabs.items.len >= tabs_max) {
                    return r.refuse(view, "browser.tab.add", std.fmt.comptimePrint("1 つのセッションで開けるタブは {d} までです。", .{tabs_max}));
                }
                const size = r.views.getPtr(view).?.size;
                const id = r.addTab(size, null) orelse return;
                if (url) |u| r.go(id, u);
                r.look(view, id);
            },
            .@"browser.tab.close" => |x| {
                if (r.findTab(x.tab)) |t| {
                    const target: ?[]const u8 = if (t.target) |g| g.id else t.made;
                    if (target) |g| {
                        const own = a.dupe(u8, g) catch return;
                        r.closeTarget(own);
                    }
                }
                r.dropTab(x.tab);
            },
            .@"browser.tab.select" => |x| {
                if (r.findTab(x.tab) == null) return r.refuse(view, "browser.tab.select", no_tab);
                r.look(view, x.tab);
                r.deliver(view);
            },
            .@"browser.navigate" => |x| {
                const url = (address.toOpen(a, x.url) catch return) orelse return r.refuse(view, "browser.navigate", address.only_web);
                if (r.findTab(x.tab) == null) return r.refuse(view, "browser.navigate", no_tab);
                r.go(x.tab, url);
            },
            .@"browser.history" => |x| r.history(view, x.tab, x.action),
            .@"browser.select.choose" => |x| r.choose(view, x.tab, x.id, x.selected),
            .@"browser.input" => |x| {
                const action: ?protocol.BrowserInputAction = if (x.input == .mouse) x.input.mouse.action else null;
                if (action == .down) r.closeLists(.{ .tab = x.tab, .view = view });
                const pressed = action == .down or action == .up or x.input == .key;
                if (r.findTab(x.tab)) |t| {
                    if (pressed) t.setTouched(view);
                    if (t.target) |g| g.input.send(x.input);
                }
            },
            .@"browser.marks.set" => |x| {
                if (r.findTab(x.tab) == null) return;
                if (r.views.getPtr(view)) |v| {
                    var marks = view_zig.Marks.init(r.gpa, x.marks) catch return;
                    const key = r.gpa.dupe(u8, x.tab) catch return marks.arena.deinit();
                    const slot = v.marks.getOrPut(r.gpa, key) catch {
                        r.gpa.free(key);
                        return marks.arena.deinit();
                    };
                    if (slot.found_existing) {
                        r.gpa.free(key);
                        slot.value_ptr.arena.deinit();
                    }
                    slot.value_ptr.* = marks;
                    v.again();
                }
                r.deliver(view);
            },
            .@"browser.element.reveal" => |x| {
                const t = r.findTab(x.tab) orelse return;
                const page = t.page() orelse return;
                const arena = newArena(r.gpa) catch return page.deinit();
                const selector = clone(arena.allocator(), x.selector) catch {
                    page.deinit();
                    return freeArena(arena);
                };
                r.ctx.tasks.concurrent(r.io, revealTask, .{ arena, page, selector }) catch {
                    page.deinit();
                    freeArena(arena);
                };
            },
            .@"browser.element.get" => |x| r.read(view, x.request_id, x.tab, .{ .element = .{ x.x, x.y } }),
            .@"browser.selection.get" => |x| r.read(view, x.request_id, x.tab, .selection),
            .@"browser.console.get" => |x| {
                const t = r.findTab(x.tab);
                const entries: []const protocol.BrowserConsoleEntry = if (t) |y| y.consoleTold(a) catch return else &.{};
                r.send(.{ .@"browser.console" = .{
                    .@"error" = if (t == null) no_tab else null,
                    .entries = entries,
                    .request_id = x.request_id,
                    .tab = x.tab,
                    .view = view,
                } });
            },
            .@"browser.data.clear" => |x| {
                const runs = r.status == .ready or r.status == .starting;
                r.stop();
                const wiped = r.wipe(view, x.request_id);
                if (runs) r.start(wiped) else if (wiped) |g| g.release(r.gpa);
            },
            .@"browser.install" => r.install(),
            // No agent operates it yet (4rtofl/Gasho.Daemon#430).
            else => {},
        }
    }

    fn revealTask(arena: *Arena, page: Page, selector: []const []const u8) Io.Cancelable!void {
        defer freeArena(arena);
        defer page.deinit();
        page.reveal(arena.allocator(), selector) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    const Read = union(enum) { element: [2]f64, selection };

    /// browser.element.get and browser.selection.get: read beside, and answered.
    fn read(r: *Run, view: []const u8, request_id: []const u8, tab: []const u8, what: Read) void {
        const arena = newArena(r.gpa) catch return;
        const a = arena.allocator();
        const own_view = a.dupe(u8, view) catch return freeArena(arena);
        const own_request = a.dupe(u8, request_id) catch return freeArena(arena);
        const own_tab = a.dupe(u8, tab) catch return freeArena(arena);
        const t = r.findTab(tab);
        const page: ?Page = if (t) |x| x.page() else null;
        const url: []const u8 = if (t) |x| address.told(a, x.at) catch "" else "";
        r.ctx.tasks.concurrent(r.io, readTask, .{ r, arena, own_view, own_request, own_tab, what, t != null, page, url }) catch {
            if (page) |p| p.deinit();
            freeArena(arena);
        };
    }

    fn readTask(r: *Run, arena: *Arena, view: []const u8, request_id: []const u8, tab: []const u8, what: Read, there: bool, page: ?Page, url: []const u8) Io.Cancelable!void {
        defer freeArena(arena);
        defer if (page) |p| p.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        var text: ?[]const u8 = if (there) null else no_tab;
        switch (what) {
            .element => |at| {
                var element: ?protocol.BrowserElement = null;
                if (page) |p| {
                    if (p.element(a, at[0], at[1], url, &why)) |x| element = x else |e| switch (e) {
                        error.Canceled => return error.Canceled,
                        error.Failed => text = why.text,
                        error.OutOfMemory => return,
                    }
                }
                r.send(.{ .@"browser.element" = .{ .element = element, .@"error" = text, .request_id = request_id, .tab = tab, .view = view } });
            },
            .selection => {
                var selected: []const u8 = "";
                var truncated: ?bool = null;
                if (page) |p| {
                    if (p.selection(a, &why)) |x| {
                        selected = x.text;
                        if (x.truncated) truncated = true;
                    } else |e| switch (e) {
                        error.Canceled => return error.Canceled,
                        error.Failed => text = why.text,
                        error.OutOfMemory => return,
                    }
                }
                r.send(.{ .@"browser.selection" = .{ .@"error" = text, .request_id = request_id, .tab = tab, .text = selected, .truncated = truncated, .view = view } });
            },
        }
    }

    fn history(r: *Run, view: []const u8, tab: []const u8, action: protocol.HubToDaemonAction) void {
        const t = r.findTab(tab) orelse return r.refuse(view, "browser.history", no_tab);
        switch (action) {
            .reload => {
                // Of a page that failed, Chromium would read its own page of the error again.
                if (t.@"error" != null or !t.ready()) {
                    const url = r.scratch.allocator().dupe(u8, t.addressNow()) catch return;
                    if (url.len > 0) r.go(tab, url);
                } else t.tell("Page.reload", json.empty_object);
            },
            .stop => {
                t.tell("Page.stopLoading", json.empty_object);
                if (!t.ready()) {
                    t.setGoing(null);
                    t.loading = false;
                }
                r.changed();
            },
            .back, .forward => {
                const x = t.target orelse return;
                const arena = newArena(r.gpa) catch return;
                const session = arena.allocator().dupe(u8, x.session) catch return freeArena(arena);
                x.cdp.retain();
                r.ctx.tasks.concurrent(r.io, moveTask, .{ arena, x.cdp, session, action == .forward }) catch {
                    x.cdp.release();
                    freeArena(arena);
                };
            },
            else => {},
        }
    }

    fn moveTask(arena: *Arena, cdp: *Cdp, session: []const u8, forward: bool) Io.Cancelable!void {
        defer freeArena(arena);
        defer cdp.release();
        const a = arena.allocator();
        const h = try tab_zig.history(a, cdp, session) orelse return;
        const id = beside(h, forward) orelse return;
        cdp.tell(session, "Page.navigateToHistoryEntry", json.from(a, .{ .entryId = id }) catch return);
    }
};

fn addOtherImpl(r: *Running, gpa: Allocator, id: []const u8) Allocator.Error!void {
    if (r.others.contains(id)) return;
    const copy = try gpa.dupe(u8, id);
    r.others.put(gpa, copy, {}) catch |e| {
        gpa.free(copy);
        return e;
    };
}

/// The nearest entry of a tab's history before or after the one it shows that is of a page it may show.
fn beside(history: json.Value, forward: bool) ?i64 {
    const at = std.math.cast(usize, json.Value.asInt(history.get("currentIndex")) orelse return null) orelse return null;
    const entries = json.Value.asArray(history.get("entries")) orelse return null;
    const web = struct {
        fn f(e: json.Value) bool {
            return address.isWeb(json.Value.asString(e.get("url")) orelse return false);
        }
    }.f;
    var found: ?json.Value = null;
    if (forward) {
        var i = at +| 1;
        while (i < entries.len) : (i += 1) if (web(entries[i])) {
            found = entries[i];
            break;
        };
    } else {
        var i = @min(at, entries.len);
        while (i > 0) {
            i -= 1;
            if (web(entries[i])) {
                found = entries[i];
                break;
            }
        }
    }
    return json.Value.asInt((found orelse return null).get("id"));
}

/// The view that a message is about.
pub fn viewOf(m: protocol.HubToDaemon) ?[]const u8 {
    return switch (m) {
        inline .@"browser.close",
        .@"browser.show",
        .@"browser.resize",
        .@"browser.tab.add",
        .@"browser.tab.close",
        .@"browser.tab.select",
        .@"browser.navigate",
        .@"browser.history",
        .@"browser.input",
        .@"browser.frame.ack",
        .@"browser.element.get",
        .@"browser.element.reveal",
        .@"browser.marks.set",
        .@"browser.console.get",
        .@"browser.selection.get",
        .@"browser.select.choose",
        .@"browser.ports.get",
        .@"browser.data.clear",
        .@"browser.control",
        .@"browser.install",
        => |x| x.view,
        .@"browser.refused" => |x| x.view,
        else => null,
    };
}

/// Removes a folder; one that is not there is fine. What a process that just ended still wrote is waited for.
fn remove(io: Io, dir: []const u8) !void {
    var tries: usize = 0;
    while (true) {
        if (Io.Dir.cwd().deleteTree(io, dir)) |_| return else |e| {
            if (e == error.Canceled) return error.Canceled;
            tries += 1;
            if (tries == 20) return e;
        }
        try io.sleep(.fromMilliseconds(100), .awake);
    }
}
