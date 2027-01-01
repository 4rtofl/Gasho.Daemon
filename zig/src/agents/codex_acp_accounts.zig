// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! codex-acp as Codex's accounts are read and logged in with (daemon/antigravity.rs's accounts_codex_acp): started with
//! an account's environment while the setting codex-acp is on and codex-acp is found, in no folder of a session's.
//! Gives the accounts (system/accounts/codex_acp.zig) the connection they ask of, over AcpRpc.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Daemon = @import("../core/daemon.zig").Daemon;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const machine = @import("../core/machine.zig");
const settings = @import("../core/settings.zig");
const acp_rpc = @import("../codex/acp_rpc.zig");
const codex_acp = @import("../system/accounts/codex_acp.zig");

const AcpRpc = acp_rpc.AcpRpc;
const NAME = "Codex";

pub fn start(d: *Daemon) codex_acp.Start {
    return .{ .ctx = d, .start = open };
}

const Said = struct {
    arena: std.heap.ArenaAllocator,
    heard: codex_acp.Heard,
};

/// One connection. Freed by whoever comes last of `close` and the end of the reading (`.closed`).
const Link = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    rpc: ?*AcpRpc = null,
    queue: std.ArrayList(*Said) = .empty,
    /// Set whenever something is queued.
    came: Io.Event = .unset,
    pending: std.ArrayList(*acp_rpc.Pending) = .empty,
    closed: bool = false,
    ended: bool = false,

    fn of(ctx: *anyopaque) *Link {
        return @ptrCast(@alignCast(ctx));
    }

    fn destroy(l: *Link) void {
        for (l.queue.items) |s| {
            s.arena.deinit();
            l.gpa.destroy(s);
        }
        l.queue.deinit(l.gpa);
        l.pending.deinit(l.gpa);
        l.gpa.destroy(l);
    }

    fn push(l: *Link, heard: codex_acp.Heard) Allocator.Error!void {
        const s = try l.gpa.create(Said);
        errdefer l.gpa.destroy(s);
        s.arena = .init(l.gpa);
        errdefer s.arena.deinit();
        const a = s.arena.allocator();
        s.heard = switch (heard) {
            .closed => .closed,
            .request => |r| .{ .request = .{ .id = try clone(a, r.id), .method = try a.dupe(u8, r.method), .params = try clone(a, r.params) } },
            .notification => |n| .{ .notification = .{ .method = try a.dupe(u8, n.method), .params = try clone(a, n.params) } },
        };
        try l.queue.append(l.gpa, s);
    }

    fn hear(ctx: *anyopaque, rpc: *AcpRpc, incoming: acp_rpc.Incoming) void {
        const l = of(ctx);
        switch (incoming) {
            // A request of codex-acp's that is no URL elicitation is not answered here.
            .request => |r| if (!std.mem.eql(u8, r.method, "elicitation/create")) {
                rpc.respondError(r.id, -32601, "Method not found");
                return;
            },
            else => {},
        }
        var last = false;
        {
            l.mutex.lockUncancelable(l.io);
            defer l.mutex.unlock(l.io);
            if (incoming == .closed) {
                l.ended = true;
                last = l.closed;
            }
            if (!l.closed) l.push(switch (incoming) {
                .closed => .closed,
                .request => |r| .{ .request = .{ .id = r.id, .method = r.method, .params = r.params } },
                .notification => |n| .{ .notification = .{ .method = n.method, .params = n.params } },
            }) catch {};
            l.came.set(l.io);
        }
        if (last) l.destroy();
    }

    fn request(ptr: *anyopaque, a: Allocator, method: []const u8, params: json.Value, timeout_ms: i64, why: *Why) codex_acp.Error!json.Value {
        const l = of(ptr);
        switch (try l.rpc.?.request(a, method, params, .fromMilliseconds(timeout_ms))) {
            .ok => |v| return v,
            .err => |e| return why.fail(a, "{s}", .{e.message()}),
        }
    }

    fn begin(ptr: *anyopaque, a: Allocator, method: []const u8, params: json.Value, why: *Why) codex_acp.Error!u64 {
        const l = of(ptr);
        switch (try l.rpc.?.begin(a, method, params)) {
            .err => |e| return why.fail(a, "{s}", .{e.message()}),
            .ok => |p| {
                const kept = try l.gpa.create(acp_rpc.Pending);
                kept.* = p;
                errdefer {
                    kept.deinit();
                    l.gpa.destroy(kept);
                }
                try l.pending.append(l.gpa, kept);
                return kept.id;
            },
        }
    }

    fn pendingOf(l: *Link, id: u64) ?usize {
        for (l.pending.items, 0..) |p, i| if (p.id == id) return i;
        return null;
    }

    /// The answer to `id` if it came within `wait_ms`; a request answered is let go of.
    fn poll(ptr: *anyopaque, a: Allocator, id: u64, wait_ms: i64) codex_acp.Error!?codex_acp.Answer {
        const l = of(ptr);
        const at = l.pendingOf(id) orelse return null;
        const p = l.pending.items[at];
        if (!p.waiter.done.isSet()) {
            if (wait_ms <= 0) return null;
            p.waiter.done.waitTimeout(l.io, .{ .duration = .{ .raw = .fromMilliseconds(wait_ms), .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => if (!p.waiter.done.isSet()) return null,
            };
        }
        const answer = try p.wait(a, null) orelse return null;
        const out: codex_acp.Answer = switch (answer) {
            .ok => |v| .{ .ok = try clone(a, v) },
            .err => |e| .{ .failed = try a.dupe(u8, e.message()) },
        };
        _ = l.pending.orderedRemove(at);
        p.deinit();
        l.gpa.destroy(p);
        return out;
    }

    fn cancelRequest(ptr: *anyopaque, id: u64) void {
        const l = of(ptr);
        var arena: std.heap.ArenaAllocator = .init(l.gpa);
        defer arena.deinit();
        var params = json.empty_object;
        json.put(arena.allocator(), &params, "requestId", .{ .int = @intCast(id) }) catch return;
        l.rpc.?.notify("$/cancel_request", params);
    }

    fn next(ptr: *anyopaque, a: Allocator, wait_ms: i64) codex_acp.Error!?codex_acp.Heard {
        const l = of(ptr);
        const end = util.nowMs() + wait_ms;
        while (true) {
            {
                l.mutex.lockUncancelable(l.io);
                defer l.mutex.unlock(l.io);
                if (l.queue.items.len > 0) {
                    const s = l.queue.items[0];
                    // The end stays, to be told again.
                    if (s.heard == .closed) return .closed;
                    const out: codex_acp.Heard = switch (s.heard) {
                        .closed => unreachable,
                        .request => |r| .{ .request = .{ .id = try clone(a, r.id), .method = try a.dupe(u8, r.method), .params = try clone(a, r.params) } },
                        .notification => |n| .{ .notification = .{ .method = try a.dupe(u8, n.method), .params = try clone(a, n.params) } },
                    };
                    _ = l.queue.orderedRemove(0);
                    s.arena.deinit();
                    l.gpa.destroy(s);
                    return out;
                }
                l.came.reset();
            }
            const left = end - util.nowMs();
            if (left <= 0) return null;
            l.came.waitTimeout(l.io, .{ .duration = .{ .raw = .fromMilliseconds(left), .clock = .awake } }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Timeout => return null,
            };
        }
    }

    fn respond(ptr: *anyopaque, id: json.Value, result: json.Value) void {
        of(ptr).rpc.?.respond(id, result);
    }

    fn respondError(ptr: *anyopaque, id: json.Value, code: i64, message: []const u8) void {
        of(ptr).rpc.?.respondError(id, code, message);
    }

    fn close(ptr: *anyopaque) void {
        const l = of(ptr);
        for (l.pending.items) |p| {
            p.deinit();
            l.gpa.destroy(p);
        }
        l.pending.clearRetainingCapacity();
        const rpc = l.rpc.?;
        var last = false;
        {
            l.mutex.lockUncancelable(l.io);
            defer l.mutex.unlock(l.io);
            l.closed = true;
            last = l.ended;
        }
        // `l` may be freed by the reading from here on.
        rpc.close();
        rpc.unref();
        if (last) l.destroy();
    }

    const vtable: codex_acp.Rpc.VTable = .{
        .request = request,
        .begin = begin,
        .poll = poll,
        .cancelRequest = cancelRequest,
        .next = next,
        .respond = respond,
        .respondError = respondError,
        .close = close,
    };
};

fn open(ctx: ?*anyopaque, a: Allocator, env: []const util.EnvVar, why: *Why) codex_acp.Error!?codex_acp.Rpc {
    const d: *Daemon = @ptrCast(@alignCast(ctx.?));
    if (!(try settings.read(a, d.io, d.cfg.state_dir)).codex_acp) return null;
    const vars = try a.alloc(proc.EnvVar, env.len);
    for (env, vars) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
    const l = try d.gpa.create(Link);
    l.* = .{ .gpa = d.gpa, .io = d.io };
    errdefer l.destroy();
    const handler: acp_rpc.Handler = .{ .ctx = l, .call = Link.hear };
    const stood: ?*AcpRpc = if (d.agents.stand) |s| (s.start(s.ctx, d.cfg.codex_acp_bin, "/", &.{}, vars, handler) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(a, "{t}", .{e}),
    }) else null;
    const rpc = stood orelse rpc: {
        if (!try machine.codexAcpFound(a, d.io, d.cfg.codex_acp_bin)) {
            l.destroy();
            return null;
        }
        break :rpc try AcpRpc.spawn(d.gpa, d.io, &d.tasks, a, NAME, d.cfg.codex_acp_bin, &.{}, "/", vars, handler, why);
    };
    l.rpc = rpc;
    return .{ .ptr = l, .vtable = &Link.vtable };
}
