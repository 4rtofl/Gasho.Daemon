// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The ui interface of one instance (wasm-host/src/views.rs): the views it has, the calls that draw and handle them,
//! and the checked trees.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Why = @import("../../base/why.zig").Why;
const runtime = @import("runtime.zig");
const core_mod = @import("core.zig");
const values = @import("values.zig");
const screens = @import("screens.zig");
const tree = @import("tree.zig");

pub const old_app = "このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。";
pub const not_on_web = "このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。";

/// Null when `app` draws parts of `revision`; else why not.
pub fn drawnBy(app: values.AppInfo, revision: u32) ?[]const u8 {
    if (app.revision >= revision) return null;
    return if (std.mem.eql(u8, app.kind, "web")) not_on_web else old_app;
}

/// A tree as the protocol's JSON, and the revision of its parts.
pub const Drawn = struct { revision: u32, tree: json.Value };

pub const Error = error{
    /// The message is in `why` (not a trap).
    Failed,
    /// The call ended the instance, or the instance is gone: `why` says.
    Trapped,
    /// The instance was closed with the call under way.
    Closed,
    OutOfMemory,
    Canceled,
};

pub const View = struct {
    refs: std.atomic.Value(u32) = .init(1),
    /// Held over constructor and update, so that a view has one resource.
    shows: Io.Mutex = .init,
    resource: ?u64 = null,
    key: ?[]u8 = null,
};

