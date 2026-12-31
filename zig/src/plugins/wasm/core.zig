// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The host resources of an instance that have methods (interface ui-types: screen, notice-options, app-info.kept),
//! and the answers to the requests of those (wasm-host/src/core.rs). The getters of the other resources are answered
//! by the shim (values.zig).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const runtime = @import("runtime.zig");
const screens = @import("screens.zig");
const values = @import("values.zig");

const Notice = struct {
    tone: []const u8 = "info",
    detail: ?[]const u8 = null,
    label: ?[]const u8 = null,
    action: ?[]const u8 = null,

    fn deinit(n: Notice, gpa: Allocator) void {
        if (n.detail) |d| gpa.free(d);
        if (n.label) |d| gpa.free(d);
        if (n.action) |d| gpa.free(d);
    }
};

pub const Core = struct {
    gpa: Allocator,
    mutex: std.atomic.Mutex = .unlocked,
    screens: std.AutoHashMapUnmanaged(u64, screens.Screen) = .empty,
    notices: std.AutoHashMapUnmanaged(u64, Notice) = .empty,
    /// What app-info.kept answers from: the text of the list, and its position + 1 is the rep.
    kept: std.StringArrayHashMapUnmanaged([]const [2][]const u8) = .empty,
    arena: std.heap.ArenaAllocator,
    next: u64 = 1,

    pub fn init(gpa: Allocator) Core {
        return .{ .gpa = gpa, .arena = .init(gpa) };
    }

    pub fn deinit(c: *Core) void {
        var s = c.screens.valueIterator();
        while (s.next()) |v| v.deinit(c.gpa);
        c.screens.deinit(c.gpa);
        var n = c.notices.valueIterator();
        while (n.next()) |v| v.deinit(c.gpa);
        c.notices.deinit(c.gpa);
        c.kept.deinit(c.gpa);
        c.arena.deinit();
    }

    fn lock(c: *Core) void {
        while (!c.mutex.tryLock()) std.atomic.spinLoopHint();
    }

    /// Takes the screen; returns its rep.
    pub fn addScreen(c: *Core, screen: screens.Screen) Allocator.Error!u64 {
        c.lock();
        defer c.mutex.unlock();
        const rep = c.next;
        c.next += 1;
        c.screens.put(c.gpa, rep, screen) catch |e| {
            screen.deinit(c.gpa);
            return e;
        };
        return rep;
    }

    /// The rep of the kept values of an app-info: the same list has the same one.
    pub fn keptRep(c: *Core, kept: []const [2][]const u8) Allocator.Error!u64 {
        if (kept.len == 0) return 0;
        c.lock();
        defer c.mutex.unlock();
        const a = c.arena.allocator();
        var text: std.ArrayList(u8) = .empty;
        defer text.deinit(c.gpa);
        for (kept) |p| try text.print(c.gpa, "{d}:{s}{d}:{s}", .{ p[0].len, p[0], p[1].len, p[1] });
        if (c.kept.getIndex(text.items)) |i| return i + 1;
        const copy = try a.alloc([2][]const u8, kept.len);
        for (copy, kept) |*to, from| to.* = .{ try a.dupe(u8, from[0]), try a.dupe(u8, from[1]) };
        try c.kept.put(c.gpa, try a.dupe(u8, text.items), copy);
        return c.kept.count();
    }

    pub fn viewContext(c: *Core, arena: Allocator, v: values.ViewContext) Allocator.Error!json.Value {
        return values.viewContext(arena, v, try c.keptRep(v.app.kept));
    }

    /// The guest dropped a resource.
    pub fn dropped(c: *Core, kind: []const u8, rep: u64) void {
        c.lock();
        defer c.mutex.unlock();
        if (std.mem.endsWith(u8, kind, "#screen")) {
            if (c.screens.fetchRemove(rep)) |e| e.value.deinit(c.gpa);
        } else if (std.mem.endsWith(u8, kind, "#notice-options")) {
            if (c.notices.fetchRemove(rep)) |e| e.value.deinit(c.gpa);
        }
    }

    /// Answers a request of interface ui-types; false (and `r` not taken) when it is not one.
    pub fn handle(c: *Core, r: *runtime.Request) bool {
        if (!std.mem.eql(u8, r.iface, "gasho:plugin/ui-types")) return false;
        defer r.deinit();
        c.answer(r) catch |e| r.trap(@errorName(e));
        return true;
    }

    fn answer(c: *Core, r: *runtime.Request) !void {
        const a = r.arena.allocator();
        const eql = std.mem.eql;
        if (eql(u8, r.func, "[constructor]notice-options")) {
            c.lock();
            defer c.mutex.unlock();
            const rep = c.next;
            c.next += 1;
            try c.notices.put(c.gpa, rep, .{});
            return r.reply(try json.from(a, .{ .rep = rep }));
        }
        if (std.mem.startsWith(u8, r.func, "[method]notice-options.set-")) {
            c.lock();
            defer c.mutex.unlock();
            const n = c.notices.getPtr(r.rep(0)) orelse return error.UnknownResource;
            const what = r.func["[method]notice-options.set-".len..];
            if (eql(u8, what, "tone")) {
                const tone = r.str(1);
                n.tone = if (eql(u8, tone, "success")) "success" else if (eql(u8, tone, "warning")) "warning" else if (eql(u8, tone, "error")) "error" else "info";
            } else if (eql(u8, what, "detail")) {
                if (n.detail) |d| c.gpa.free(d);
                n.detail = null;
                n.detail = try c.gpa.dupe(u8, r.str(1));
            } else {
                if (n.label) |d| c.gpa.free(d);
                if (n.action) |d| c.gpa.free(d);
                n.label = null;
                n.action = null;
                n.label = try c.gpa.dupe(u8, r.str(1));
                n.action = try c.gpa.dupe(u8, r.str(2));
            }
            return r.reply(null);
        }
        if (eql(u8, r.func, "[method]app-info.kept")) {
            c.lock();
            defer c.mutex.unlock();
            const rep = r.rep(0);
            var found: json.Value = .null;
            if (rep > 0 and rep <= c.kept.count()) {
                for (c.kept.values()[@intCast(rep - 1)]) |p| {
                    if (eql(u8, p[0], r.str(1))) {
                        found = .{ .string = try a.dupe(u8, p[1]) };
                        break;
                    }
                }
            }
            return r.reply(found);
        }
        const method = if (std.mem.startsWith(u8, r.func, "[method]screen.")) r.func["[method]screen.".len..] else {
            return r.trap("unknown import of ui-types");
        };
        c.lock();
        defer c.mutex.unlock();
        const screen = c.screens.get(r.rep(0)) orelse return error.UnknownResource;
        try c.act(r, screen, method);
    }

    fn params(a: Allocator, v: json.Value) !json.Value {
        var out = json.empty_object;
        for (json.Value.asArray(v) orelse &.{}) |p| {
            const pair = json.Value.asArray(p) orelse continue;
            if (pair.len != 2) continue;
            try json.put(a, &out, json.Value.asString(pair[0]) orelse continue, pair[1]);
        }
        return out;
    }

    fn act(c: *Core, r: *runtime.Request, screen: screens.Screen, method: []const u8) !void {
        const a = r.arena.allocator();
        const eql = std.mem.eql;
        var action = json.empty_object;
        const Put = struct {
            fn all(al: Allocator, to: *json.Value, fields: []const values.Field) !void {
                for (fields) |f| try json.put(al, to, f[0], f[1]);
            }
        };
        const s = struct {
            fn s(req: *runtime.Request, i: usize) json.Value {
                return .{ .string = req.str(i) };
            }
        }.s;
        const kind: values.Field = .{ "type", .{ .string = method } };
        var result = false;
        if (eql(u8, method, "open-page") or eql(u8, method, "replace-page")) {
            try Put.all(a, &action, &.{ kind, .{ "page", s(r, 1) }, .{ "params", try params(a, r.arg(2)) } });
        } else if (eql(u8, method, "open-panel") or eql(u8, method, "replace-panel")) {
            try Put.all(a, &action, &.{ kind, .{ "panel", s(r, 1) }, .{ "params", try params(a, r.arg(2)) } });
        } else if (eql(u8, method, "close-panel")) {
            try Put.all(a, &action, &.{kind});
        } else if (eql(u8, method, "open-session")) {
            try Put.all(a, &action, &.{ kind, .{ "machine", s(r, 1) }, .{ "sessionId", s(r, 2) } });
        } else if (eql(u8, method, "open-session-panel")) {
            try Put.all(a, &action, &.{ kind, .{ "machine", s(r, 1) }, .{ "sessionId", s(r, 2) }, .{ "panel", s(r, 3) }, .{ "params", try params(a, r.arg(4)) } });
        } else if (eql(u8, method, "open-worktree-view") or eql(u8, method, "replace-worktree-view")) {
            try Put.all(a, &action, &.{ kind, .{ "machine", s(r, 1) }, .{ "path", s(r, 2) }, .{ "view", s(r, 3) }, .{ "params", try params(a, r.arg(4)) } });
        } else if (eql(u8, method, "open-url")) {
            if (!std.mem.startsWith(u8, r.str(1), "https://")) return r.reply(null);
            try Put.all(a, &action, &.{ kind, .{ "url", s(r, 1) } });
        } else if (eql(u8, method, "toast")) {
            try Put.all(a, &action, &.{ kind, .{ "message", s(r, 1) } });
        } else if (eql(u8, method, "copy-text")) {
            try Put.all(a, &action, &.{ kind, .{ "text", s(r, 1) } });
        } else if (eql(u8, method, "open-gasho")) {
            try Put.all(a, &action, &.{ kind, .{ "name", s(r, 1) } });
        } else if (eql(u8, method, "keep")) {
            try Put.all(a, &action, &.{ kind, .{ "name", s(r, 1) } });
            if (json.Value.asString(r.arg(2))) |v| try json.put(a, &action, "value", .{ .string = v });
        } else if (eql(u8, method, "notify")) {
            const taken = c.notices.fetchRemove(r.rep(2)) orelse return error.UnknownResource;
            defer taken.value.deinit(c.gpa);
            const n = taken.value;
            try Put.all(a, &action, &.{ kind, .{ "message", s(r, 1) }, .{ "tone", .{ .string = n.tone } } });
            if (n.detail) |d| try json.put(a, &action, "detail", .{ .string = try a.dupe(u8, d) });
            if (n.label) |label| {
                try json.put(a, &action, "action", try json.from(a, .{
                    .label = try a.dupe(u8, label),
                    .action = try a.dupe(u8, n.action.?),
                }));
            }
        } else if (eql(u8, method, "end-terminal") or eql(u8, method, "send-input")) {
            result = true;
            const terminal = eql(u8, method, "end-terminal");
            const permission: []const u8 = if (terminal) "terminal" else "session.input";
            if (!screen.permitted(permission)) {
                const message = try std.mem.concat(a, u8, &.{ screens.no_permission, permission });
                return r.reply(try json.from(a, .{ .err = .{ .tag = "user", .val = message } }));
            }
            try Put.all(a, &action, &.{ kind, .{ "machine", s(r, 1) }, .{ "sessionId", s(r, 2) } });
            if (!terminal) try json.put(a, &action, "text", s(r, 3));
        } else return r.trap("unknown method of screen");
        screen.push(try json.stringifyAlloc(a, action));
        r.reply(if (result) try json.from(a, .{ .ok = @as(?bool, null) }) else null);
    }
};
