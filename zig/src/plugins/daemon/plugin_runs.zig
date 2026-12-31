// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The processes a plugin's daemon part runs with ctx.session.run (plugin API 1.31, 4rtofl/Gasho.Daemon#311): the
//! agent of a session (claude, codex or agy), started by gasho-daemon with the environment of the session's account and
//! connection (accounts.rs), which the daemon part never sees. The daemon part asks with "run" and talks to the process
//! over its socket: what it writes comes as run.output, its stdin as run.input, and run.exit tells its end. Each runs
//! in a process group of its own, which "run.stop", its time, and the end of the daemon part's process stop as a whole:
//! SIGTERM, then SIGKILL after `stop_time`. What is left of the group once the agent has ended is stopped the same way,
//! so that nothing it started stays behind.

const std = @import("std");
const Io = std.Io;
const File = std.Io.File;
const Allocator = std.mem.Allocator;
const proc = @import("../../base/proc.zig");
const why_zig = @import("../../base/why.zig");
const log = @import("../../base/log.zig").log;
const clone = @import("../../base/clone.zig").clone;
const p = @import("../../proto/protocol.zig");

pub const Why = why_zig.Why;

/// How long a process may take to end after SIGTERM before SIGKILL.
pub const stop_time: Io.Duration = .fromSeconds(5);
/// How often a group that was asked to end is looked at.
const poll: Io.Duration = .fromMilliseconds(20);
/// How long a process runs when the daemon part gives no time.
const default_timeout_ms: i64 = 10 * 60 * 1000;
const min_timeout_ms: i64 = 1000;
const max_timeout_ms: i64 = 60 * 60 * 1000;
/// Processes a daemon part runs at once.
pub const max_runs: usize = 16;
/// What is read of an output at a time, at most: one run.output.
const chunk_size: usize = 64 * 1024;

pub const too_many = "同時に動かせるエージェントの数（16）を超えました。";
pub const stopped = "動かす前に止められました。";
const same_id = "同じ番号のエージェントが動いています。";
const bad_cwd = "エージェントを動かすフォルダーは、working server にある絶対パスのフォルダーにしてください。";

/// How to run a session's agent: its program, and what it runs with in place of gasho-daemon's environment (the
/// session's account's and connection's). Never sent to the daemon part, nor logged.
pub const RunSpec = @import("../plugin_runs.zig").RunSpec;

