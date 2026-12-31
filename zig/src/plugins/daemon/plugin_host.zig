// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! One process of a plugin's daemon part (plugins.ts's HostProcess): `node --max-old-space-size=512 daemon.js`, started
//! with a socket as fd 3, over which it talks in gasho-protocol's ToHost and FromHost, one JSON a line. Its stdout and
//! stderr go to the log, each complete line with the plugin's id. Requires plugin SDK 1.32 or later.
//!
//! A HostProcess is counted: who keeps the pointer `acquire`s it and `release`s it; the last release ends a process
//! that still runs and frees it, on a task of `Deps.reaper`.

const std = @import("std");
const Io = std.Io;
const File = std.Io.File;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const proc = @import("../../base/proc.zig");
const why_zig = @import("../../base/why.zig");
const util = @import("../../base/util.zig");
const logs = @import("../../base/log.zig");
const clone = @import("../../base/clone.zig").clone;
const p = @import("../../proto/protocol.zig");
const github = @import("../../repo/github.zig");
const plugin_runs = @import("plugin_runs.zig");

const Why = why_zig.Why;

/// The time a process has to load the plugin and answer "ready".
const ready_within: Io.Duration = .fromSeconds(10);
/// The time a process has to run the plugin's stop before SIGTERM, and then before SIGKILL.
pub const stop_time: Io.Duration = .fromSeconds(5);
/// The time a process has to answer the calls it took before it is stopped for a new version.
pub const drain_time: Io.Duration = .fromSeconds(130);
const max_old_space = "--max-old-space-size=512";

pub const not_running = "このプラグインは、この working server では動いていません。";
pub const no_answer = "working server から応答がありません。";
pub const stopped = "プラグインの処理が途中で止まりました。";
const read_only = "GitHub を変える操作（ctx.github.write）は、gasho-plugin.json の kind が write のメソッドの中でだけできます。";
const no_node = "Node.js（node）が見つかりません。gasho-daemon の PATH から node を起動できるようにしてください。";
const old_sdk = "このプラグインの daemon.js は古い SDK でビルドされています。SDK 1.32 以降でビルドし直してください。";

/// What a call got: the data (none is `undefined`), or why not. `user`: the text is for the person.
pub const Answer = union(enum) {
    ok: ?json.Value,
    err: struct { @"error": []const u8, user: bool },

    fn user(text: []const u8) Answer {
        return .{ .err = .{ .@"error" = text, .user = true } };
    }
};

/// What a process tells on its own.
pub const HostEvent = union(enum) {
    event: struct { topic: []const u8, data: json.Value, retain: bool },
    /// Its exit code; none when a signal ended it.
    exit: ?i32,
};

/// Where the events and the end of a process go, on a task of the process. What is given is borrowed for the call.
pub const Events = struct {
    ctx: *anyopaque,
    on: *const fn (ctx: *anyopaque, process: *HostProcess, event: HostEvent) void,
};

/// What `init` tells the daemon part.
pub const Init = struct {
    machine: p.MachineWire,
    settings: json.Object,
    local: p.LocalWire,
};

pub const Deps = struct {
    gpa: Allocator,
    io: Io,
    github: *github.Proxy,
    run_of: plugin_runs.RunOf,
    events: Events,
    /// Where processes nobody keeps any more are ended and freed. Await it before what `events` reaches is gone.
    reaper: *Io.Group,
};

/// `node` as execvp finds it: a file with exec bits.
fn findNode(arena: Allocator, io: Io) Allocator.Error!?[]const u8 {
    const path = util.getenv("PATH") orelse return null;
    var it = std.mem.splitScalar(u8, path, ':');
    while (it.next()) |dir| {
        const file = if (dir.len == 0) "node" else try std.fs.path.join(arena, &.{ dir, "node" });
        const st = Io.Dir.cwd().statFile(io, file, .{}) catch continue;
        if (st.kind == .file and st.permissions.toMode() & 0o111 != 0) return file;
    }
    return null;
}

const Pending = struct {
    arena: std.heap.ArenaAllocator,
    write: bool,
    done: Io.Event = .unset,
    answer: Answer = Answer.user(stopped),
};

const Spawned = struct { pid: proc.Pid, socket: File, stdout: File, stderr: File };

/// fork and exec `argv` with `socket` as fd 3, stdout and stderr piped, stdin /dev/null. std.process.spawn hands a
/// child no other descriptor. Only async-signal-safe calls in the child. On failure, the errno.
fn spawnWithSocket(exe: [*:0]const u8, argv: [*:null]const ?[*:0]const u8, env: [*:null]const ?[*:0]const u8) error{Failed}!Spawned {
    const c = std.c;
    const Pair = [2]c.fd_t;
    const cloexec = struct {
        fn set(fds: Pair) void {
            for (fds) |fd| _ = c.fcntl(fd, c.F.SETFD, @as(c_int, c.FD_CLOEXEC));
        }
    };
    var sock: Pair = undefined;
    var out: Pair = undefined;
    var errs: Pair = undefined;
    var failed: Pair = undefined;
    if (c.socketpair(c.AF.UNIX, c.SOCK.STREAM, 0, &sock) != 0) return error.Failed;
    cloexec.set(sock);
    errdefer for (sock) |fd| {
        _ = c.close(fd);
    };
    if (c.pipe(&out) != 0) return error.Failed;
    cloexec.set(out);
    errdefer for (out) |fd| {
        _ = c.close(fd);
    };
    if (c.pipe(&errs) != 0) return error.Failed;
    cloexec.set(errs);
    errdefer for (errs) |fd| {
        _ = c.close(fd);
    };
    if (c.pipe(&failed) != 0) return error.Failed;
    defer _ = c.close(failed[0]);
    // Out of the way of the descriptors the child sets.
    const report = c.fcntl(failed[1], c.F.DUPFD_CLOEXEC, @as(c_int, 10));
    _ = c.close(failed[1]);
    cloexec.set(.{ failed[0], failed[0] });
    if (report < 0) return error.Failed;
    const null_fd = c.open("/dev/null", .{ .ACCMODE = .RDWR, .CLOEXEC = true });
    if (null_fd < 0) {
        _ = c.close(report);
        return error.Failed;
    }
    defer _ = c.close(null_fd);

    const pid = c.fork();
    if (pid < 0) {
        _ = c.close(report);
        return error.Failed;
    }
    if (pid == 0) {
        child: {
            // 0 to 2 first: the socket may be at fd 3.
            if (c.dup2(null_fd, 0) < 0 or c.dup2(out[1], 1) < 0 or c.dup2(errs[1], 2) < 0) break :child;
            if (sock[1] == 3) {
                if (c.fcntl(3, c.F.SETFD, @as(c_int, 0)) < 0) break :child;
            } else if (c.dup2(sock[1], 3) < 0) break :child;
            _ = c.execve(exe, argv, env);
        }
        var errno: c_int = c._errno().*;
        _ = c.write(report, std.mem.asBytes(&errno), @sizeOf(c_int));
        c._exit(127);
    }
    _ = c.close(report);
    var errno: c_int = 0;
    while (true) {
        const n = c.read(failed[0], std.mem.asBytes(&errno), @sizeOf(c_int));
        if (n < 0 and c.errno(n) == .INTR) continue;
        if (n != @sizeOf(c_int)) break;
        var status: c_int = 0;
        while (c.waitpid(pid, &status, 0) < 0 and c._errno().* == @backingInt(c.E.INTR)) {}
        c._errno().* = errno;
        return error.Failed;
    }
    _ = c.close(sock[1]);
    _ = c.close(out[1]);
    _ = c.close(errs[1]);
    const file = struct {
        fn of(fd: c.fd_t) File {
            return .{ .handle = fd, .flags = .{ .nonblocking = false } };
        }
    };
    return .{ .pid = pid, .socket = file.of(sock[0]), .stdout = file.of(out[0]), .stderr = file.of(errs[0]) };
}

