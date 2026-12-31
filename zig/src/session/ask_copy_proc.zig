// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The agents' processes of the copies (daemon/ask_copy/proc.rs): each runs as plugin_runs.rs runs an agent for a
//! daemon part (the session's account's environment and nothing of gasho-daemon's own, a process group of its own,
//! stopped as a whole). It is driven by its owner: `next` gives what came, and nothing after a short while, so that
//! the owner can look whether it is to stop. A Proc must stay where it is after `start`.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const File = std.Io.File;
const proc = @import("../base/proc.zig");
const why_zig = @import("../base/why.zig");
const log = @import("../base/log.zig").log;
const plugin_runs = @import("../plugins/plugin_runs.zig");
const ask_copy = @import("ask_copy.zig");

/// Output kept per stream, in bytes: a longer answer is of no use.
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// How long `next` waits for something to come.
const TICK: Io.Duration = .fromMilliseconds(20);

/// Why a process did not start, or its exit code (null when a signal ended it).
pub const End = union(enum) {
    code: ?u8,
    not_found,
    not_started: []const u8,
};

pub const Heard = union(enum) {
    /// Valid until the next call.
    stdout: []const u8,
    stderr: []const u8,
    end: End,
};

/// A running agent. Its output comes from `next`, and its end last.
pub const Proc = struct {
    gpa: Allocator,
    io: Io,
    arena: std.heap.ArenaAllocator,
    child: ?proc.Child = null,
    /// The end of one that did not start.
    failed: ?End = null,
    buffer: File.MultiReader.Buffer(2) = undefined,
    multi: File.MultiReader = undefined,
    reading: bool = false,
    eof: bool = false,
    /// What is to be written to its stdin.
    input: std.ArrayList(u8) = .empty,
    phase: enum { running, stopping, closing } = .running,
    /// Of `stopping` and `closing`: when SIGKILL goes, and after it when it is waited for no longer.
    deadline: Io.Timestamp = undefined,
    killed: bool = false,
    status: ?u8 = null,
    over: ?End = null,

    /// Starts the agent of `spec` with `args` in `dir`. Without `stdin`, its input is empty.
    pub fn start(p: *Proc, gpa: Allocator, io: Io, spec: plugin_runs.RunSpec, session_id: []const u8, args: []const []const u8, dir: []const u8, stdin: bool) Allocator.Error!void {
        p.* = .{ .gpa = gpa, .io = io, .arena = .init(gpa) };
        const a = p.arena.allocator();
        const argv = try std.mem.concat(a, []const u8, &.{ &.{spec.program}, args });
        const env = try a.alloc(proc.EnvVar, spec.env.len);
        for (spec.env, env) |from, *to| to.* = .{ .name = from[0], .value = from[1] };
        const child = proc.spawn(a, io, .{
            .argv = argv,
            .cwd = dir,
            .env = env,
            .clear_env = true,
            .own_group = true,
            .stdin = if (stdin) .pipe else .ignore,
            .stdout = .pipe,
            .stderr = .pipe,
        }) catch |e| {
            p.failed = if (e == error.FileNotFound)
                .not_found
            else
                .{ .not_started = try std.fmt.allocPrint(a, "{s} を起動できませんでした（{s}）。", .{ plugin_runs.displayName(spec.program), try why_zig.osError(a, e) }) };
            return;
        };
        log("plugin (ask-copy): runs {s} for session {s} ({d})", .{ plugin_runs.displayName(spec.program), session_id, child.pid });
        if (child.stdin) |f| setNonblock(f);
        p.child = child;
        p.multi.init(gpa, io, p.buffer.toStreams(), &.{ child.stdout.?, child.stderr.? });
        p.reading = true;
    }

    fn setNonblock(f: File) void {
        const flags = std.c.fcntl(f.handle, std.c.F.GETFL);
        if (flags < 0) return;
        var o: std.c.O = @bitCast(@as(u32, @intCast(flags)));
        o.NONBLOCK = true;
        _ = std.c.fcntl(f.handle, std.c.F.SETFL, @as(c_int, @bitCast(o)));
    }

    /// Writes to its stdin.
    pub fn write(p: *Proc, data: []const u8) Allocator.Error!void {
        if (p.child == null or p.child.?.stdin == null) return;
        try p.input.appendSlice(p.gpa, data);
        p.flush();
    }

    fn flush(p: *Proc) void {
        const child = &(p.child orelse return);
        const f = child.stdin orelse return;
        while (p.input.items.len > 0) {
            const n = std.c.write(f.handle, p.input.items.ptr, p.input.items.len);
            if (n < 0) switch (std.c.errno(n)) {
                .INTR => continue,
                .AGAIN => return,
                else => {
                    // It takes no more.
                    p.input.clearRetainingCapacity();
                    child.closeStdin(p.io);
                    return;
                },
            };
            p.input.replaceRangeAssumeCapacity(0, @intCast(n), &.{});
        }
    }

    fn after(p: *Proc) Io.Timestamp {
        return Io.Clock.awake.now(p.io).addDuration(plugin_runs.STOP);
    }

    fn passed(p: *Proc) bool {
        return p.deadline.untilNow(p.io, .awake).nanoseconds >= 0;
    }

    /// Stops it: SIGTERM to its group, then SIGKILL.
    pub fn stop(p: *Proc) void {
        if (p.phase != .running or p.over != null) return;
        const child = &(p.child orelse return);
        p.phase = .stopping;
        p.deadline = p.after();
        child.signal(.TERM);
    }

    /// Stops it, and waits until it has ended.
    pub fn end(p: *Proc) void {
        p.stop();
        while (true) {
            const heard = p.next() catch break;
            if (heard) |h| if (h == .end) break;
        }
    }

    /// What it says next, its end last; null when nothing came for a short while.
    pub fn next(p: *Proc) Allocator.Error!?Heard {
        if (p.over) |e| return .{ .end = e };
        if (p.failed) |e| {
            p.over = e;
            return .{ .end = e };
        }
        const child = &p.child.?;
        p.flush();
        // What was read and not given yet.
        if (p.take()) |h| return h;
        if (!p.eof) {
            p.multi.fill(1, .{ .duration = .{ .raw = TICK, .clock = .awake } }) catch |e| switch (e) {
                error.Timeout => {},
                else => p.eof = true,
            };
            if (p.take()) |h| return h;
        } else {
            p.io.sleep(TICK, .awake) catch {};
        }

        const exited = child.tryWait();
        switch (p.phase) {
            .running => if (exited) |t| {
                p.closing(t);
            },
            .stopping => if (exited) |t| {
                p.closing(t);
            } else if (p.passed()) {
                child.signal(.KILL);
                p.deadline = p.after();
            },
            .closing => {},
        }
        if (p.phase == .closing) {
            if (p.eof and !proc.groupAlive(child.pid)) return p.finish();
            if (p.passed()) {
                if (p.killed) {
                    log("plugin (ask-copy): the output of {d} is still open; not read any longer", .{child.pid});
                    return p.finish();
                }
                p.killed = true;
                child.signal(.KILL);
                p.deadline = p.after();
            }
        }
        return null;
    }

    /// The agent has ended: what is left of its group is stopped too, so that nothing it started stays behind.
    fn closing(p: *Proc, t: proc.Term) void {
        p.status = proc.exitCode(t);
        p.phase = .closing;
        p.deadline = p.after();
        p.child.?.signal(.TERM);
    }

    fn finish(p: *Proc) Heard {
        p.over = .{ .code = p.status };
        return .{ .end = p.over.? };
    }

    fn take(p: *Proc) ?Heard {
        for (0..2) |i| {
            const r = p.multi.reader(i);
            const data = r.buffered();
            if (data.len == 0) continue;
            // The bytes stay where they are until the next fill.
            r.toss(data.len);
            return if (i == 0) .{ .stdout = data } else .{ .stderr = data };
        }
        return null;
    }

    pub fn deinit(p: *Proc) void {
        if (p.reading) p.multi.deinit();
        if (p.child) |*c| c.deinit(p.io);
        p.input.deinit(p.gpa);
        p.arena.deinit();
    }
};