/// The way to run the agent of a session (by its id), or why it cannot run, for the person (`error.Failed`, `why`).
/// What is returned is in `arena`.
pub const RunOf = struct {
    ctx: *anyopaque,
    get: *const fn (ctx: *anyopaque, arena: Allocator, io: Io, session_id: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!RunSpec,
};

/// Where what is for the daemon part goes. The message is borrowed for the call.
pub const Send = struct {
    ctx: *anyopaque,
    send: *const fn (ctx: *anyopaque, message: p.ToHost) void,
};

/// A "run" of the daemon part.
pub const RunAsk = struct {
    id: i64,
    session_id: []const u8,
    args: []const []const u8 = &.{},
    cwd: ?[]const u8 = null,
    stdin: bool = false,
    timeout_ms: ?i64 = null,
};

const Run = struct {
    arena: std.heap.ArenaAllocator,
    ask: RunAsk,
    stop: std.atomic.Value(bool) = .init(false),
    mutex: Io.Mutex = .init,
    /// What is to be written to its stdin, in gpa.
    chunks: std.ArrayList([]u8) = .empty,
    input_open: bool,
    input_event: Io.Event = .unset,
};

/// The runs of one daemon part's process.
pub const Runs = struct {
    gpa: Allocator,
    io: Io,
    plugin: []const u8,
    of: RunOf,
    data_dir: []const u8,
    out: Send,
    mutex: Io.Mutex = .init,
    map: std.AutoHashMapUnmanaged(i64, *Run) = .empty,
    closed: bool = false,
    group: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, plugin: []const u8, of: RunOf, data_dir: []const u8, out: Send) Allocator.Error!*Runs {
        const r = try gpa.create(Runs);
        errdefer gpa.destroy(r);
        const own_plugin = try gpa.dupe(u8, plugin);
        errdefer gpa.free(own_plugin);
        r.* = .{ .gpa = gpa, .io = io, .plugin = own_plugin, .of = of, .data_dir = try gpa.dupe(u8, data_dir), .out = out };
        return r;
    }

    /// Stops every run, waits for their tasks, and frees it.
    pub fn destroy(r: *Runs) void {
        r.stopAll();
        r.group.await(r.io) catch r.group.cancel(r.io);
        r.map.deinit(r.gpa);
        r.gpa.free(r.plugin);
        r.gpa.free(r.data_dir);
        r.gpa.destroy(r);
    }

    fn exit(r: *Runs, id: i64, code: ?i64, err: ?[]const u8) void {
        r.out.send(r.out.ctx, .{ .@"run.exit" = .{ .id = id, .code = code, .@"error" = err } });
    }

    /// Starts `ask` on a task of its own.
    pub fn start(r: *Runs, ask: RunAsk) void {
        // A refusal is a run that ended at once; one already running with this id is not forgotten.
        if (r.accept(ask)) |refused| r.exit(ask.id, null, refused);
    }

    fn accept(r: *Runs, ask: RunAsk) ?[]const u8 {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        if (r.closed) return stopped;
        if (r.map.contains(ask.id)) return same_id;
        if (r.map.count() >= max_runs) return too_many;
        const run = r.newRun(ask) catch return "out of memory";
        r.map.put(r.gpa, ask.id, run) catch {
            r.free(run);
            return "out of memory";
        };
        r.group.concurrent(r.io, task, .{ r, run }) catch {
            _ = r.map.remove(ask.id);
            r.free(run);
            return stopped;
        };
        return null;
    }

    fn newRun(r: *Runs, ask: RunAsk) Allocator.Error!*Run {
        const run = try r.gpa.create(Run);
        errdefer r.gpa.destroy(run);
        run.* = .{ .arena = .init(r.gpa), .ask = undefined, .input_open = ask.stdin };
        errdefer run.arena.deinit();
        run.ask = try clone(run.arena.allocator(), ask);
        return run;
    }

    fn free(r: *Runs, run: *Run) void {
        for (run.chunks.items) |c| r.gpa.free(c);
        run.chunks.deinit(r.gpa);
        run.arena.deinit();
        r.gpa.destroy(run);
    }

    /// Writes `data` to a run's stdin, then closes it with `end`.
    pub fn input(r: *Runs, id: i64, data: ?[]const u8, end: bool) void {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        const run = r.map.get(id) orelse return;
        {
            run.mutex.lockUncancelable(r.io);
            defer run.mutex.unlock(r.io);
            if (!run.input_open) return;
            if (data) |d| {
                const own = r.gpa.dupe(u8, d) catch return;
                run.chunks.append(r.gpa, own) catch r.gpa.free(own);
            }
            if (end) run.input_open = false;
        }
        run.input_event.set(r.io);
    }

    pub fn stop(r: *Runs, id: i64) void {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        if (r.map.get(id)) |run| run.stop.store(true, .seq_cst);
    }

    /// Stops every run and takes no more, once the daemon part's process has ended. Returns when they have ended.
    pub fn stopAll(r: *Runs) void {
        {
            r.mutex.lockUncancelable(r.io);
            defer r.mutex.unlock(r.io);
            r.closed = true;
            var it = r.map.valueIterator();
            while (it.next()) |run| run.*.stop.store(true, .seq_cst);
        }
        const from = Io.Clock.awake.now(r.io);
        while (r.running() > 0 and from.untilNow(r.io, .awake).nanoseconds < 3 * stop_time.nanoseconds) {
            r.io.sleep(poll, .awake) catch return;
        }
    }

    pub fn running(r: *Runs) usize {
        r.mutex.lockUncancelable(r.io);
        defer r.mutex.unlock(r.io);
        return r.map.count();
    }

    fn task(r: *Runs, run: *Run) Io.Cancelable!void {
        const id = run.ask.id;
        var arena: std.heap.ArenaAllocator = .init(r.gpa);
        defer arena.deinit();
        var why: Why = .{};
        var code: ?i64 = null;
        var err: ?[]const u8 = null;
        var canceled = false;
        if (r.run_(arena.allocator(), run, &why)) |c| {
            code = c;
        } else |e| switch (e) {
            error.Failed => err = why.text,
            error.OutOfMemory => err = "out of memory",
            error.Canceled => canceled = true,
        }
        {
            r.mutex.lockUncancelable(r.io);
            defer r.mutex.unlock(r.io);
            _ = r.map.remove(id);
            r.free(run);
        }
        if (canceled) return error.Canceled;
        r.exit(id, code, err);
    }

    /// The exit code, null when a signal ended it.
    fn run_(r: *Runs, arena: Allocator, run: *Run, why: *Why) error{ Failed, OutOfMemory, Canceled }!?i64 {
        const io = r.io;
        const ask = run.ask;
        if (ask.cwd) |cwd| {
            const is_dir = std.fs.path.isAbsolute(cwd) and blk: {
                const st = Io.Dir.cwd().statFile(io, cwd, .{}) catch break :blk false;
                break :blk st.kind == .directory;
            };
            if (!is_dir) return why.fail(arena, "{s}", .{bad_cwd});
        }
        const cwd = ask.cwd orelse r.data_dir;
        const spec = try r.of.get(r.of.ctx, arena, io, ask.session_id, why);
        if (run.stop.load(.seq_cst)) return why.fail(arena, "{s}", .{stopped});
        const argv = try std.mem.concat(arena, []const u8, &.{ &.{spec.program}, ask.args });
        const env = try arena.alloc(proc.EnvVar, spec.env.len);
        for (spec.env, env) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
        var child = proc.spawn(arena, io, .{
            .argv = argv,
            .cwd = cwd,
            .env = env,
            .clear_env = true,
            .own_group = true,
            .stdin = if (ask.stdin) .pipe else .ignore,
            .stdout = .pipe,
            .stderr = .pipe,
        }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.OutOfMemory => return error.OutOfMemory,
            else => return notStarted(arena, spec.program, e, why),
        };
        // Kills and reaps one that still runs (kill_on_drop).
        defer child.deinit(io);
        log("plugin {s}: runs {s} for session {s} ({d})", .{ r.plugin, displayName(spec.program), ask.session_id, child.pid });

        var writer: ?Io.Future(void) = null;
        defer if (writer) |*w| w.cancel(io);
        if (child.stdin) |file| {
            writer = io.concurrent(writeInput, .{ r, run, file }) catch null;
            // The writer closes it.
            if (writer != null) child.stdin = null;
        }
        var done_out: std.atomic.Value(bool) = .init(false);
        var done_err: std.atomic.Value(bool) = .init(false);
        var out = io.concurrent(readOutput, .{ r, ask.id, child.stdout.?, p.ToHostStream.stdout, &done_out }) catch
            return why.fail(arena, "{s}", .{stopped});
        defer out.cancel(io);
        var errs = io.concurrent(readOutput, .{ r, ask.id, child.stderr.?, p.ToHostStream.stderr, &done_err }) catch
            return why.fail(arena, "{s}", .{stopped});
        defer errs.cancel(io);

        const given: i64 = @max(ask.timeout_ms orelse default_timeout_ms, 0);
        const limit = std.math.clamp(given, min_timeout_ms, max_timeout_ms);
        const from = Io.Clock.awake.now(io);
        var term: ?proc.Term = null;
        var nap: i64 = 1;
        while (true) {
            term = child.tryWait();
            if (term != null) break;
            if (run.stop.load(.seq_cst) or from.untilNow(io, .awake).toMilliseconds() >= limit) break;
            try io.sleep(.fromMilliseconds(nap), .awake);
            nap = @min(nap * 2, 10);
        }
        if (term == null) term = try child.stop(io, stop_time);
        if (writer) |*w| w.cancel(io);
        writer = null;

        // What is left of the group goes the same way, so that nothing it started stays behind.
        proc.killGroup(child.pid, .TERM);
        const asked = Io.Clock.awake.now(io);
        const read = struct {
            fn both(a: *std.atomic.Value(bool), b: *std.atomic.Value(bool)) bool {
                return a.load(.seq_cst) and b.load(.seq_cst);
            }
        };
        while (!(read.both(&done_out, &done_err) and !proc.groupAlive(child.pid))) {
            if (asked.untilNow(io, .awake).nanoseconds >= stop_time.nanoseconds) {
                proc.killGroup(child.pid, .KILL);
                const killed = Io.Clock.awake.now(io);
                while (!read.both(&done_out, &done_err)) {
                    if (killed.untilNow(io, .awake).nanoseconds >= stop_time.nanoseconds) {
                        // Nothing is told after its end.
                        log("plugin {s}: the output of {d} is still open; not read any longer", .{ r.plugin, child.pid });
                        break;
                    }
                    try io.sleep(poll, .awake);
                }
                break;
            }
            try io.sleep(poll, .awake);
        }
        // Ended before run.exit: canceled when its output is still open.
        out.cancel(io);
        errs.cancel(io);
        return if (proc.exitCode(term.?)) |c| c else null;
    }

    /// Writes what is given to the process's stdin, and closes it at the end of the input.
    fn writeInput(r: *Runs, run: *Run, file: File) void {
        const io = r.io;
        defer file.close(io);
        while (true) {
            run.input_event.wait(io) catch return;
            run.input_event.reset();
            var chunks: std.ArrayList([]u8) = .empty;
            var open: bool = undefined;
            {
                run.mutex.lockUncancelable(io);
                defer run.mutex.unlock(io);
                chunks = run.chunks;
                run.chunks = .empty;
                open = run.input_open;
            }
            defer {
                for (chunks.items) |c| r.gpa.free(c);
                chunks.deinit(r.gpa);
            }
            for (chunks.items) |c| file.writeStreamingAll(io, c) catch return;
            if (!open) return;
        }
    }

    fn readOutput(r: *Runs, id: i64, file: File, stream: p.ToHostStream, done: *std.atomic.Value(bool)) void {
        const io = r.io;
        defer done.store(true, .seq_cst);
        var text: Utf8Text = .{};
        var buffer: [chunk_size]u8 = undefined;
        var arena: std.heap.ArenaAllocator = .init(r.gpa);
        defer arena.deinit();
        while (true) {
            _ = arena.reset(.retain_capacity);
            const n = file.readStreaming(io, &.{&buffer}) catch |e| switch (e) {
                // Canceled: nothing more is told.
                error.Canceled => return,
                else => break,
            };
            const data = text.push(arena.allocator(), buffer[0..n]) catch return;
            r.output(id, data, stream);
        }
        r.output(id, text.finish(), stream);
    }

    fn output(r: *Runs, id: i64, data: []const u8, stream: p.ToHostStream) void {
        if (data.len == 0) return;
        r.out.send(r.out.ctx, .{ .@"run.output" = .{ .id = id, .data = data, .stream = stream } });
    }
};

