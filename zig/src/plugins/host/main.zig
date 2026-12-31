// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-plugin-host: runs the hub parts of plugins of plugin API 2 (WebAssembly components of world
//! gasho:plugin/hub-plugin) beside gasho-hub, which starts it as a child process while an enabled plugin has one
//! (plugin-host/src/main.rs). The two say HubToPluginHost and PluginHostToHub to each other, one message per line of
//! JSON over the Unix socket this process has at fd 3. It ends, stopping its parts, when the socket closes or on
//! SIGTERM. Its log, and the parts', goes to stderr, one line each.
//!
//!   gasho-plugin-host --cache-dir <folder>    serve gasho-hub over fd 3
//!   gasho-plugin-host check <hub.wasm>       run a hub part once
//!   gasho-plugin-host --version

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const protocol = @import("../../proto/protocol.zig");
const api = @import("../wasm/api.zig");
const screens = @import("../wasm/screens.zig");
const values = @import("../wasm/values.zig");
const views = @import("../wasm/views.zig");
const parts_mod = @import("parts.zig");
const HubParts = parts_mod.HubParts;
const send = @import("send.zig");
const check = @import("check.zig");
const say = @import("say.zig").say;

pub const version = @import("embed").daemon_version;
/// A line longer than this is not read as a message.
const max_line = 32 << 20;
/// How long a call of plugin.request takes when it names no time, and the times it is kept in.
const default_call_ms = 15_000;
const usage = "gasho-plugin-host --cache-dir <folder> | check <hub.wasm> | --version\n";

fn out(fd: c_int, text: []const u8) void {
    var rest = text;
    while (rest.len > 0) {
        const n = std.c.write(fd, rest.ptr, rest.len);
        if (n <= 0) return;
        rest = rest[@intCast(n)..];
    }
}

pub fn main(init: std.process.Init.Minimal) u8 {
    const gpa = std.heap.c_allocator;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var it = init.args.iterate();
    _ = it.next();
    var args: std.ArrayList([]const u8) = .empty;
    while (it.next()) |x| args.append(a, x) catch return 1;
    const first = if (args.items.len > 0) args.items[0] else "";
    if (std.mem.eql(u8, first, "--version")) {
        out(1, version ++ "\n");
        return 0;
    }
    const is_check = std.mem.eql(u8, first, "check");
    if (!is_check and !(std.mem.eql(u8, first, "--cache-dir") and args.items.len == 2)) {
        out(2, usage);
        return 2;
    }
    if (!is_check) {
        checkFd3(a) catch |e| {
            if (e == error.OutOfMemory) say("out of memory", .{});
            return 1;
        };
    }
    // A write to a socket or a pipe that nobody reads is an error, not the end of the process.
    var ignore: std.posix.Sigaction = .{ .handler = .{ .handler = std.posix.SIG.IGN }, .mask = std.posix.sigemptyset(), .flags = 0 };
    std.posix.sigaction(.PIPE, &ignore, null);
    var threaded: Io.Threaded = .init(gpa, .{ .environ = init.environ });
    defer threaded.deinit();
    const io = threaded.io();
    if (is_check) return check.main(gpa, io, a, args.items[1..], init.environ);
    serve(gpa, io, args.items[1]) catch |e| {
        say("{t}", .{e});
        return 1;
    };
    return 0;
}

const started = "gasho-hub starts gasho-plugin-host with its Unix socket at fd 3";

extern fn strerror(n: c_int) [*:0]const u8;

fn notOpen(arena: Allocator, errno: anytype) Allocator.Error!void {
    const n: c_int = @intCast(errno);
    const why = try std.fmt.allocPrint(arena, "{s} (os error {d})", .{ strerror(n), n });
    say("fd 3 is not open ({s}): {s}", .{ why, started });
}