/// Adds to what is kept of a stream, up to MAX_OUTPUT.
pub fn keep(gpa: Allocator, to: *std.ArrayList(u8), text: []const u8) Allocator.Error!void {
    if (to.items.len < MAX_OUTPUT) try to.appendSlice(gpa, text);
}

/// What a process said before it ended.
pub const Ended = struct { code: ?u8, stdout: []const u8, stderr: []const u8 };

pub const Collected = union(enum) {
    ended: Ended,
    halted: ask_copy.Halted,
    not_found,
    not_started: []const u8,
};

/// Runs an agent to its end with its stdin empty, stopping it when `halt` says. What is returned is in `arena`.
pub fn collect(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    spec: plugin_runs.RunSpec,
    session_id: []const u8,
    args: []const []const u8,
    dir: []const u8,
    halt: *const ask_copy.Halt,
) Allocator.Error!Collected {
    var p: Proc = undefined;
    try p.start(gpa, io, spec, session_id, args, dir, false);
    defer p.deinit();
    var out: std.ArrayList(u8) = .empty;
    defer out.deinit(gpa);
    var err: std.ArrayList(u8) = .empty;
    defer err.deinit(gpa);
    var halted: ?ask_copy.Halted = null;
    const ended = while (true) {
        if (halted == null) {
            if (halt.check()) |why| {
                halted = why;
                p.stop();
            }
        }
        const heard = try p.next() orelse continue;
        switch (heard) {
            .stdout => |t| try keep(gpa, &out, t),
            .stderr => |t| try keep(gpa, &err, t),
            .end => |e| break e,
        }
    };
    if (halted) |why| return .{ .halted = why };
    return switch (ended) {
        .code => |code| .{ .ended = .{
            .code = code,
            .stdout = try arena.dupe(u8, try @import("../base/util.zig").utf8Lossy(arena, out.items)),
            .stderr = try arena.dupe(u8, try @import("../base/util.zig").utf8Lossy(arena, err.items)),
        } },
        .not_found => .not_found,
        .not_started => |e| .{ .not_started = try arena.dupe(u8, e) },
    };
}

/// `collect` for a copy's job. `missing`: what the person is told when its program is not there.
pub fn collectJob(job: *ask_copy.Job, args: []const []const u8, missing: []const u8) ask_copy.Error!Ended {
    switch (try collect(job.arena, job.gpa, job.io, job.spec, job.session_id, args, job.dir, &job.halt)) {
        .ended => |e| return e,
        .halted => |why| return job.halted(why),
        .not_found => return job.say(missing),
        .not_started => |e| {
            job.failed = .{ .log = e };
            return error.Copy;
        },
    }
}