/// The text of an output as it comes: a character cut in the middle waits for its rest, and bytes that are no UTF-8
/// become U+FFFD (as `String::from_utf8_lossy`).
const Utf8Text = struct {
    held: [4]u8 = undefined,
    len: usize = 0,

    const replacement = "\u{FFFD}";

    /// In `arena`, or `bytes` itself.
    fn push(t: *Utf8Text, arena: Allocator, bytes: []const u8) Allocator.Error![]const u8 {
        const all = if (t.len == 0) bytes else try std.mem.concat(arena, u8, &.{ t.held[0..t.len], bytes });
        t.len = 0;
        var out: std.ArrayList(u8) = .empty;
        var i: usize = 0;
        while (i < all.len) {
            const c = all[i];
            const want: usize, const low: u8, const high: u8 = switch (c) {
                0...0x7f => .{ 1, 0x80, 0xbf },
                0xc2...0xdf => .{ 2, 0x80, 0xbf },
                0xe0 => .{ 3, 0xa0, 0xbf },
                0xe1...0xec, 0xee...0xef => .{ 3, 0x80, 0xbf },
                0xed => .{ 3, 0x80, 0x9f },
                0xf0 => .{ 4, 0x90, 0xbf },
                0xf1...0xf3 => .{ 4, 0x80, 0xbf },
                0xf4 => .{ 4, 0x80, 0x8f },
                else => .{ 0, 0, 0 },
            };
            if (want == 0) {
                try out.appendSlice(arena, replacement);
                i += 1;
                continue;
            }
            var n: usize = 1;
            while (n < want and i + n < all.len) : (n += 1) {
                const b = all[i + n];
                if (b < (if (n == 1) low else 0x80) or b > (if (n == 1) high else 0xbf)) break;
            }
            if (n == want) {
                try out.appendSlice(arena, all[i..][0..n]);
            } else if (i + n == all.len) {
                @memcpy(t.held[0..n], all[i..]);
                t.len = n;
            } else {
                try out.appendSlice(arena, replacement);
            }
            i += n;
        }
        return out.items;
    }

    /// What is left at the end: a character that never got its rest.
    fn finish(t: *Utf8Text) []const u8 {
        defer t.len = 0;
        return if (t.len == 0) "" else replacement;
    }
};