/// Fails, saying why, unless fd 3 is a Unix stream socket, as gasho-hub gives it: before anything is made or written
/// there.
fn checkFd3(arena: Allocator) error{ Failed, OutOfMemory }!void {
    var mode: u32 = 0;
    if (@import("builtin").os.tag == .linux) {
        var st: std.os.linux.Statx = undefined;
        const rc = std.os.linux.statx(3, "", std.os.linux.AT.EMPTY_PATH, .{ .MODE = true, .TYPE = true }, &st);
        if (std.os.linux.errno(rc) != .SUCCESS) {
            try notOpen(arena, @intFromEnum(std.os.linux.errno(rc)));
            return error.Failed;
        }
        mode = st.mode;
    } else {
        var st: std.c.Stat = undefined;
        if (std.c.fstat(3, &st) != 0) {
            try notOpen(arena, @intFromEnum(std.c.errno(-1)));
            return error.Failed;
        }
        mode = st.mode;
    }
    var addr: std.c.sockaddr.storage = std.mem.zeroes(std.c.sockaddr.storage);
    var len: std.c.socklen_t = @sizeOf(std.c.sockaddr.storage);
    var kind: c_int = 0;
    var kind_len: std.c.socklen_t = @sizeOf(c_int);
    const unix_stream = mode & std.c.S.IFMT == std.c.S.IFSOCK and
        std.c.getsockname(3, @ptrCast(&addr), &len) == 0 and addr.family == std.c.AF.UNIX and
        std.c.getsockopt(3, std.c.SOL.SOCKET, std.c.SO.TYPE, &kind, &kind_len) == 0 and kind == std.c.SOCK.STREAM;
    if (!unix_stream) {
        say("fd 3 is not a Unix socket: {s}", .{started});
        return error.Failed;
    }
}

/// The lines to gasho-hub, written by one task so that nothing waits for it to read.
const Writer = struct {
    gpa: Allocator,
    io: Io,
    mutex: Io.Mutex = .init,
    more: Io.Condition = .init,
    lines: std.ArrayList([]u8) = .empty,
    closing: bool = false,
    done: Io.Event = .unset,

    fn send(ctx: *anyopaque, m: protocol.PluginHostToHub) void {
        const w: *Writer = @ptrCast(@alignCast(ctx));
        var arena: std.heap.ArenaAllocator = .init(w.gpa);
        defer arena.deinit();
        const got = @import("send.zig").lineOf(arena.allocator(), m) catch return say("out of memory: a message is not sent", .{});
        if (got.said) |s| say("{s}", .{s});
        const line = got.line orelse return;
        const owned = w.gpa.dupe(u8, line) catch return;
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        w.lines.append(w.gpa, owned) catch return w.gpa.free(owned);
        w.more.signal(w.io);
    }

    fn run(w: *Writer) Io.Cancelable!void {
        defer w.done.set(w.io);
        const socket: Io.File = .{ .handle = 3, .flags = .{ .nonblocking = false } };
        while (true) {
            var batch: std.ArrayList([]u8) = .empty;
            {
                try w.mutex.lock(w.io);
                defer w.mutex.unlock(w.io);
                while (w.lines.items.len == 0 and !w.closing) try w.more.wait(w.io, &w.mutex);
                batch = w.lines;
                w.lines = .empty;
                if (batch.items.len == 0) return;
            }
            defer {
                for (batch.items) |l| w.gpa.free(l);
                batch.deinit(w.gpa);
            }
            for (batch.items) |l| socket.writeStreamingAll(w.io, l) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                return;
            };
        }
    }

    fn close(w: *Writer) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        w.closing = true;
        w.more.signal(w.io);
    }

    fn deinit(w: *Writer) void {
        for (w.lines.items) |l| w.gpa.free(l);
        w.lines.deinit(w.gpa);
    }
};

var term_pipe: [2]c_int = .{ -1, -1 };

fn onTerm(_: std.c.SIG) callconv(.c) void {
    _ = std.c.write(term_pipe[1], "x", 1);
}