extern "c" fn strerror(errnum: c_int) [*:0]u8;

pub const HostProcess = struct {
    deps: Deps,
    arena: std.heap.ArenaAllocator,
    hash: []const u8,
    refs: std.atomic.Value(u32) = .init(1),
    child: proc.Child,
    socket: File,
    stdout: File,
    stderr: File,
    prefix: []const u8,

    /// Over all below, up to `runs`.
    mutex: Io.Mutex = .init,
    calls: std.AutoHashMapUnmanaged(i64, *Pending) = .empty,
    next_id: i64 = 1,
    /// Set once it has ended: its exit code, none when a signal ended it.
    exit: ??i32 = null,
    heard: bool = false,
    /// Lines to write, in gpa.
    lines: std.ArrayList([]u8) = .empty,
    closing: bool = false,
    settled: bool = false,
    /// Why it did not start, once `settled`; none when it did.
    start_error: ?[]const u8 = null,

    runs: *plugin_runs.Runs = undefined,
    line_event: Io.Event = .unset,
    ready_event: Io.Event = .unset,
    exit_event: Io.Event = .unset,
    read_all: Io.Event = .unset,
    /// The writer, the reader and the wait for its end: awaited before it is freed.
    core: Io.Group = .init,
    /// The time to be ready, and gh: canceled.
    asks: Io.Group = .init,
    loggers: Io.Group = .init,
    logged: std.atomic.Value(u32) = .init(0),

    /// Starts `node daemon.js` for plugin `id` and tells it `init`. Its events and its end go to `deps.events`, never
    /// from within this call. Fails (`why`, in `arena`) when no process could be started (no Node.js).
    pub fn start(
        deps: Deps,
        arena: Allocator,
        id: []const u8,
        hash: []const u8,
        code_file: []const u8,
        init: Init,
        why: *Why,
    ) error{ Failed, OutOfMemory }!*HostProcess {
        const gpa = deps.gpa;
        const io = deps.io;
        const node = try findNode(arena, io) orelse return why.fail(arena, "{s}", .{no_node});
        const argv = try arena.allocSentinel(?[*:0]const u8, 3, null);
        argv[0] = try arena.dupeSentinel(u8, node, 0);
        argv[1] = max_old_space;
        argv[2] = try arena.dupeSentinel(u8, code_file, 0);
        var map = try proc.environMap(arena, &.{.{ .name = "GASHO_PLUGIN", .value = id }}, &.{}, false);
        const env = try map.createPosixBlock(arena, .{});

        const h = try gpa.create(HostProcess);
        errdefer gpa.destroy(h);
        var own: std.heap.ArenaAllocator = .init(gpa);
        errdefer own.deinit();
        const own_hash = try own.allocator().dupe(u8, hash);
        const prefix = try std.fmt.allocPrint(own.allocator(), "plugin {s}: ", .{id});

        const s = spawnWithSocket(argv[0].?, argv.ptr, env.slice.ptr) catch
            return why.fail(arena, "{s}: {s} (os error {d})", .{ node, std.mem.span(strerror(std.c._errno().*)), std.c._errno().* });
        h.* = .{
            .deps = deps,
            .arena = own,
            .hash = own_hash,
            .child = .{ .pid = s.pid, .group = false, .stdin = null, .stdout = null, .stderr = null },
            .socket = s.socket,
            .stdout = s.stdout,
            .stderr = s.stderr,
            .prefix = prefix,
        };
        errdefer {
            proc.killPid(s.pid, .KILL);
            proc.reapLater(s.pid);
            for ([_]File{ s.socket, s.stdout, s.stderr }) |f| f.close(io);
        }
        h.runs = try plugin_runs.Runs.create(gpa, io, id, deps.run_of, init.local.data_dir, .{ .ctx = h, .send = sendOfRuns });
        errdefer h.runs.destroy();
        errdefer {
            h.asks.cancel(io);
            h.loggers.cancel(io);
            h.core.cancel(io);
        }
        for ([_]File{ s.stdout, s.stderr }) |f| {
            h.loggers.concurrent(io, logLines, .{ h, f }) catch return why.fail(arena, "{s}: cannot start a task", .{node});
        }
        h.core.concurrent(io, writeLines, .{h}) catch return why.fail(arena, "{s}: cannot start a task", .{node});
        h.core.concurrent(io, readMessages, .{h}) catch return why.fail(arena, "{s}: cannot start a task", .{node});
        h.core.concurrent(io, waitEnd, .{h}) catch return why.fail(arena, "{s}: cannot start a task", .{node});
        h.asks.concurrent(io, readyTime, .{h}) catch return why.fail(arena, "{s}: cannot start a task", .{node});
        h.send(.{ .init = .{ .plugin = id, .machine = init.machine, .settings = init.settings, .local = init.local } });
        return h;
    }

    pub fn acquire(h: *HostProcess) *HostProcess {
        _ = h.refs.fetchAdd(1, .monotonic);
        return h;
    }

    pub fn release(h: *HostProcess) void {
        if (h.refs.fetchSub(1, .acq_rel) != 1) return;
        h.deps.reaper.concurrent(h.deps.io, destroy, .{h}) catch destroy(h);
    }

    fn destroy(h: *HostProcess) void {
        const io = h.deps.io;
        const gpa = h.deps.gpa;
        const previous = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(previous);
        if (h.alive()) h.child.signal(.KILL);
        h.exit_event.waitUncancelable(io);
        {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            h.closing = true;
        }
        h.line_event.set(io);
        // What it started may still hold the other end of the socket.
        _ = std.c.shutdown(h.socket.handle, std.c.SHUT.RDWR);
        h.core.await(io) catch {};
        h.asks.cancel(io);
        // The last of its output, unless what it started holds it open.
        var tries: usize = 0;
        while (h.logged.load(.seq_cst) < 2 and tries < 20) : (tries += 1) io.sleep(.fromMilliseconds(10), .awake) catch break;
        h.loggers.cancel(io);
        h.runs.destroy();
        for ([_]File{ h.socket, h.stdout, h.stderr }) |f| f.close(io);
        for (h.lines.items) |l| gpa.free(l);
        h.lines.deinit(gpa);
        h.calls.deinit(gpa);
        h.arena.deinit();
        gpa.destroy(h);
    }

    /// Whether it started, once that is known (the first of: ready, failed, ended, timed out).
    fn settle(h: *HostProcess, failure: ?[]const u8) void {
        const io = h.deps.io;
        {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            if (h.settled) return;
            h.settled = true;
            if (failure) |f| h.start_error = h.arena.allocator().dupe(u8, f) catch stopped;
        }
        h.ready_event.set(io);
    }

    /// Waits until the plugin is loaded and its `start` has run; why not, when it failed (valid while it is kept).
    pub fn ready(h: *HostProcess) Io.Cancelable!?[]const u8 {
        try h.ready_event.wait(h.deps.io);
        return h.start_error;
    }

    pub fn alive(h: *HostProcess) bool {
        h.mutex.lockUncancelable(h.deps.io);
        defer h.mutex.unlock(h.deps.io);
        return h.exit == null;
    }

    /// The calls it is answering.
    pub fn busy(h: *HostProcess) usize {
        h.mutex.lockUncancelable(h.deps.io);
        defer h.mutex.unlock(h.deps.io);
        return h.calls.count();
    }

    /// Queues a line to write. Nothing once it has ended.
    fn sendValue(h: *HostProcess, v: json.Value) void {
        const gpa = h.deps.gpa;
        const text = json.stringifyAlloc(gpa, v) catch return;
        defer gpa.free(text);
        const line = std.mem.concat(gpa, u8, &.{ text, "\n" }) catch return;
        {
            h.mutex.lockUncancelable(h.deps.io);
            defer h.mutex.unlock(h.deps.io);
            if (h.exit != null) return gpa.free(line);
            h.lines.append(gpa, line) catch return gpa.free(line);
        }
        h.line_event.set(h.deps.io);
    }

    fn send(h: *HostProcess, m: p.ToHost) void {
        var arena: std.heap.ArenaAllocator = .init(h.deps.gpa);
        defer arena.deinit();
        h.sendValue(m.toJson(arena.allocator()) catch return);
    }

    fn sendOfRuns(ctx: *anyopaque, m: p.ToHost) void {
        const h: *HostProcess = @ptrCast(@alignCast(ctx));
        h.send(m);
    }

    pub fn settings(h: *HostProcess, new: json.Object) void {
        h.send(.{ .settings = .{ .settings = new } });
    }

    pub fn folders(h: *HostProcess, list: []const []const u8) void {
        h.send(.{ .folders = .{ .folders = list } });
    }

    /// Writes what is sent, in order.
    fn writeLines(h: *HostProcess) Io.Cancelable!void {
        const io = h.deps.io;
        const gpa = h.deps.gpa;
        while (true) {
            try h.line_event.wait(io);
            h.line_event.reset();
            var lines: std.ArrayList([]u8) = .empty;
            var closing: bool = undefined;
            {
                h.mutex.lockUncancelable(io);
                defer h.mutex.unlock(io);
                lines = h.lines;
                h.lines = .empty;
                closing = h.closing;
            }
            var broken = false;
            for (lines.items) |line| {
                if (!broken) h.socket.writeStreamingAll(io, line) catch {
                    broken = true;
                };
                gpa.free(line);
            }
            lines.deinit(gpa);
            if (closing or broken) return;
        }
    }

    /// Reads its messages: one per line, ended by "\n" only.
    fn readMessages(h: *HostProcess) Io.Cancelable!void {
        const io = h.deps.io;
        const gpa = h.deps.gpa;
        defer h.read_all.set(io);
        var head: std.ArrayList(u8) = .empty;
        defer head.deinit(gpa);
        var chunk: [64 * 1024]u8 = undefined;
        while (true) {
            const n = h.socket.readStreaming(io, &.{&chunk}) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            if (n == 0) return;
            var from: usize = 0;
            while (std.mem.findScalarPos(u8, chunk[0..n], from, '\n')) |i| {
                head.appendSlice(gpa, chunk[from..i]) catch return;
                h.receive(head.items);
                head.clearRetainingCapacity();
                from = i + 1;
            }
            head.appendSlice(gpa, chunk[from..n]) catch return;
        }
    }

    /// One line from the process.
    fn receive(h: *HostProcess, line: []const u8) void {
        const io = h.deps.io;
        {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            h.heard = true;
        }
        var arena: std.heap.ArenaAllocator = .init(h.deps.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const m = fromHost(a, line) orelse return;
        switch (m) {
            .ready => h.settle(null),
            .failed => |f| h.settle(f.@"error"),
            .result => |r| {
                h.mutex.lockUncancelable(io);
                defer h.mutex.unlock(io);
                const call_ = (h.calls.fetchRemove(r.id) orelse return).value;
                const pa = call_.arena.allocator();
                call_.answer = if (r.ok)
                    // `null` stays apart from `undefined` (none).
                    .{ .ok = clone(pa, r.data) catch null }
                else
                    .{ .err = .{ .@"error" = pa.dupe(u8, r.@"error" orelse "") catch "", .user = r.user == true } };
                call_.done.set(io);
            },
            .github => |g| {
                // The task frees it.
                var own: std.heap.ArenaAllocator = .init(h.deps.gpa);
                const ask = clone(own.allocator(), github.Ask{
                    .args = g.args,
                    .repo = g.repo,
                    .max_age_seconds = g.max_age_seconds,
                    .timeout_ms = g.timeout_ms,
                    .max_buffer = g.max_buffer,
                }) catch return own.deinit();
                h.asks.concurrent(io, gh, .{ h, own, ask, g.call, g.write, g.id }) catch own.deinit();
            },
            .event => |e| {
                if (e.topic.len != 0 and util.jsLen(e.topic) <= 100) {
                    h.deps.events.on(h.deps.events.ctx, h, .{ .event = .{ .topic = e.topic, .data = e.data, .retain = e.retain } });
                }
            },
            .run => |r| h.runs.start(.{
                .id = r.id,
                .session_id = r.session_id,
                .args = r.args,
                .cwd = r.cwd,
                .stdin = r.stdin,
                .timeout_ms = r.timeout_ms,
            }),
            .@"run.input" => |r| h.runs.input(r.id, r.data, r.end == true),
            .@"run.stop" => |r| h.runs.stop(r.id),
            .unrecognized => {},
        }
    }

    /// Runs what the daemon part asked gh for; a write only in a call of a write method, so that the operations log
    /// has it.
    fn gh(h: *HostProcess, own: std.heap.ArenaAllocator, ask: github.Ask, call_id: ?i64, write: bool, id: i64) Io.Cancelable!void {
        const io = h.deps.io;
        var arena = own;
        defer arena.deinit();
        const allowed = blk: {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            const c = call_id orelse break :blk false;
            break :blk if (h.calls.get(c)) |pending| pending.write else false;
        };
        if (write and !allowed) {
            return h.send(.{ .@"github.result" = .{ .id = id, .ok = false, .@"error" = read_only, .stdout = "", .stderr = "", .user = true } });
        }
        const answer = h.ghAnswer(arena.allocator(), ask, write) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return,
        };
        switch (answer) {
            .ok => |o| h.send(.{ .@"github.result" = .{ .id = id, .ok = true, .stdout = o.stdout, .stderr = o.stderr } }),
            .err => |e| h.send(.{ .@"github.result" = .{
                .id = id,
                .ok = false,
                .code = if (e.code) |c| switch (c) {
                    .number => |n| .{ .variant0 = n },
                    .name => |s| .{ .variant1 = s },
                } else null,
                .@"error" = e.message,
                .killed = e.killed,
                .stdout = e.stdout,
                .stderr = e.stderr,
            } }),
        }
    }

    fn ghAnswer(h: *HostProcess, arena: Allocator, ask: github.Ask, write: bool) error{ OutOfMemory, Canceled }!github.Answer {
        const proxy = h.deps.github;
        if (write) return proxy.write(arena, ask);
        return proxy.take(arena, try proxy.read(ask));
    }

    /// Calls `method` (or the daemon part's onSessionStop, `hook`), answered within `timeout`; past it, the call is
    /// aborted. The answer is in `arena`.
    pub fn call(
        h: *HostProcess,
        arena: Allocator,
        method: []const u8,
        params: ?json.Value,
        session: ?p.SessionWire,
        call_settings: json.Object,
        timeout: Io.Duration,
        write: bool,
        hook: bool,
    ) error{ OutOfMemory, Canceled }!Answer {
        const io = h.deps.io;
        const gpa = h.deps.gpa;
        const pending = try gpa.create(Pending);
        pending.* = .{ .arena = .init(gpa), .write = write };
        defer {
            // Whoever took it out of `calls` has left it once the lock is free.
            h.mutex.lockUncancelable(io);
            h.mutex.unlock(io);
            pending.arena.deinit();
            gpa.destroy(pending);
        }
        const id = blk: {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            if (h.exit != null) return Answer.user(not_running);
            const id = h.next_id;
            try h.calls.put(gpa, id, pending);
            h.next_id += 1;
            break :blk id;
        };
        errdefer _ = h.forget(id);
        const m: p.ToHost = .{ .call = .{
            .hook = if (hook) "sessionStop" else null,
            .id = id,
            .method = method,
            .params = params orelse json.Value{ .null = {} },
            .session = session,
            .settings = call_settings,
        } };
        var v = try m.toJson(arena);
        // No params is `undefined` to the method, not `null`.
        if (params == null) _ = v.object.orderedRemove("params");
        h.sendValue(v);
        pending.done.waitTimeout(io, .{ .duration = .{ .raw = timeout, .clock = .awake } }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => {
                if (h.forget(id)) {
                    h.send(.{ .abort = .{ .id = id } });
                    return Answer.user(no_answer);
                }
                // It was being answered.
                pending.done.waitUncancelable(io);
            },
        };
        return clone(arena, pending.answer);
    }

    /// Takes a call out; false when it was answered already.
    fn forget(h: *HostProcess, id: i64) bool {
        h.mutex.lockUncancelable(h.deps.io);
        defer h.mutex.unlock(h.deps.io);
        return h.calls.remove(id);
    }

    fn waitEnd(h: *HostProcess) Io.Cancelable!void {
        const io = h.deps.io;
        const term: proc.Term = h.child.wait(io) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => .{ .unknown = 0 },
        };
        const code: ?i32 = if (proc.exitCode(term)) |c| c else null;
        // What it wrote before it ended is taken first.
        h.read_all.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(1), .clock = .awake } }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => {},
        };
        var heard: bool = undefined;
        {
            h.mutex.lockUncancelable(io);
            defer h.mutex.unlock(io);
            h.exit = code;
            heard = h.heard;
            var it = h.calls.valueIterator();
            while (it.next()) |c| {
                c.*.answer = Answer.user(stopped);
                c.*.done.set(io);
            }
            h.calls.clearRetainingCapacity();
        }
        var buf: [128]u8 = undefined;
        h.settle(if (code != null and code.? == 0 and !heard)
            old_sdk
        else if (code) |c|
            std.fmt.bufPrint(&buf, "起動できませんでした（終了コード {d}）。", .{c}) catch stopped
        else
            "起動できませんでした（終了コード null）。");
        h.exit_event.set(io);
        h.deps.events.on(h.deps.events.ctx, h, .{ .exit = code });
        // Nobody is left to stop the agents it ran.
        h.runs.stopAll();
    }

    fn readyTime(h: *HostProcess) Io.Cancelable!void {
        try h.deps.io.sleep(ready_within, .awake);
        h.settle("10秒たっても動き始めませんでした。");
    }

    fn exitedWithin(h: *HostProcess, d: Io.Duration) bool {
        h.exit_event.waitTimeout(h.deps.io, .{ .duration = .{ .raw = d, .clock = .awake } }) catch return false;
        return true;
    }

    /// Ends the process: `stop` first, then SIGTERM, then SIGKILL; and the agents it ran for sessions.
    pub fn stop(h: *HostProcess) void {
        h.end();
        h.runs.stopAll();
    }

    fn end(h: *HostProcess) void {
        if (!h.alive()) return;
        h.send(.stop);
        if (h.exitedWithin(stop_time)) return;
        if (h.alive()) proc.killPid(h.child.pid, .TERM);
        if (h.exitedWithin(stop_time)) return;
        if (h.alive()) proc.killPid(h.child.pid, .KILL);
        _ = h.exitedWithin(stop_time);
    }

    /// Ends the process once the calls it took are answered (or after drain_time).
    pub fn retire(h: *HostProcess) void {
        const io = h.deps.io;
        const from = Io.Clock.awake.now(io);
        while (h.busy() > 0 and from.untilNow(io, .awake).nanoseconds < drain_time.nanoseconds and h.alive()) {
            io.sleep(.fromMilliseconds(100), .awake) catch break;
        }
        h.stop();
    }

    /// Logs its stdout or stderr, each complete line that is not blank.
    fn logLines(h: *HostProcess, file: File) Io.Cancelable!void {
        const io = h.deps.io;
        const gpa = h.deps.gpa;
        defer _ = h.logged.fetchAdd(1, .seq_cst);
        var line: std.ArrayList(u8) = .empty;
        defer line.deinit(gpa);
        var chunk: [4096]u8 = undefined;
        while (true) {
            const n = file.readStreaming(io, &.{&chunk}) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                // A line that has not ended when the stream does is not logged (as plugins.ts).
                else => return,
            };
            var from: usize = 0;
            while (std.mem.findScalarPos(u8, chunk[0..n], from, '\n')) |i| {
                line.appendSlice(gpa, chunk[from..i]) catch return;
                h.logLine(line.items);
                line.clearRetainingCapacity();
                from = i + 1;
            }
            line.appendSlice(gpa, chunk[from..n]) catch return;
        }
    }

    fn logLine(h: *HostProcess, bytes: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(h.deps.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = proc.utf8Lossy(a, bytes) catch return;
        if (std.mem.trim(u8, text, " \t\r\n\x0b\x0c").len == 0) return;
        logs.line(std.mem.concat(a, u8, &.{ h.prefix, text }) catch return);
    }
};