fn notStarted(arena: Allocator, program: []const u8, e: anyerror, why: *Why) error{ Failed, OutOfMemory } {
    if (e == error.FileNotFound) {
        why.text = try notFound(arena, program);
        return error.Failed;
    }
    return why.fail(arena, "{s} を起動できませんでした（{s}）。", .{ displayName(program), try why_zig.osError(arena, e) });
}

/// Why a program that is not there did not start, as run.exit's error says it.
pub fn notFound(arena: Allocator, program: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s} が見つかりません（gasho-daemon の PATH か GASHO_*_BIN）。", .{displayName(program)});
}

/// The program's file name, as the log and the person are told it.
fn displayName(program: []const u8) []const u8 {
    const name = std.fs.path.basename(program);
    return if (name.len == 0 or std.mem.eql(u8, name, "..")) program else name;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");

/// Runs whose agent is /bin/sh, run with the environment `SECRET=from-the-account` (and PATH), unless the session is
/// "logged-out": what they send is kept.
const Fixture = struct {
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,
    mutex: Io.Mutex = .init,
    got: std.ArrayList(p.ToHost) = .empty,
    runs: *Runs = undefined,
    dir: []const u8 = "",

    fn init(f: *Fixture) !void {
        const io = testing.io;
        f.* = .{ .tmp = try fs.TempDir.init(io, testing.allocator, "runs"), .arena = .init(testing.allocator) };
        const a = f.arena.allocator();
        f.dir = std.mem.trimEnd(u8, try f.tmp.join(a, ""), "/");
        f.runs = try Runs.create(testing.allocator, io, "probe", .{ .ctx = f, .get = of }, f.dir, .{ .ctx = f, .send = send });
    }

    fn deinit(f: *Fixture) void {
        f.runs.destroy();
        f.arena.deinit();
        f.tmp.deinit();
    }

    fn of(_: *anyopaque, arena: Allocator, _: Io, session: []const u8, why: *Why) error{ Failed, OutOfMemory, Canceled }!RunSpec {
        if (std.mem.eql(u8, session, "logged-out")) return why.fail(arena, "ログインしていません。", .{});
        const env = try arena.dupe(util.EnvVar, &.{
            .{ "PATH", util.getenv("PATH") orelse "" },
            .{ "SECRET", "from-the-account" },
        });
        return .{ .program = "/bin/sh", .env = env };
    }

    fn send(ctx: *anyopaque, m: p.ToHost) void {
        const f: *Fixture = @ptrCast(@alignCast(ctx));
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        const a = f.arena.allocator();
        const own = clone(a, m) catch return;
        f.got.append(a, own) catch return;
    }

    fn ask(f: *Fixture, id: i64, script: []const u8) !RunAsk {
        return .{ .id = id, .session_id = "s1", .args = try f.args(script) };
    }

    fn args(f: *Fixture, script: []const u8) ![]const []const u8 {
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        return f.arena.allocator().dupe([]const u8, &.{ "-c", script });
    }

    fn take(f: *Fixture) ?p.ToHost {
        f.mutex.lockUncancelable(testing.io);
        defer f.mutex.unlock(testing.io);
        return if (f.got.items.len == 0) null else f.got.orderedRemove(0);
    }

    const Told = struct { stdout: []const u8 = "", stderr: []const u8 = "", code: ?i64 = null, err: ?[]const u8 = null };

    /// What the run `id` told until its run.exit (within 20 s).
    fn told(f: *Fixture, id: i64) !Told {
        const io = testing.io;
        const a = f.arena.allocator();
        var out: std.ArrayList(u8) = .empty;
        var errs: std.ArrayList(u8) = .empty;
        const from = Io.Clock.awake.now(io);
        while (from.untilNow(io, .awake).toSeconds() < 20) {
            const m = f.take() orelse {
                try io.sleep(.fromMilliseconds(5), .awake);
                continue;
            };
            f.mutex.lockUncancelable(io);
            defer f.mutex.unlock(io);
            switch (m) {
                .@"run.output" => |x| if (x.id == id) {
                    try (if (x.stream == .stdout) &out else &errs).appendSlice(a, x.data);
                },
                .@"run.exit" => |x| if (x.id == id) {
                    return .{ .stdout = out.items, .stderr = errs.items, .code = x.code, .err = x.@"error" };
                },
                else => {},
            }
        }
        return error.NoRunExit;
    }

    fn readPid(f: *Fixture, name: []const u8) !proc.Pid {
        const io = testing.io;
        const file = try f.tmp.join(f.arena.allocator(), name);
        for (0..200) |_| {
            if (fs.readFile(testing.allocator, io, file)) |text| {
                defer testing.allocator.free(text);
                if (std.mem.endsWith(u8, text, "\n")) return std.fmt.parseInt(proc.Pid, std.mem.trim(u8, text, " \n"), 10);
            } else |_| {}
            try io.sleep(.fromMilliseconds(50), .awake);
        }
        return error.NoPid;
    }
};

fn gone(pid: proc.Pid) !void {
    for (0..200) |_| {
        if (!proc.alive(pid)) return;
        try testing.io.sleep(.fromMilliseconds(50), .awake);
    }
    return error.StillThere;
}

fn number(text: []const u8) !proc.Pid {
    return std.fmt.parseInt(proc.Pid, std.mem.trim(u8, text, " \n"), 10);
}

test "runs the agent with the accounts environment in the plugins folder and tells its output and end" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const a = f.arena.allocator();
    f.runs.start(try f.ask(1, "echo \"$SECRET $PWD\"; echo なにか >&2; exit 3"));
    var t = try f.told(1);
    const here = try fs.canonicalize(a, testing.io, f.dir);
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "from-the-account {s}\n", .{here}), t.stdout);
    try testing.expectEqualStrings("なにか\n", t.stderr);
    try testing.expectEqual(@as(?i64, 3), t.code);
    try testing.expect(t.err == null);
    try testing.expectEqual(@as(usize, 0), f.runs.running());

    // Nothing of gasho-daemon's own environment (its HOME), but what the account gives; in the folder asked for.
    var ask = try f.ask(2, "echo \"[$HOME] $PWD\"");
    ask.cwd = "/";
    f.runs.start(ask);
    t = try f.told(2);
    try testing.expectEqualStrings("[] /\n", t.stdout);
}