/// Serves gasho-hub over the socket at fd 3 until it closes (or SIGTERM).
fn serve(gpa: Allocator, io: Io, cache_dir: []const u8) !void {
    if (std.c.pipe(&term_pipe) != 0) return error.Unexpected;
    for (term_pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    _ = std.c.fcntl(3, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    var action: std.posix.Sigaction = .{ .handler = .{ .handler = onTerm }, .mask = std.posix.sigemptyset(), .flags = std.posix.SA.RESTART };
    std.posix.sigaction(.TERM, &action, null);

    var writer: Writer = .{ .gpa = gpa, .io = io };
    defer writer.deinit();
    var writing = try io.concurrent(Writer.run, .{&writer});
    defer writing.cancel(io) catch {};
    const sender: parts_mod.Sender = .{ .ctx = &writer, .send = Writer.send };
    Writer.send(&writer, .{ .hello = .{ .api = api.version, .version = version } });
    const parts = try HubParts.create(gpa, io, cache_dir, sender);
    var server: Server = .{ .parts = parts };
    {
        defer {
            server.group.cancel(io);
            parts.destroy();
        }
        try server.read(gpa);
        parts.stopAll();
    }
    writer.close();
    writer.done.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(2), .clock = .awake } }) catch {};
}

const Server = struct {
    parts: *HubParts,
    /// The tasks that answer the requests.
    group: Io.Group = .init,

    /// Reads the lines until the socket closes or SIGTERM.
    fn read(s: *Server, gpa: Allocator) !void {
        var line: std.ArrayList(u8) = .empty;
        defer line.deinit(gpa);
        var fds = [2]std.c.pollfd{
            .{ .fd = 3, .events = std.c.POLL.IN, .revents = 0 },
            .{ .fd = term_pipe[0], .events = std.c.POLL.IN, .revents = 0 },
        };
        const buf = try gpa.alloc(u8, 64 << 10);
        defer gpa.free(buf);
        while (true) {
            if (std.c.poll(&fds, fds.len, -1) < 0) continue;
            if (fds[1].revents != 0) return;
            if (fds[0].revents == 0) continue;
            const n = std.c.read(3, buf.ptr, buf.len);
            if (n <= 0) return;
            var rest: []const u8 = buf[0..@intCast(n)];
            while (std.mem.indexOfScalar(u8, rest, '\n')) |at| {
                try line.appendSlice(gpa, rest[0..at]);
                rest = rest[at + 1 ..];
                if (line.items.len + 1 > max_line) return tooLong();
                s.onLine(gpa, line.items);
                line.clearRetainingCapacity();
            }
            try line.appendSlice(gpa, rest);
            if (line.items.len > max_line) return tooLong();
        }
    }

    fn tooLong() void {
        say("a line longer than {d} bytes: the socket is closed", .{max_line});
    }

    fn onLine(s: *Server, gpa: Allocator, raw: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        var taken = false;
        defer if (!taken) arena.deinit();
        const a = arena.allocator();
        const text = @import("../../base/util.zig").utf8Lossy(a, raw) catch return;
        const trimmed = std.mem.trim(u8, text, " \t\r\n");
        if (trimmed.len == 0) return;
        var why: @import("../../base/why.zig").Why = .{};
        const m = protocol.parseWhy(protocol.HubToPluginHost, a, trimmed, &why) catch {
            say("a message that is not HubToPluginHost ({s})", .{why.text});
            return;
        };
        s.onMessage(&arena, m, &taken) catch |e| say("a message was not taken: {t}", .{e});
    }

    /// `taken`: the arena of the message is now someone else's.
    fn onMessage(s: *Server, arena: *std.heap.ArenaAllocator, m: protocol.HubToPluginHost, taken: *bool) !void {
        const parts = s.parts;
        const io = parts.io;
        const a = arena.allocator();
        switch (m) {
            .@"plugin.start" => |x| try parts.start(.{
                .plugin = x.plugin,
                .version = x.version,
                .api = x.api,
                .sha256 = x.sha256,
                .path = x.path,
                .data_dir = x.data_dir,
                .settings = .{ .object = x.settings },
                .shared = .{ .object = x.shared },
                .permissions = x.permissions orelse &.{},
            }),
            .@"plugin.stop" => |x| parts.stop(x.plugin),
            .@"plugin.settings" => |x| try parts.settings(x.plugin, .{ .object = x.settings }),
            .@"plugin.shared" => |x| try parts.shared(x.plugin, x.key, x.value),
            .daemons => |x| {
                taken.* = true;
                const changed = parts.world.update(io, arena.*, x.machines, x.sessions, x.worktrees);
                if (changed.machines) parts.changedAll("machines");
                if (changed.sessions) parts.changedAll("sessions");
                if (changed.worktrees) parts.changedAll("worktrees");
            },
            .@"plugin.request" => |x| {
                const context: values.CallContext = .{
                    .kind = if (x.write == true) "write" else "read",
                    .caller = callerOf(a, x.caller),
                    .machine = x.machine,
                    .session = try parts.world.session(io, a, x.machine, x.session_id),
                };
                const ms: u64 = @intCast(std.math.clamp(if (x.timeout_ms <= 0) default_call_ms else x.timeout_ms, 1000, 120_000));
                // Issued here: in the order the messages came.
                const request = parts.request(a, x.plugin, x.method, x.params, context, ms);
                taken.* = true;
                s.group.concurrent(io, respond, .{ parts, arena.*, x.request_id, request }) catch |e| {
                    taken.* = false;
                    return e;
                };
            },
            .@"plugin.view.render" => |x| {
                // Now, and not in the task: a plugin.view.close that comes next holds for this one.
                const asked = try parts.asked.ask(x.plugin, x.instance);
                taken.* = true;
                s.group.concurrent(io, render, .{ parts, arena.*, x.request_id, x.machine, x.view, asked }) catch |e| {
                    taken.* = false;
                    asked.deinit(parts.gpa);
                    return e;
                };
            },
            .@"plugin.view.contributions" => |x| {
                taken.* = true;
                s.group.concurrent(io, contribute, .{ parts, arena.*, x.request_id, x.plugin, x.place, x.machine, x.session_id, x.worktree, x.app }) catch |e| {
                    taken.* = false;
                    return e;
                };
            },
            .@"plugin.view.event" => |x| {
                const event = try protocol.toJson(a, x.event);
                taken.* = true;
                s.group.concurrent(io, onEvent, .{ parts, arena.*, x.request_id, x.plugin, x.instance, x.place, event }) catch |e| {
                    taken.* = false;
                    return e;
                };
            },
            .@"plugin.view.close" => |x| parts.close(x.plugin, x.instance),
            .@"daemons.result" => |x| parts.daemonsResult(x.request_id, x.result, x.@"error"),
            .@"plugin.shared.result" => |x| parts.setResult(x.request_id, x.@"error"),
            .@"plugin.setting.result" => |x| parts.setResult(x.request_id, x.@"error"),
            else => {},
        }
    }
};