/// The limits of a `github` ask: what a plugin gave ctx.github, unchecked (plugin-host does not check them).
const github_limits = [_][]const u8{ "maxAgeSeconds", "timeoutMs", "maxBuffer" };

/// One message of the process, in `arena`. A limit of a `github` ask that the protocol's Int does not read is read as
/// github.ts's clamp takes it, rather than the ask dropped (its call would wait for an answer until aborted): a number
/// past the range of i64 as the nearest end of it (the limit's bound), anything else that is no number as not given.
pub fn fromHost(arena: Allocator, line: []const u8) ?p.FromHost {
    var v = json.parse(arena, line) catch return null;
    if (p.FromHost.parse(arena, v)) |m| return m else |_| {}
    if (v != .object) return null;
    if (!std.mem.eql(u8, json.Value.asString(v.get("t")) orelse return null, "github")) return null;
    for (github_limits) |key| {
        const f = v.object.get(key) orelse continue;
        if (f == .null) continue;
        if (github.askLimit(f)) |n| {
            v.object.put(arena, key, .{ .int = n }) catch return null;
        } else _ = v.object.orderedRemove(key);
    }
    return p.FromHost.parse(arena, v) catch null;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const fs = @import("../../base/fs.zig");

/// What the tests of this file and of plugins.zig share.
pub const support = struct {
    pub const v1_32 = "daemon-sdk-1.32.0.mjs";
    pub const v1_31 = "daemon-sdk-1.31.0.mjs";
    pub const on_session_stop = "\tasync onSessionStop(ctx) {\n\t\treturn {\n\t\t\ttitle: `done ${ctx.session.sessionId}`,\n\t\t\tbody: ctx.session.cwd\n\t\t};\n\t},\n";
    pub const stop_hook = "\tasync stop() {\n\t\tfs.writeFileSync(path.join(dataDir$1, \"stopped\"), String(process.pid));\n\t},\n";

    /// The daemon.js of the probe plugin, built with a plugin SDK (daemon/tests/fixtures/probe).
    pub fn fixture(arena: Allocator, name: []const u8) ![]const u8 {
        const io = testing.io;
        var up: []const u8 = "";
        for (0..6) |_| {
            const file = try std.fmt.allocPrint(arena, "{s}daemon/tests/fixtures/probe/{s}", .{ up, name });
            if (fs.exists(io, file)) return fs.readFile(arena, io, file);
            up = try std.fmt.allocPrint(arena, "../{s}", .{up});
        }
        return error.FileNotFound;
    }

    /// `text` with `from`, which it has exactly once, made `to`.
    pub fn replaced(arena: Allocator, text: []const u8, from: []const u8, to: []const u8) ![]const u8 {
        if (std.mem.count(u8, text, from) != 1) return error.NotOnce;
        return std.mem.replaceOwned(u8, arena, text, from, to);
    }

    pub fn haveNode() bool {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        return (findNode(arena.allocator(), testing.io) catch null) != null;
    }

    /// A gh that says its arguments, or fails when the first is "fail". Returns its path.
    pub fn fakeGh(arena: Allocator, dir: []const u8) ![]const u8 {
        const file = try std.fs.path.join(arena, &.{ dir, "gh" });
        try util.writeProgram(testing.io, file, "#!/bin/sh\nif [ \"$1\" = fail ]; then echo bad >&2; exit 4; fi\nprintf '%s ' \"$@\"\n");
        return file;
    }

    pub const no_runs: plugin_runs.RunOf = .{ .ctx = undefined, .get = noRun };

    fn noRun(_: *anyopaque, arena: Allocator, _: Io, _: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!plugin_runs.RunSpec {
        return why.fail(arena, "このセッションは見つかりません。", .{});
    }

    pub fn until(ctx: anytype, comptime done: fn (@TypeOf(ctx)) bool) !void {
        for (0..200) |_| {
            if (done(ctx)) return;
            try testing.io.sleep(.fromMilliseconds(50), .awake);
        }
        return error.TimedOut;
    }
};

/// A started probe with its events.
const Probe = struct {
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,
    dir: []const u8 = "",
    gh: github.GhRunner = undefined,
    proxy: github.Proxy = undefined,
    reaper: Io.Group = .init,
    mutex: Io.Mutex = .init,
    events: std.ArrayList(HostEvent) = .empty,
    host: ?*HostProcess = null,

    fn init(t: *Probe) !void {
        const io = testing.io;
        t.* = .{ .tmp = try fs.TempDir.init(io, testing.allocator, "host"), .arena = .init(testing.allocator) };
        const a = t.arena.allocator();
        t.dir = std.mem.trimEnd(u8, try t.tmp.join(a, ""), "/");
        t.gh = .{ .bin = try support.fakeGh(a, t.dir) };
        t.proxy = .init(testing.allocator, io, t.gh.runner(), github.system_clock);
        try fs.makeDirs(io, try t.tmp.join(a, "data"), 0o700);
    }

    fn start(t: *Probe, code: []const u8, settings_text: []const u8) !*HostProcess {
        const io = testing.io;
        const a = t.arena.allocator();
        const file = try t.tmp.join(a, "daemon.mjs");
        try fs.write(io, file, code, .{});
        const folders = try a.dupe([]const u8, &.{"/f"});
        var why: Why = .{};
        t.host = try HostProcess.start(.{
            .gpa = testing.allocator,
            .io = io,
            .github = &t.proxy,
            .run_of = support.no_runs,
            .events = .{ .ctx = t, .on = on },
            .reaper = &t.reaper,
        }, a, "probe", "0000000000000001", file, .{
            .machine = .{ .id = "m", .name = "host" },
            .settings = (try json.parse(a, settings_text)).object,
            .local = .{ .folders = folders, .data_dir = try t.tmp.join(a, "data") },
        }, &why);
        return t.host.?;
    }

    fn deinit(t: *Probe) void {
        if (t.host) |h| {
            h.stop();
            h.release();
        }
        t.reaper.await(testing.io) catch {};
        t.proxy.deinit();
        t.arena.deinit();
        t.tmp.deinit();
    }

    fn on(ctx: *anyopaque, _: *HostProcess, e: HostEvent) void {
        const t: *Probe = @ptrCast(@alignCast(ctx));
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        const a = t.arena.allocator();
        const own = clone(a, e) catch return;
        t.events.append(a, own) catch return;
    }

    fn next(t: *Probe) !HostEvent {
        const io = testing.io;
        for (0..1000) |_| {
            {
                t.mutex.lockUncancelable(io);
                defer t.mutex.unlock(io);
                if (t.events.items.len > 0) return t.events.orderedRemove(0);
            }
            try io.sleep(.fromMilliseconds(10), .awake);
        }
        return error.NoEvent;
    }

    fn settingsOf(t: *Probe, text: []const u8) !json.Object {
        t.mutex.lockUncancelable(testing.io);
        defer t.mutex.unlock(testing.io);
        return (try json.parse(t.arena.allocator(), text)).object;
    }
};

const Calls = struct {
    host: *HostProcess,
    arena: Allocator,
    settings: json.Object,
    session: ?p.SessionWire = null,

    fn call(c: Calls, method: []const u8, params: ?[]const u8, write: bool) !Answer {
        const value: ?json.Value = if (params) |t| try json.parse(c.arena, t) else null;
        return c.host.call(c.arena, method, value, c.session, c.settings, .fromSeconds(10), write, false);
    }

    fn expectOk(c: Calls, method: []const u8, params: ?[]const u8, write: bool, want: []const u8) !void {
        switch (try c.call(method, params, write)) {
            .ok => |data| {
                const got = try json.stringifyAlloc(c.arena, data orelse return error.NoData);
                const wanted = try json.parse(c.arena, want);
                if (!json.Value.eql(data.?, wanted)) try testing.expectEqualStrings(want, got);
            },
            .err => |e| {
                std.debug.print("{s} failed: {s}\n", .{ method, e.@"error" });
                return error.CallFailed;
            },
        }
    }

    fn expectErr(c: Calls, method: []const u8, want: []const u8, user: bool) !void {
        switch (try c.call(method, null, false)) {
            .ok => return error.CallWorked,
            .err => |e| {
                try testing.expectEqualStrings(want, e.@"error");
                try testing.expectEqual(user, e.user);
            },
        }
    }
};

test "a daemon js of sdk 1 32 answers over fd 3" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const a = t.arena.allocator();
    const host = try t.start(try support.fixture(a, support.v1_32), "{\"a\":1}");
    try testing.expectEqual(@as(?[]const u8, null), try host.ready());
    switch (try t.next()) {
        .event => |e| {
            try testing.expectEqualStrings("started", e.topic);
            const want = try json.parse(a, "{\"settings\":{\"a\":1},\"folders\":[\"/f\"],\"machine\":{\"id\":\"m\",\"name\":\"host\"}}");
            try testing.expect(json.Value.eql(want, e.data));
            try testing.expect(!e.retain);
        },
        .exit => return error.Ended,
    }
    const c: Calls = .{ .host = host, .arena = a, .settings = try t.settingsOf("{\"a\":1}") };
    const plain = (try c.call("echo", null, false)).ok.?;
    try testing.expectEqualStrings("undefined", json.Value.asString(plain.get("params")).?);
    try testing.expectEqualStrings("probe", json.Value.asString(plain.get("plugin")).?);
    try testing.expect((try c.call("echo", "null", false)).ok.?.get("params").? == .null);
    {
        const r = try c.call("nothing", null, false);
        try testing.expect(r == .ok and r.ok == null);
        const n = try c.call("nul", null, false);
        try testing.expect(n == .ok and n.ok != null and n.ok.? == .null);
    }
    var with = c;
    with.settings = try t.settingsOf("{\"a\":2}");
    with.session = .{ .cwd = "/w", .managed = true, .repos = &.{}, .session_id = "s1" };
    switch (try with.call("echo", "{\"x\":[1]}", false)) {
        .ok => |data| {
            const d = data.?;
            try testing.expectEqualStrings("s1", json.Value.asString(d.get("session").?.get("sessionId")).?);
            try testing.expectEqualStrings("/w", json.Value.asString(d.get("session").?.get("cwd")).?);
            try testing.expect(json.Value.eql(try json.parse(a, "{\"a\":2}"), d.get("settings").?));
            try testing.expect(json.Value.eql(try json.parse(a, "{\"x\":[1]}"), d.get("params").?));
        },
        .err => return error.CallFailed,
    }
    host.folders(&.{"/g"});
    const moved = (try c.call("echo", null, false)).ok.?;
    try testing.expect(json.Value.eql(try json.parse(a, "[\"/g\"]"), moved.get("folders").?));
    try c.expectErr("fail", "not like this", true);
    try c.expectErr("crash", "boom", false);
    try c.expectErr("missing", "probe に missing という処理はありません。", true);

    // Past its time, the call is aborted.
    switch (try host.call(a, "wait", null, null, c.settings, .fromMilliseconds(300), false, false)) {
        .ok => return error.CallWorked,
        .err => |e| try testing.expectEqualStrings(no_answer, e.@"error"),
    }
    const aborted = try t.tmp.join(a, "data/aborted");
    try support.until(aborted, struct {
        fn f(file: []const u8) bool {
            return fs.exists(testing.io, file);
        }
    }.f);
    try testing.expectEqual(@as(usize, 0), host.busy());

    try c.expectOk("gh", "{\"args\":[\"pr\",\"list\"]}", false, "{\"ok\":{\"stdout\":\"pr list \",\"stderr\":\"\"}}");
    switch (try c.call("gh", "{\"args\":[\"fail\"]}", false)) {
        .ok => |data| {
            const e = data.?;
            try testing.expectEqual(@as(?i64, 4), json.Value.asInt(e.get("code")));
            try testing.expectEqual(@as(?bool, false), json.Value.asBool(e.get("killed")));
            try testing.expect(std.mem.endsWith(u8, json.Value.asString(e.get("error")).?, " fail (exit code 4)\nbad\n"));
        },
        .err => return error.CallFailed,
    }
    try c.expectOk("ghWrite", "{\"args\":[\"pr\",\"merge\"]}", true, "\"pr merge \"");
    try c.expectOk("ghWriteInRead", null, false, "\"" ++ read_only ++ "\"");
    try c.expectOk("emit", "{\"topic\":\"t\",\"data\":{\"n\":1},\"retain\":true}", false, "true");
    switch (try t.next()) {
        .event => |e| {
            try testing.expectEqualStrings("t", e.topic);
            try testing.expect(json.Value.eql(try json.parse(a, "{\"n\":1}"), e.data));
            try testing.expect(e.retain);
        },
        .exit => return error.Ended,
    }

    const started = Io.Clock.awake.now(io);
    host.stop();
    try testing.expect(started.untilNow(io, .awake).nanoseconds < stop_time.nanoseconds);
    try testing.expect(fs.exists(io, try t.tmp.join(a, "data/stopped")));
    try c.expectErr("echo", not_running, true);
}

test "a daemon js of an older sdk is a failure with its reason" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const host = try t.start(try support.fixture(t.arena.allocator(), support.v1_31), "{}");
    try testing.expectEqualStrings(old_sdk, (try host.ready()).?);
}