test "its stdin takes what is written until it is closed" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    var ask = try f.ask(1, "cat");
    ask.stdin = true;
    f.runs.start(ask);
    f.runs.input(1, "一行め\n", false);
    f.runs.input(1, "二行め", true);
    const t = try f.told(1);
    try testing.expectEqualStrings("一行め\n二行め", t.stdout);
    try testing.expectEqual(@as(?i64, 0), t.code);

    // Without `stdin`, it is closed at once.
    f.runs.start(try f.ask(2, "cat; echo closed"));
    f.runs.input(2, "ignored", true);
    try testing.expectEqualStrings("closed\n", (try f.told(2)).stdout);
}

test "a stop ends its whole group" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    f.runs.start(try f.ask(1, "sleep 60 & echo $! > pid; wait"));
    const child = try f.readPid("pid");
    try testing.expect(proc.alive(child));
    f.runs.stop(1);
    const t = try f.told(1);
    // A signal ended it.
    try testing.expect(t.code == null and t.err == null);
    try gone(child);
}

test "what it started is stopped once it has ended" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    // The sleep keeps the output open after sh has ended.
    f.runs.start(try f.ask(1, "sleep 60 & echo $!"));
    const t = try f.told(1);
    try testing.expectEqual(@as(?i64, 0), t.code);
    try gone(try number(t.stdout));
}