fn callerOf(arena: Allocator, caller: anytype) []const u8 {
    const v = protocol.toJson(arena, caller) catch return "app";
    return json.Value.asString(v) orelse "app";
}

fn respond(parts: *HubParts, arena_: std.heap.ArenaAllocator, request_id: []const u8, request: HubParts.Request) Io.Cancelable!void {
    var arena = arena_;
    defer arena.deinit();
    const a = arena.allocator();
    switch (try parts.finishRequest(a, request)) {
        .ok => |result| parts.send(.{ .@"plugin.response" = .{ .request_id = request_id, .result = result } }),
        .fail => |f| parts.send(.{ .@"plugin.response" = .{ .request_id = request_id, .@"error" = f.visible() } }),
    }
}

fn appOf(arena: Allocator, app: protocol.PluginAppInfo) !values.AppInfo {
    var kept: std.ArrayList([2][]const u8) = .empty;
    if (app.kept) |k| for (k.keys(), k.values()) |name, value| try kept.append(arena, .{ name, value });
    return .{
        .kind = app.kind,
        .revision = std.math.cast(u32, app.revision) orelse 1,
        .narrow = app.narrow,
        .settings = try json.stringifyAlloc(arena, json.Value{ .object = app.settings }),
        .utc_offset = std.math.cast(i32, app.utc_offset orelse 0) orelse 0,
        .hidden = app.visible == false,
        .kept = kept.items,
    };
}