test "a start that fails tells why" {
    if (!support.haveNode()) return error.SkipZigTest;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const host = try t.start(try support.fixture(t.arena.allocator(), support.v1_32), "{\"failStart\":true}");
    try testing.expectEqualStrings("start failed", (try host.ready()).?);
}

test "the end of the process is told" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const a = t.arena.allocator();
    const host = try t.start(try support.fixture(a, support.v1_32), "{}");
    try testing.expectEqual(@as(?[]const u8, null), try host.ready());
    _ = try t.next();
    const c: Calls = .{ .host = host, .arena = a, .settings = .empty };
    var wait_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer wait_arena.deinit();
    var other = c;
    other.arena = wait_arena.allocator();
    var waiting = try io.concurrent(Calls.call, .{ other, "wait", null, false });
    while (host.busy() == 0) try io.sleep(.fromMilliseconds(5), .awake);
    try c.expectOk("exit", "3", false, "\"exiting\"");
    switch (try t.next()) {
        .exit => |code| try testing.expectEqual(@as(?i32, 3), code),
        .event => return error.NotExit,
    }
    const answer = try waiting.await(io);
    try testing.expectEqualStrings(stopped, answer.err.@"error");
}

test "an aborted call stops its command" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const a = t.arena.allocator();
    const from = "\t\twait: (_params, ctx) => new Promise((resolve) => {\n";
    const to = "\t\twait: async (_params, ctx) => {\n" ++
        "\t\t\tconst pid = path.join(dataDir$1, \"pid\");\n" ++
        "\t\t\ttry {\n" ++
        "\t\t\t\tawait ctx.exec(\"/bin/sh\", [\"-c\", `sleep 60 & echo $! > \"${pid}\"; wait`], { timeoutMs: 120000 });\n" ++
        "\t\t\t} catch (e) {\n" ++
        "\t\t\t\tfs.writeFileSync(path.join(dataDir$1, \"failed\"), JSON.stringify({ killed: e.killed, message: e.message }));\n" ++
        "\t\t\t}\n" ++
        "\t\t},\n" ++
        "\t\twaitForAbort: (_params, ctx) => new Promise((resolve) => {\n";
    const code = try support.replaced(a, try support.fixture(a, support.v1_32), from, to);
    const host = try t.start(code, "{}");
    try testing.expectEqual(@as(?[]const u8, null), try host.ready());
    switch (try host.call(a, "wait", null, null, .empty, .fromSeconds(2), false, false)) {
        .ok => return error.CallWorked,
        .err => |e| try testing.expectEqualStrings(no_answer, e.@"error"),
    }
    const failed = try t.tmp.join(a, "data/failed");
    try support.until(failed, struct {
        fn f(file: []const u8) bool {
            return fs.exists(testing.io, file);
        }
    }.f);
    try io.sleep(.fromMilliseconds(100), .awake);
    const said = try json.parse(a, try fs.readFile(a, io, failed));
    try testing.expectEqual(@as(?bool, true), json.Value.asBool(said.get("killed")));
    try testing.expect(std.mem.find(u8, json.Value.asString(said.get("message")).?, "(stopped (took too long or was aborted))") != null);
    const pid = try std.fmt.parseInt(proc.Pid, std.mem.trim(u8, try fs.readFile(a, io, try t.tmp.join(a, "data/pid")), " \n"), 10);
    try support.until(pid, struct {
        fn f(x: proc.Pid) bool {
            return !proc.alive(x);
        }
    }.f);
}