// As plugins' components' commands (4rtofl/Gasho.Daemon#469): not only while its output is open.
test "what it started that ignores sigterm is stopped too when it holds none of its output" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const stubborn = "trap '' TERM; touch ready; i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";
    f.runs.start(try f.ask(1, "(" ++ stubborn ++ ") </dev/null >/dev/null 2>&1 & until [ -e ready ]; do sleep 0.05; done; echo $!"));
    const t = try f.told(1);
    try testing.expectEqual(@as(?i64, 0), t.code);
    try gone(try number(t.stdout));
}

test "all it wrote comes before its end" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    // More than a pipe holds and than is read at a time.
    f.runs.start(try f.ask(1, "yes | head -c 1000000; echo last"));
    const t = try f.told(1);
    try testing.expectEqual(@as(usize, 1_000_005), t.stdout.len);
    try testing.expectEqual(@as(?i64, 0), t.code);
    try testing.expect(std.mem.endsWith(u8, t.stdout, "last\n"));
}

// Takes stop_time twice: what left the group gets neither signal, and holds the output open.
test "nothing comes after its end from what left its group" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    // perl, since macOS has no setsid(1). It writes for 30 s at most, and sh ends once it has left the group.
    const script =
        \\perl -MPOSIX=setsid -e '
        \\    $| = 1;
        \\    setsid() or die;
        \\    open(F, ">", "pid"); print F $$; close(F);
        \\    for (1..300) { print "still\n"; select(undef, undef, undef, 0.1) }
        \\' &
        \\until [ -s pid ]; do sleep 0.05; done
    ;
    f.runs.start(try f.ask(1, script));
    const t = try f.told(1);
    try testing.expectEqual(@as(?i64, 0), t.code);
    try testing.expect(t.err == null);
    try testing.expect(std.mem.startsWith(u8, t.stdout, "still\n"));
    try testing.io.sleep(.fromSeconds(1), .awake);
    try testing.expect(f.take() == null);
    // Its output is closed: the next it writes ends it.
    const pid = try fs.readFile(testing.allocator, testing.io, try f.tmp.join(f.arena.allocator(), "pid"));
    defer testing.allocator.free(pid);
    try gone(try number(pid));
}