/// A view's context, from plugin.view.render's: its session and worktree found in what gasho-hub told.
fn viewOf(parts: *HubParts, arena: Allocator, machine: ?[]const u8, v: protocol.PluginViewContext) !values.ViewContext {
    var params: std.ArrayList([2][]const u8) = .empty;
    if (v.params) |p| for (p.keys(), p.values()) |name, value| try params.append(arena, .{ name, value });
    std.mem.sort([2][]const u8, params.items, {}, struct {
        fn less(_: void, x: [2][]const u8, y: [2][]const u8) bool {
            return std.mem.lessThan(u8, x[0], y[0]);
        }
    }.less);
    var attachment: ?values.Attachment = null;
    if (v.attachment) |x| {
        const o = try protocol.toJson(arena, x);
        if (json.Value.asString(o.get("name"))) |name| if (json.Value.asString(o.get("url"))) |url| {
            attachment = .{ .name = name, .url = url, .media_type = json.Value.asString(o.get("mediaType")) };
        };
    }
    return .{
        .slot = v.slot,
        .id = v.id,
        .params = params.items,
        .session = try parts.world.session(parts.io, arena, machine, v.session_id),
        .worktree = try parts.world.worktree(parts.io, arena, machine, v.worktree),
        .selected_text = v.selected_text,
        .reply_text = v.reply_text,
        .text_before = v.text_before,
        .text_after = v.text_after,
        .file_path = v.file_path,
        .attachment = attachment,
        .drafts = v.drafts orelse &.{},
        .app = try appOf(arena, v.app),
    };
}

/// A tree, as the protocol has those of its revision.
fn treeMessage(arena: Allocator, request_id: []const u8, drawn: HubParts.Drawn) protocol.PluginHostToHub {
    const failed = struct {
        fn of(id: []const u8, e: []const u8) protocol.PluginHostToHub {
            return .{ .@"plugin.view.tree" = .{ .@"error" = e, .request_id = id } };
        }
    }.of;
    switch (drawn) {
        .fail => |e| return failed(request_id, e),
        .ok => |d| {
            const tree: protocol.PluginAnyTree = if (d.revision == 2)
                .{ .tree2 = protocol.fromJson(protocol.PluginTree2, arena, d.tree) catch |e| return failed(request_id, @errorName(e)) }
            else
                .{ .tree = protocol.fromJson(protocol.PluginTree, arena, d.tree) catch |e| return failed(request_id, @errorName(e)) };
            return .{ .@"plugin.view.tree" = .{ .request_id = request_id, .revision = d.revision, .tree = tree } };
        },
    }
}

fn render(
    parts: *HubParts,
    arena_: std.heap.ArenaAllocator,
    request_id: []const u8,
    machine: ?[]const u8,
    view: protocol.PluginViewContext,
    asked: screens.AskedView,
) Io.Cancelable!void {
    var arena = arena_;
    defer arena.deinit();
    defer asked.deinit(parts.gpa);
    const a = arena.allocator();
    const context = viewOf(parts, a, machine, view) catch return say("a view could not be drawn: out of memory", .{});
    parts.send(treeMessage(a, request_id, try parts.draw(a, asked, context)));
}

fn contribute(
    parts: *HubParts,
    arena_: std.heap.ArenaAllocator,
    request_id: []const u8,
    plugin: []const u8,
    place: []const u8,
    machine: ?[]const u8,
    session_id: ?[]const u8,
    worktree: ?[]const u8,
    app: protocol.PluginAppInfo,
) Io.Cancelable!void {
    var arena = arena_;
    defer arena.deinit();
    const a = arena.allocator();
    const session = parts.world.session(parts.io, a, machine, session_id) catch return;
    const tree = parts.world.worktree(parts.io, a, machine, worktree) catch return;
    const info = appOf(a, app) catch return;
    parts.send(treeMessage(a, request_id, try parts.contributions(a, plugin, place, session, tree, info)));
}

fn onEvent(
    parts: *HubParts,
    arena_: std.heap.ArenaAllocator,
    request_id: []const u8,
    plugin: []const u8,
    instance: ?[]const u8,
    place: ?[]const u8,
    event: json.Value,
) Io.Cancelable!void {
    var arena = arena_;
    defer arena.deinit();
    const a = arena.allocator();
    switch (try parts.event(a, plugin, instance, place, event)) {
        .ok => |screen| parts.send(.{ .@"plugin.view.result" = .{ .request_id = request_id, .screen = screen } }),
        .fail => |e| parts.send(.{ .@"plugin.view.result" = .{ .request_id = request_id, .@"error" = e } }),
    }
}