/// node on its own with a socket as fd 3, as gasho-daemon starts it.
const Alone = struct {
    spawned: Spawned,
    open: bool = true,

    fn init(t: *Probe, program: []const u8) !Alone {
        const io = testing.io;
        const a = t.arena.allocator();
        const file = try t.tmp.join(a, "daemon.mjs");
        try fs.write(io, file, program, .{});
        const argv = try a.allocSentinel(?[*:0]const u8, 2, null);
        argv[0] = try a.dupeSentinel(u8, (try findNode(a, io)).?, 0);
        argv[1] = try a.dupeSentinel(u8, file, 0);
        var map = try proc.environMap(a, &.{}, &.{}, false);
        const env = try map.createPosixBlock(a, .{});
        const s = try spawnWithSocket(argv[0].?, argv.ptr, env.slice.ptr);
        const init_line = try std.fmt.allocPrint(a, "{{\"t\":\"init\",\"plugin\":\"hello\",\"machine\":{{\"id\":\"m1\",\"name\":\"ubuntu\"}},\"settings\":{{}},\"local\":{{\"folders\":[],\"dataDir\":\"{s}\"}}}}\n", .{try t.tmp.join(a, "data")});
        try s.socket.writeStreamingAll(io, init_line);
        var got: std.ArrayList(u8) = .empty;
        var chunk: [4096]u8 = undefined;
        while (std.mem.find(u8, got.items, "\"ready\"") == null) {
            const n = try s.socket.readStreaming(io, &.{&chunk});
            try got.appendSlice(a, chunk[0..n]);
        }
        return .{ .spawned = s };
    }

    /// The daemon goes away: the socket and the pipes close.
    fn close(x: *Alone) void {
        for ([_]File{ x.spawned.socket, x.spawned.stdout, x.spawned.stderr }) |f| f.close(testing.io);
        x.open = false;
    }

    fn code(x: *Alone, seconds: usize) !?u8 {
        var child: proc.Child = .{ .pid = x.spawned.pid, .group = false, .stdin = null, .stdout = null, .stderr = null };
        const term = try child.waitTimeout(testing.io, .fromSeconds(@intCast(seconds))) orelse {
            child.signal(.KILL);
            _ = try child.wait(testing.io);
            return error.DidNotEnd;
        };
        return proc.exitCode(term);
    }

    fn deinit(x: *Alone) void {
        if (x.open) x.close();
    }
};