/// The views of an instance, and their exports.
pub const Ui = struct {
    gpa: Allocator,
    io: Io,
    inst: *runtime.Instance,
    core: *core_mod.Core,
    revision: u32,
    mutex: Io.Mutex = .init,
    all: std.StringArrayHashMapUnmanaged(*View) = .empty,

    /// The revision of the parts the component draws with, from its exports.
    pub fn revisionOf(info: json.Value) ?u32 {
        if (runtime.exports(info, "gasho:plugin/ui-2")) return 2;
        if (runtime.exports(info, "gasho:plugin/ui")) return 1;
        return null;
    }

    fn iface(u: *const Ui) [:0]const u8 {
        return if (u.revision == 2) "gasho:plugin/ui-2" else "gasho:plugin/ui";
    }

    pub fn deinit(u: *Ui) void {
        for (u.all.keys(), u.all.values()) |k, v| {
            u.gpa.free(k);
            if (v.key) |x| u.gpa.free(x);
            u.gpa.destroy(v);
        }
        u.all.deinit(u.gpa);
    }

    pub fn has(u: *Ui, instance: []const u8) bool {
        u.mutex.lockUncancelable(u.io);
        defer u.mutex.unlock(u.io);
        return u.all.contains(instance);
    }

    pub fn instances(u: *Ui, arena: Allocator) Allocator.Error![]const []const u8 {
        u.mutex.lockUncancelable(u.io);
        defer u.mutex.unlock(u.io);
        const out = try arena.alloc([]const u8, u.all.count());
        for (out, u.all.keys()) |*o, k| o.* = try arena.dupe(u8, k);
        return out;
    }

    /// The view named `instance`, made when there is none; null when it was closed. `release` it.
    fn viewOf(u: *Ui, instance: []const u8, closed: ?*const screens.AskedView) Allocator.Error!?*View {
        u.mutex.lockUncancelable(u.io);
        defer u.mutex.unlock(u.io);
        // Checked under the lock: what closes it sets this before it takes the view off (`take`).
        if (closed) |c| if (c.closed()) return null;
        if (u.all.get(instance)) |v| {
            _ = v.refs.fetchAdd(1, .monotonic);
            return v;
        }
        const v = try u.gpa.create(View);
        errdefer u.gpa.destroy(v);
        v.* = .{ .refs = .init(2) };
        const key = try u.gpa.dupe(u8, instance);
        errdefer u.gpa.free(key);
        try u.all.put(u.gpa, key, v);
        return v;
    }

    /// Lets go of the view; the last one drops its resource.
    pub fn release(u: *Ui, v: *View) void {
        if (v.refs.fetchSub(1, .acq_rel) != 1) return;
        if (v.resource) |r| {
            if (u.inst.drop(r)) |dropping| {
                const old = u.io.swapCancelProtection(.blocked);
                defer _ = u.io.swapCancelProtection(old);
                dropping.wait(u.io) catch {};
                dropping.release();
            } else |_| {}
        }
        if (v.key) |x| u.gpa.free(x);
        u.gpa.destroy(v);
    }

    /// Calls an export of the instance and waits; its result copied into `arena`.
    pub fn invoke(
        u: *Ui,
        arena: Allocator,
        export_iface: [:0]const u8,
        func: [:0]const u8,
        args: []const json.Value,
        limit_ms: u64,
        write: ?runtime.Write,
        why: *Why,
    ) Error!json.Value {
        return call(arena, u.gpa, u.io, u.inst, export_iface, func, args, limit_ms, write, why);
    }

    /// The tree of the view `instance` for `context`. `asked` fails it when the view was closed.
    pub fn render(
        u: *Ui,
        arena: Allocator,
        instance: []const u8,
        context: values.ViewContext,
        asked: ?*const screens.AskedView,
        why: *Why,
    ) Error!json.Value {
        const view = try u.viewOf(instance, asked) orelse {
            why.text = screens.view_closed;
            return error.Failed;
        };
        defer u.release(view);
        const made = try u.shown(arena, view, instance, context, why);
        const args = try arena.dupe(json.Value, &.{try json.from(arena, .{ .@"$res" = made })});
        return u.invoke(arena, u.iface(), "[method]view.render", args, runtime.render_limit_ms, null, why);
    }

    /// The view's resource, showing `context`.
    fn shown(u: *Ui, arena: Allocator, view: *View, instance: []const u8, context: values.ViewContext, why: *Why) Error!u64 {
        try view.shows.lock(u.io);
        defer view.shows.unlock(u.io);
        const key = try context.key(arena);
        const same = view.key != null and std.mem.eql(u8, view.key.?, key);
        if (view.resource) |made| {
            // Revision 1 has no view.update.
            if (u.revision != 2 or same) return made;
            const ctx = try u.core.viewContext(arena, context);
            const args = try arena.dupe(json.Value, &.{ try json.from(arena, .{ .@"$res" = made }), ctx });
            _ = try u.invoke(arena, u.iface(), "[method]view.update", args, runtime.render_limit_ms, null, why);
            const kept = try u.gpa.dupe(u8, key);
            if (view.key) |x| u.gpa.free(x);
            view.key = kept;
            return made;
        }
        const ctx = try u.core.viewContext(arena, context);
        const args = try arena.dupe(json.Value, &.{ .{ .string = instance }, ctx });
        const out = try u.invoke(arena, u.iface(), "[constructor]view", args, runtime.render_limit_ms, null, why);
        const made = json.Value.asU64(out.get("$res")) orelse {
            why.text = "view を作れませんでした。";
            return error.Failed;
        };
        view.resource = made;
        view.key = try u.gpa.dupe(u8, key);
        return made;
    }

    pub fn contributions(
        u: *Ui,
        arena: Allocator,
        place: []const u8,
        session: ?values.Session,
        worktree: ?values.Worktree,
        why: *Why,
    ) Error!json.Value {
        const args = try arena.dupe(json.Value, &.{
            .{ .string = place },
            try values.optSession(arena, session),
            try values.optWorktree(arena, worktree),
        });
        return u.invoke(arena, u.iface(), "contributions", args, runtime.render_limit_ms, null, why);
    }

    /// The result of a handler, as the WIT's result: null when it succeeded, else the plugin-error.
    pub const Handled = ?json.Value;

    fn handled(out: json.Value) Handled {
        return out.get("err");
    }

    /// Handles an event of the view `instance`. `.no_view` when there is none.
    pub fn handle(
        u: *Ui,
        arena: Allocator,
        instance: []const u8,
        event: json.Value,
        screen: screens.Screen,
        write: ?runtime.Write,
        why: *Why,
    ) Error!union(enum) { no_view, done: Handled } {
        const view = blk: {
            u.mutex.lockUncancelable(u.io);
            defer u.mutex.unlock(u.io);
            const v = u.all.get(instance) orelse break :blk null;
            if (v.resource == null) break :blk null;
            _ = v.refs.fetchAdd(1, .monotonic);
            break :blk v;
        };
        const v = view orelse {
            screen.deinit(u.gpa);
            return .no_view;
        };
        defer u.release(v);
        const rep = try u.core.addScreen(screen);
        const args = try arena.dupe(json.Value, &.{
            try json.from(arena, .{ .@"$res" = v.resource.? }),
            event,
            try json.from(arena, .{ .rep = rep }),
        });
        const out = try u.invoke(arena, u.iface(), "[method]view.handle", args, runtime.handle_limit_ms, write, why);
        return .{ .done = handled(out) };
    }

    pub fn contributionEvent(
        u: *Ui,
        arena: Allocator,
        place: []const u8,
        event: json.Value,
        screen: screens.Screen,
        write: ?runtime.Write,
        why: *Why,
    ) Error!Handled {
        const rep = try u.core.addScreen(screen);
        const args = try arena.dupe(json.Value, &.{ .{ .string = place }, event, try json.from(arena, .{ .rep = rep }) });
        const out = try u.invoke(arena, u.iface(), "contribution-event", args, runtime.handle_limit_ms, write, why);
        return handled(out);
    }

    /// Takes the view off (plugin.view.close); `release` it, which may wait for its drop.
    pub fn take(u: *Ui, instance: []const u8) ?*View {
        u.mutex.lockUncancelable(u.io);
        const entry = u.all.fetchSwapRemove(instance);
        u.mutex.unlock(u.io);
        const e = entry orelse return null;
        u.gpa.free(e.key);
        return e.value;
    }

    /// The checked tree of what render or contributions gave.
    pub fn check(u: *const Ui, arena: Allocator, raw: json.Value, empty: bool, why: *Why) tree.Error!Drawn {
        return .{
            .revision = u.revision,
            .tree = if (u.revision == 2) try tree.check2(arena, raw, why) else try tree.check1(arena, raw, empty, why),
        };
    }
};

/// Calls an export and waits for it; its result copied into `arena`.
pub fn call(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    inst: *runtime.Instance,
    iface: [:0]const u8,
    func: [:0]const u8,
    args: []const json.Value,
    limit_ms: u64,
    write: ?runtime.Write,
    why: *Why,
) Error!json.Value {
    const c = inst.call(iface, func, args, limit_ms, write) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
    };
    defer c.release();
    defer if (write != null) inst.endWrite(c.number);
    try c.wait(io);
    if (c.err) |e| {
        if (json.Value.asBool(e.get("closed")) orelse false) return error.Closed;
        if (c.harmless()) {
            why.text = try arena.dupe(u8, json.Value.asString(e.get("message")) orelse "プラグインを呼び出せませんでした。");
            return error.Failed;
        }
        const w = try @import("why.zig").Why.ended(gpa, e);
        defer w.deinit(gpa);
        why.text = try arena.dupe(u8, w.said);
        return error.Trapped;
    }
    return runtime.copy(arena, c.ok orelse .null);
}