test "past its time it is stopped" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    const started = Io.Clock.awake.now(testing.io);
    var ask = try f.ask(1, "sleep 60");
    ask.timeout_ms = 200;
    f.runs.start(ask);
    const t = try f.told(1);
    try testing.expect(t.code == null);
    // At least min_timeout_ms: 200 ms is raised to a second.
    const took = started.untilNow(testing.io, .awake).toMilliseconds();
    try testing.expect(took >= min_timeout_ms);
    try testing.expect(took < 10_000);
}

test "what does not start tells why" {
    var f: Fixture = undefined;
    try f.init();
    defer f.deinit();
    var ask = try f.ask(1, "echo no");
    ask.session_id = "logged-out";
    f.runs.start(ask);
    var t = try f.told(1);
    try testing.expectEqualStrings("", t.stdout);
    try testing.expectEqualStrings("ログインしていません。", t.err.?);

    for ([_][]const u8{ "relative", "/no/such/folder" }) |cwd| {
        var in = try f.ask(2, "echo no");
        in.cwd = cwd;
        f.runs.start(in);
        try testing.expectEqualStrings(bad_cwd, (try f.told(2)).err.?);
    }

    // At most max_runs at once, and an id once.
    for (0..max_runs) |id| f.runs.start(try f.ask(100 + @as(i64, @intCast(id)), "sleep 60"));
    f.runs.start(try f.ask(100, "echo no"));
    try testing.expectEqualStrings(same_id, (try f.told(100)).err.?);
    f.runs.start(try f.ask(99, "echo no"));
    try testing.expectEqualStrings(too_many, (try f.told(99)).err.?);
    try testing.expectEqual(max_runs, f.runs.running());

    // Once the daemon part has ended: every run is stopped, and none starts.
    f.runs.stopAll();
    try testing.expectEqual(@as(usize, 0), f.runs.running());
    f.runs.start(try f.ask(3, "echo no"));
    // The stopped ones end first.
    t = try f.told(3);
    try testing.expectEqualStrings(stopped, t.err.?);
}

test "text cut in the middle of a character waits for its rest" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t: Utf8Text = .{};
    const bytes = "あい";
    try testing.expectEqualStrings("", try t.push(a, bytes[0..2]));
    try testing.expectEqualStrings("あ", try t.push(a, bytes[2..4]));
    try testing.expectEqualStrings("い", try t.push(a, bytes[4..]));
    // Bytes that are no UTF-8 become U+FFFD, and what follows is read.
    try testing.expectEqualStrings("a\u{FFFD}b", try t.push(a, "a\xffb"));
    try testing.expectEqualStrings("", try t.push(a, bytes[0..1]));
    try testing.expectEqualStrings("\u{FFFD}", t.finish());
}