test "a daemon part runs its stop when gasho daemon is gone or sends sigterm and ends after 5 seconds when stop does not" {
    if (!support.haveNode()) return error.SkipZigTest;
    const io = testing.io;
    var t: Probe = undefined;
    try t.init();
    defer t.deinit();
    const a = t.arena.allocator();
    const code = try support.fixture(a, support.v1_32);
    const stopped_file = try t.tmp.join(a, "data/stopped");

    var one: Alone = try .init(&t, code);
    one.close();
    try testing.expectEqual(@as(?u8, 0), try one.code(10));
    try testing.expect(fs.exists(io, stopped_file));
    fs.removeQuietly(io, stopped_file);

    var two: Alone = try .init(&t, code);
    defer two.deinit();
    proc.killPid(two.spawned.pid, .TERM);
    try testing.expectEqual(@as(?u8, 0), try two.code(10));
    try testing.expect(fs.exists(io, stopped_file));
    fs.removeQuietly(io, stopped_file);

    const hanging = try support.replaced(a, code, support.stop_hook, "\tstop: () => new Promise(() => setInterval(() => {}, 1000)),\n");
    var three: Alone = try .init(&t, hanging);
    three.close();
    try testing.expectEqual(@as(?u8, 0), try three.code(15));
    try testing.expect(!fs.exists(io, stopped_file));
}
