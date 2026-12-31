// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The GitHub CLI (`gh`) of the working server, run for the plugins' daemon parts (ctx.github; github.rs). They ask
//! gasho-daemon to run it rather than run it themselves, so that what several plugins and browsers ask again is
//! answered from what gh said before: GitHub's API allows only so much an hour (GraphQL 5000 points).
//!
//! For the plugins: `d.repo.github` (area.zig) is the `Proxy`; `read` starts gh (or finds what is kept) and returns a
//! `Flight` to `take`, `write` runs it and drops what is kept. `askLimit` reads a limit a plugin gave.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const proto_int = @import("../proto/int.zig");
const common = @import("common.zig");

/// What a command printed, when it ended with 0.
pub const Output = struct { stdout: []const u8 = "", stderr: []const u8 = "" };

/// How a command ended: its exit code, or why it could not be started (`ENOENT`).
pub const Code = union(enum) { number: i64, name: []const u8 };

/// Why a command failed, as exec.ts rejects. `killed` and `code` are absent from an error that is not the command's.
pub const ExecError = struct {
    message: []const u8,
    code: ?Code = null,
    killed: ?bool = null,
    stdout: []const u8 = "",
    stderr: []const u8 = "",
};

pub const Answer = union(enum) { ok: Output, err: ExecError };

/// After SIGTERM, a command gets this long before SIGKILL.
const exec_kill: Io.Duration = .fromSeconds(5);

/// The name Node.js gives the error of a command that could not be started.
fn errnoName(e: anyerror) ?[]const u8 {
    return switch (e) {
        error.FileNotFound => "ENOENT",
        error.AccessDenied => "EACCES",
        error.PermissionDenied => "EPERM",
        error.NotDir => "ENOTDIR",
        error.InvalidExe => "ENOEXEC",
        error.ArgumentListTooLong => "E2BIG",
        error.SystemResources => "ENOMEM",
        error.ProcessFdQuotaExceeded, error.SystemFdQuotaExceeded => "EAGAIN",
        else => null,
    };
}

fn deadlineIn(io: Io, ms: i64) Io.Timeout {
    return (Io.Timeout{ .duration = .{ .raw = .fromMilliseconds(ms), .clock = .awake } }).toDeadline(io);
}

/// Runs a command without a shell or a terminal, in a process group of its own (stopped as a whole): exec.ts, for gh.
/// Over `timeout_ms`, or over `max_buffer` bytes of output, the group gets SIGTERM, and SIGKILL 5 s later. In `arena`.
pub fn exec(arena: Allocator, io: Io, command: []const u8, args: []const []const u8, timeout_ms: i64, max_buffer: usize) error{ OutOfMemory, Canceled }!Answer {
    const argv = try std.mem.concat(arena, []const u8, &.{ &.{command}, args });
    var child = proc.spawn(arena, io, .{
        .argv = argv,
        .env = &.{
            .{ .name = "GH_PROMPT_DISABLED", .value = "1" },
            .{ .name = "GIT_TERMINAL_PROMPT", .value = "0" },
            .{ .name = "NO_COLOR", .value = "1" },
        },
        .own_group = true,
        .stdin = .ignore,
        .stdout = .pipe,
        .stderr = .pipe,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => {
            const name = errnoName(e);
            const what = name orelse try common.osError(arena, e);
            return .{ .err = .{
                .message = try std.fmt.allocPrint(arena, "{s}: spawn {s} {s}", .{ command, command, what }),
                .code = if (name) |n| .{ .name = n } else null,
                .killed = false,
            } };
        },
    };
    // A canceled call kills the group.
    defer child.deinit(io);

    var buffer: Io.File.MultiReader.Buffer(2) = undefined;
    var readers: Io.File.MultiReader = undefined;
    readers.init(arena, io, buffer.toStreams(), &.{ child.stdout.?, child.stderr.? });
    defer readers.deinit();
    const streams = [_]*Io.Reader{ readers.reader(0), readers.reader(1) };
    var kept = [_]std.ArrayList(u8){ .empty, .empty };

    var deadline = deadlineIn(io, timeout_ms);
    var size: usize = 0;
    var killed = false;
    var too_much = false;
    // Ends as Node.js's "close": the command has ended and its output is read to the end.
    var open = true;
    while (true) {
        if (open) {
            var timed_out = false;
            readers.fill(1, deadline) catch |e| switch (e) {
                error.EndOfStream => open = false,
                error.Timeout => timed_out = true,
                error.Canceled => return error.Canceled,
                error.ConcurrencyUnavailable => return .{ .err = .{ .message = try std.fmt.allocPrint(arena, "{s}: its output cannot be read", .{command}) } },
            };
            var over = false;
            for (streams, &kept) |r, *k| {
                const got = r.buffered();
                size +|= got.len;
                if (size > max_buffer) over = true else try k.appendSlice(arena, got);
                r.tossBuffered();
            }
            if (over) too_much = true;
            // Asks the group to end (once), unless the command has ended.
            if (over and !killed and child.tryWait() == null) {
                killed = true;
                child.signal(.TERM);
                deadline = deadlineIn(io, exec_kill.toMilliseconds());
            } else if (timed_out) {
                if (killed) {
                    child.signal(.KILL);
                    deadline = .none;
                } else if (child.tryWait() == null) {
                    killed = true;
                    child.signal(.TERM);
                    deadline = deadlineIn(io, exec_kill.toMilliseconds());
                } else deadline = .none;
            }
        } else {
            if (child.tryWait() != null) break;
            if (deadline.toDurationFromNow(io)) |left| {
                if (left.raw.nanoseconds <= 0) {
                    if (killed) {
                        child.signal(.KILL);
                        deadline = .none;
                    } else {
                        killed = true;
                        child.signal(.TERM);
                        deadline = deadlineIn(io, exec_kill.toMilliseconds());
                    }
                }
            }
            try io.sleep(.fromMilliseconds(5), .awake);
        }
    }
    readers.checkAnyError() catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.OutOfMemory => return error.OutOfMemory,
        else => {},
    };
    const stdout = try util.utf8Lossy(arena, kept[0].items);
    const stderr = try util.utf8Lossy(arena, kept[1].items);
    const code = proc.exitCode(child.tryWait().?);
    // The command may have ended with 0 before what is over the limit was read: nothing was left to stop then.
    if (code == 0 and !killed and !too_much) return .{ .ok = .{ .stdout = stdout, .stderr = stderr } };
    const why = if (too_much)
        "output too large"
    else if (killed)
        "stopped (took too long or was aborted)"
    else if (code) |c|
        try std.fmt.allocPrint(arena, "exit code {d}", .{c})
    else
        "exit code null";
    return .{ .err = .{
        .message = try std.fmt.allocPrint(arena, "Command failed: {s} {s} ({s})\n{s}", .{ command, try std.mem.join(arena, " ", args), why, stderr }),
        .code = if (code) |c| .{ .number = c } else null,
        .killed = killed,
        .stdout = stdout,
        .stderr = stderr,
    } };
}

/// How old a stored answer may be when the asker does not say (seconds), and at most.
const max_age_seconds_default: i64 = 30;
const max_age_limit_seconds: i64 = 600;
const timeout_ms_default: i64 = 30_000;
const max_timeout_ms: i64 = 120_000;
const max_buffer_default: i64 = 8 * 1024 * 1024;
const max_buffer_limit: i64 = 32 * 1024 * 1024;
/// Answers kept, at most (the oldest go first).
const max_stored: usize = 500;
const max_stored_bytes: usize = 64 * 1024 * 1024;
/// The tag of answers whose repository is not known: any write drops them.
const any_repo = "";

const read_repo = "ctx.github.write: give the repository it changes as repo (owner/name)";

/// What a daemon part asks gh for (GitHubAsk).
pub const Ask = struct {
    args: []const []const u8 = &.{},
    repo: ?[]const u8 = null,
    max_age_seconds: ?p.Int = null,
    timeout_ms: ?p.Int = null,
    max_buffer: ?p.Int = null,
};

/// A limit of a `github` ask as a plugin gave it, unchecked: as the protocol's Int reads it, a number past the range of
/// i64 as the nearest end of it (the limit's bound), anything else that is no number as not given.
pub fn askLimit(v: ?json.Value) ?p.Int {
    const given = v orelse return null;
    if (proto_int.fromJson(given)) |i| return i;
    const n: f64 = switch (given) {
        .uint => |u| @floatFromInt(u),
        .float => |f| f,
        else => return null,
    };
    if (std.math.isNan(n)) return 0;
    return if (n < 0) std.math.minInt(i64) else std.math.maxInt(i64);
}

fn clamp(v: ?p.Int, min: i64, max: i64, fallback: i64) i64 {
    return if (v) |x| std.math.clamp(x, min, max) else fallback;
}

/// The time and the output limits gh is run with.
pub const Limits = struct { timeout_ms: i64, max_buffer: usize };

fn limitsOf(ask: Ask) Limits {
    return .{
        .timeout_ms = clamp(ask.timeout_ms, 1000, max_timeout_ms, timeout_ms_default),
        .max_buffer = @intCast(clamp(ask.max_buffer, 1024, max_buffer_limit, max_buffer_default)),
    };
}

pub fn lower(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < s.len) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const c: ?u21 = if (i + n <= s.len) std.unicode.utf8Decode(s[i..][0..n]) catch null else null;
        if (c == null or c.? < 0x80) {
            try out.append(arena, std.ascii.toLower(s[i]));
            i += 1;
            continue;
        }
        var buf: [4]u8 = undefined;
        const len = std.unicode.utf8Encode(@intCast(gs_char_lower(c.?)), &buf) catch 0;
        try out.appendSlice(arena, buf[0..len]);
        i += n;
    }
    return out.items;
}

extern fn gs_char_lower(c: u32) u32;

/// "owner/name" in lower case, from owner/name, HOST/owner/name or a URL of the repository; none otherwise.
pub fn repoKey(arena: Allocator, given: ?[]const u8) Allocator.Error!?[]const u8 {
    var s = try lower(arena, common.trim(given orelse return null));
    if (std.mem.find(u8, s, "://")) |i| {
        const scheme = for (s[0..i]) |c| {
            if (!std.ascii.isLower(c)) break false;
        } else i > 0;
        if (scheme) s = s[i + 3 ..];
    }
    if (std.mem.endsWith(u8, s, ".git")) s = s[0 .. s.len - 4];
    var owner: ?[]const u8 = null;
    var name: ?[]const u8 = null;
    var it = std.mem.tokenizeScalar(u8, s, '/');
    while (it.next()) |part| {
        owner = name;
        name = part;
    }
    if (owner == null) return null;
    return try std.fmt.allocPrint(arena, "{s}/{s}", .{ owner.?, name.? });
}

/// The repository gh's arguments name: --repo / -R, or the path of `gh api repos/<owner>/<name>/…`.
pub fn repoOfArgs(arena: Allocator, args: []const []const u8) Allocator.Error!?[]const u8 {
    for (args, 0..) |a, i| {
        if (std.mem.eql(u8, a, "--repo") or std.mem.eql(u8, a, "-R")) return repoKey(arena, if (i + 1 < args.len) args[i + 1] else null);
        if (std.mem.cutPrefix(u8, a, "--repo=")) |r| return repoKey(arena, r);
        if (std.mem.cutPrefix(u8, a, "-R")) |r| if (r.len != 0) return repoKey(arena, r);
    }
    if (args.len > 0 and std.mem.eql(u8, args[0], "api")) {
        for (args[1..]) |a| {
            const path = std.mem.cutPrefix(u8, a, "/") orelse a;
            const rest = std.mem.cutPrefix(u8, path, "repos/") orelse continue;
            var parts = std.mem.splitAny(u8, rest, "/?#");
            const owner = parts.next() orelse continue;
            const name = parts.next() orelse continue;
            if (owner.len != 0 and name.len != 0) return repoKey(arena, try std.fmt.allocPrint(arena, "{s}/{s}", .{ owner, name }));
        }
    }
    return null;
}

/// What runs gh. `begin` is called as the read is asked for (for the tests), `finish` runs it to its end.
pub const Runner = struct {
    ctx: *anyopaque,
    begin: ?*const fn (ctx: *anyopaque, args: []const []const u8, limits: Limits) usize = null,
    finish: *const fn (ctx: *anyopaque, token: usize, arena: Allocator, io: Io, args: []const []const u8, limits: Limits) error{ OutOfMemory, Canceled }!Answer,
};

pub const Clock = struct {
    ctx: *anyopaque,
    now: *const fn (ctx: *anyopaque) i64,
};

/// One run of gh that several may wait for. Refcounted: the map of what runs, the task, and each that waits.
pub const Flight = struct {
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32),
    done: Io.Event = .unset,
    answer: Answer = .{ .err = .{ .message = "gh: canceled" } },
    args: []const []const u8 = &.{},
    limits: Limits = .{ .timeout_ms = 0, .max_buffer = 0 },
    key: []const u8 = "",
    run_key: []const u8 = "",
    tag: []const u8 = "",
    serial: u64 = 0,
    writes: u64 = 0,
    /// What `Runner.begin` said of it.
    token: usize = 0,

    pub fn release(f: *Flight) void {
        if (f.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = f.arena.child_allocator;
        f.arena.deinit();
        gpa.destroy(f);
    }
};

const Stored = struct { arena: std.heap.ArenaAllocator, tag: []const u8, at: i64, answer: Output, bytes: usize };

/// Runs gh for the plugins' daemon parts. A read is answered from what gh said for the same arguments if that is new
/// enough, and reads asked (with the same limits) while the same one runs wait for it, so gh runs once. A write runs gh,
/// then drops what is kept of its repository (and the answers whose repository is not known): the next read of them runs
/// gh again.
pub const Proxy = struct {
    gpa: Allocator,
    io: Io,
    runner: Runner,
    clock: Clock,
    mutex: Io.Mutex = .init,
    /// In the order they were kept.
    stored: std.array_hash_map.String(Stored) = .empty,
    stored_bytes: usize = 0,
    running: std.StringHashMapUnmanaged(*Flight) = .empty,
    /// Counts the writes per tag: a read that ran across a write of its repository is not kept.
    writes: std.StringHashMapUnmanaged(u64) = .empty,
    serial: u64 = 0,
    group: Io.Group = .init,

    pub fn init(gpa: Allocator, io: Io, runner: Runner, clock: Clock) Proxy {
        return .{ .gpa = gpa, .io = io, .runner = runner, .clock = clock };
    }

    pub fn deinit(x: *Proxy) void {
        x.group.cancel(x.io);
        var running = x.running.valueIterator();
        while (running.next()) |f| f.*.release();
        x.running.deinit(x.gpa);
        while (x.stored.count() > 0) x.dropAt(x.stored.count() - 1);
        x.stored.deinit(x.gpa);
        var writes = x.writes.keyIterator();
        while (writes.next()) |k| x.gpa.free(k.*);
        x.writes.deinit(x.gpa);
    }

    fn dropAt(x: *Proxy, i: usize) void {
        var v = x.stored.values()[i];
        const key = x.stored.keys()[i];
        x.stored_bytes -= v.bytes;
        x.stored.orderedRemoveAt(i);
        x.gpa.free(key);
        v.arena.deinit();
    }

    fn keep(x: *Proxy, key: []const u8, tag: []const u8, answer: Output, now: i64) Allocator.Error!void {
        if (x.stored.getIndex(key)) |i| x.dropAt(i);
        var arena: std.heap.ArenaAllocator = .init(x.gpa);
        errdefer arena.deinit();
        const a = arena.allocator();
        const own: Output = try common.dupe(a, answer);
        const own_tag = try a.dupe(u8, tag);
        const bytes = util.jsLen(own.stdout) + util.jsLen(own.stderr);
        const own_key = try x.gpa.dupe(u8, key);
        errdefer x.gpa.free(own_key);
        try x.stored.put(x.gpa, own_key, .{ .arena = arena, .tag = own_tag, .at = now, .answer = own, .bytes = bytes });
        x.stored_bytes += bytes;
        const old = now - max_age_limit_seconds * 1000;
        while (x.stored.count() > 0) {
            const first = x.stored.values()[0];
            if (first.at >= old and x.stored.count() <= max_stored and x.stored_bytes <= max_stored_bytes) break;
            x.dropAt(0);
        }
    }

    fn forget(x: *Proxy, repo: []const u8) void {
        var i: usize = 0;
        while (i < x.stored.count()) {
            const tag = x.stored.values()[i].tag;
            if (std.mem.eql(u8, tag, repo) or std.mem.eql(u8, tag, any_repo)) x.dropAt(i) else i += 1;
        }
        // Removing while iterating: start over after each.
        again: while (true) {
            var it = x.running.iterator();
            while (it.next()) |e| {
                const f = e.value_ptr.*;
                if (std.mem.eql(u8, f.tag, repo) or std.mem.eql(u8, f.tag, any_repo)) {
                    x.running.removeByPtr(e.key_ptr);
                    f.release();
                    continue :again;
                }
            }
            break;
        }
        for ([_][]const u8{ repo, any_repo }) |tag| {
            const got = x.writes.getOrPut(x.gpa, tag) catch continue;
            if (!got.found_existing) {
                got.key_ptr.* = x.gpa.dupe(u8, tag) catch {
                    x.writes.removeByPtr(got.key_ptr);
                    continue;
                };
                got.value_ptr.* = 0;
            }
            got.value_ptr.* += 1;
        }
    }

    fn newFlight(x: *Proxy, refs: u32) Allocator.Error!*Flight {
        const f = try x.gpa.create(Flight);
        f.* = .{ .arena = .init(x.gpa), .refs = .init(refs) };
        return f;
    }

    /// Asks gh for a read: starts it, joins one that runs, or finds what is kept. `take` (or `release`) what is returned.
    pub fn read(x: *Proxy, ask: Ask) error{ OutOfMemory, Canceled }!*Flight {
        var scratch: std.heap.ArenaAllocator = .init(x.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        // Each argument with its length, so that no two lists of them read the same.
        var key: std.ArrayList(u8) = .empty;
        for (ask.args) |arg| try key.print(a, "{d}:{s}", .{ arg.len, arg });
        const tag = try repoKey(a, ask.repo) orelse try repoOfArgs(a, ask.args) orelse any_repo;
        const max_age = clamp(ask.max_age_seconds, 0, max_age_limit_seconds, max_age_seconds_default) * 1000;
        const limits = limitsOf(ask);
        // Only reads with the same limits wait for one gh: one that may wait longer must not fail when another's ends.
        const run_key = try std.fmt.allocPrint(a, "{d},{d},{s}", .{ limits.timeout_ms, limits.max_buffer, key.items });

        try x.mutex.lock(x.io);
        defer x.mutex.unlock(x.io);
        if (x.stored.getPtr(key.items)) |hit| {
            if (x.clock.now(x.clock.ctx) - hit.at < max_age) {
                const f = try x.newFlight(1);
                errdefer f.release();
                f.answer = .{ .ok = try common.dupe(f.arena.allocator(), hit.answer) };
                f.done.set(x.io);
                return f;
            }
        }
        if (x.running.get(run_key)) |f| {
            _ = f.refs.fetchAdd(1, .monotonic);
            return f;
        }
        const f = try x.newFlight(1);
        errdefer f.release();
        const fa = f.arena.allocator();
        f.args = try common.dupe(fa, ask.args);
        f.limits = limits;
        f.key = try fa.dupe(u8, key.items);
        f.run_key = try fa.dupe(u8, run_key);
        f.tag = try fa.dupe(u8, tag);
        f.writes = x.writes.get(tag) orelse 0;
        x.serial += 1;
        f.serial = x.serial;
        try x.running.put(x.gpa, f.run_key, f);
        _ = f.refs.fetchAdd(2, .monotonic);
        const token = if (x.runner.begin) |begin| begin(x.runner.ctx, f.args, limits) else 0;
        f.token = token;
        // Run to the end even when the one who asked first is gone: the others wait for it, and it is kept.
        x.group.concurrent(x.io, land, .{ x, f, token }) catch {
            _ = x.running.remove(f.run_key);
            f.release();
            f.release();
            f.answer = .{ .err = .{ .message = "gh: it cannot be run now" } };
            f.done.set(x.io);
        };
        return f;
    }

    fn land(x: *Proxy, f: *Flight, token: usize) void {
        defer f.release();
        const answer: ?Answer = x.runner.finish(x.runner.ctx, token, f.arena.allocator(), x.io, f.args, f.limits) catch null;
        {
            x.mutex.lockUncancelable(x.io);
            defer x.mutex.unlock(x.io);
            if (answer) |got| {
                f.answer = got;
                if (got == .ok and (x.writes.get(f.tag) orelse 0) == f.writes) {
                    x.keep(f.key, f.tag, got.ok, x.clock.now(x.clock.ctx)) catch {};
                }
            }
            if (x.running.get(f.run_key)) |r| if (r.serial == f.serial) {
                _ = x.running.remove(f.run_key);
                f.release();
            };
        }
        f.done.set(x.io);
    }

    /// Waits for what `read` returned, and releases it. In `arena`.
    pub fn take(x: *Proxy, arena: Allocator, f: *Flight) error{ OutOfMemory, Canceled }!Answer {
        defer f.release();
        try f.done.wait(x.io);
        return common.dupe(arena, f.answer);
    }

    pub fn write(x: *Proxy, arena: Allocator, ask: Ask) error{ OutOfMemory, Canceled }!Answer {
        const repo = try repoKey(arena, ask.repo) orelse return .{ .err = .{ .message = read_repo } };
        const limits = limitsOf(ask);
        const token = if (x.runner.begin) |begin| begin(x.runner.ctx, ask.args, limits) else 0;
        const answer = x.runner.finish(x.runner.ctx, token, arena, x.io, ask.args, limits);
        // Also when gh failed: it may have changed part of what it was asked to.
        x.mutex.lockUncancelable(x.io);
        defer x.mutex.unlock(x.io);
        x.forget(repo);
        return answer;
    }
};

/// The runner of the gh at `bin`.
pub const GhRunner = struct {
    bin: []const u8,

    pub fn runner(g: *GhRunner) Runner {
        return .{ .ctx = g, .finish = run };
    }

    fn run(ctx: *anyopaque, _: usize, arena: Allocator, io: Io, args: []const []const u8, limits: Limits) error{ OutOfMemory, Canceled }!Answer {
        const g: *GhRunner = @ptrCast(@alignCast(ctx));
        return exec(arena, io, g.bin, args, limits.timeout_ms, limits.max_buffer);
    }
};

var no_context: u8 = 0;

fn wallClock(_: *anyopaque) i64 {
    return util.nowMs();
}

pub const system_clock: Clock = .{ .ctx = &no_context, .now = wallClock };

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "repositories as github ts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("owner/name", (try repoKey(a, "Owner/Name")).?);
    try testing.expectEqualStrings("o/n", (try repoKey(a, "https://github.com/o/n.git")).?);
    try testing.expectEqualStrings("o/n", (try repoKey(a, "github.com/o/n")).?);
    try testing.expectEqual(@as(?[]const u8, null), try repoKey(a, "n"));
    for ([_][]const []const u8{ &.{ "pr", "list", "-R", "a/b" }, &.{ "pr", "list", "--repo=a/b" }, &.{ "pr", "list", "-Ra/b" }, &.{ "api", "/repos/A/B/pulls?x=1" } }) |args| {
        try testing.expectEqualStrings("a/b", (try repoOfArgs(a, args)).?);
    }
    try testing.expectEqual(@as(?[]const u8, null), try repoOfArgs(a, &.{ "api", "graphql" }));
}

/// A gh for the tests: it says what it was asked to run, and answers "<args> #<run>" when the test lets it.
const Fake = struct {
    const Run = struct { args: []const u8, limits: Limits, go: Io.Event = .unset };

    arena: std.heap.ArenaAllocator,
    runs: std.ArrayList(*Run) = .empty,
    clock: i64 = 0,
    /// Answer without waiting for the test.
    free: bool = false,
    proxy: Proxy = undefined,

    fn start(free: bool) !*Fake {
        const f = try testing.allocator.create(Fake);
        f.* = .{ .arena = .init(testing.allocator), .free = free };
        f.proxy = .init(testing.allocator, testing.io, .{ .ctx = f, .begin = begin, .finish = finish }, .{ .ctx = f, .now = now });
        return f;
    }

    fn stop(f: *Fake) void {
        f.proxy.deinit();
        f.arena.deinit();
        testing.allocator.destroy(f);
    }

    fn now(ctx: *anyopaque) i64 {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        return @atomicLoad(i64, &f.clock, .seq_cst);
    }

    fn pass(f: *Fake, ms: i64) void {
        _ = @atomicRmw(i64, &f.clock, .Add, ms, .seq_cst);
    }

    fn begin(ctx: *anyopaque, args: []const []const u8, limits: Limits) usize {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        const a = f.arena.allocator();
        const run = a.create(Run) catch @panic("memory");
        run.* = .{ .args = std.mem.join(a, " ", args) catch @panic("memory"), .limits = limits };
        if (f.free) run.go.set(testing.io);
        f.runs.append(a, run) catch @panic("memory");
        return f.runs.items.len - 1;
    }

    fn finish(ctx: *anyopaque, token: usize, arena: Allocator, io: Io, _: []const []const u8, _: Limits) error{ OutOfMemory, Canceled }!Answer {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        const run = f.runs.items[token];
        try run.go.wait(io);
        return .{ .ok = .{ .stdout = try std.fmt.allocPrint(arena, "{s} #{d}", .{ run.args, token + 1 }) } };
    }

    /// The flights started and not yet waited for.
    fn later(f: *Fake, ask: Ask) !void {
        (try f.proxy.read(ask)).release();
    }

    fn answer(f: *Fake, i: usize) void {
        f.runs.items[i].go.set(testing.io);
    }

    fn said(f: *Fake, ask: Ask) ![]const u8 {
        const a = f.arena.allocator();
        return (try f.proxy.take(a, try f.proxy.read(ask))).ok.stdout;
    }

    fn ran(f: *Fake) usize {
        return f.runs.items.len;
    }

    /// Lets the tasks that keep gh's answers run.
    fn settle(f: *Fake) !void {
        while (true) {
            try f.proxy.mutex.lock(testing.io);
            var waiting = false;
            var it = f.proxy.running.valueIterator();
            while (it.next()) |flight| {
                if (f.runs.items[flight.*.token].go.isSet()) waiting = true;
            }
            f.proxy.mutex.unlock(testing.io);
            if (!waiting) return;
            try testing.io.sleep(.fromMilliseconds(1), .awake);
        }
    }
};

const list_args = [_][]const u8{ "pr", "list", "-R", "o/n" };

test "reads are kept and shared" {
    const f = try Fake.start(false);
    defer f.stop();
    const a = f.arena.allocator();
    const one = try f.proxy.read(.{ .args = &list_args });
    const two = try f.proxy.read(.{ .args = &list_args });
    f.answer(0);
    try testing.expectEqualStrings("pr list -R o/n #1", (try f.proxy.take(a, one)).ok.stdout);
    try testing.expectEqualStrings("pr list -R o/n #1", (try f.proxy.take(a, two)).ok.stdout);
    try testing.expectEqual(@as(usize, 1), f.ran());
    f.free = true;
    // New enough: from what was kept.
    f.pass(29_000);
    try testing.expectEqualStrings("pr list -R o/n #1", try f.said(.{ .args = &list_args }));
    // Too old for the default 30 s, not for one that allows 60.
    f.pass(2000);
    try testing.expectEqualStrings("pr list -R o/n #1", try f.said(.{ .args = &list_args, .max_age_seconds = 60 }));
    try testing.expectEqualStrings("pr list -R o/n #2", try f.said(.{ .args = &list_args }));
}

test "a write drops what is kept of its repository" {
    const f = try Fake.start(true);
    defer f.stop();
    const a = f.arena.allocator();
    const other = [_][]const u8{ "pr", "list", "-R", "o/other" };
    _ = try f.said(.{ .args = &list_args });
    _ = try f.said(.{ .args = &other });
    _ = try f.said(.{ .args = &.{ "api", "graphql" } });
    try testing.expectEqual(@as(usize, 3), f.ran());
    const no_repo = (try f.proxy.write(a, .{ .args = &.{ "pr", "merge" } })).err;
    try testing.expectEqualStrings(read_repo, no_repo.message);
    try testing.expect(no_repo.code == null and no_repo.killed == null);
    _ = try f.proxy.write(a, .{ .args = &.{ "pr", "merge", "1" }, .repo = "O/N" });
    try testing.expectEqual(@as(usize, 4), f.ran());
    // Its repository and the unknown one run again; the other is kept.
    _ = try f.said(.{ .args = &list_args });
    _ = try f.said(.{ .args = &.{ "api", "graphql" } });
    _ = try f.said(.{ .args = &other });
    try testing.expectEqual(@as(usize, 6), f.ran());
}

// github.test.ts:54
test "a read with other limits does not wait for gh run with anothers" {
    const f = try Fake.start(false);
    defer f.stop();
    const list = [_][]const u8{ "pr", "list", "--repo", "o/n" };
    try f.later(.{ .args = &list, .timeout_ms = 1000 });
    try f.later(.{ .args = &list, .timeout_ms = 120_000 });
    try f.later(.{ .args = &list, .max_buffer = 1024 });
    // The same limits, given or not, still run gh once.
    try f.later(.{ .args = &list });
    try f.later(.{ .args = &list, .timeout_ms = 30_000 });
    const mb8 = 8 * 1024 * 1024;
    const want = [_]Limits{ .{ .timeout_ms = 1000, .max_buffer = mb8 }, .{ .timeout_ms = 120_000, .max_buffer = mb8 }, .{ .timeout_ms = 30_000, .max_buffer = 1024 }, .{ .timeout_ms = 30_000, .max_buffer = mb8 } };
    try testing.expectEqual(want.len, f.ran());
    for (want, f.runs.items) |w, r| try testing.expectEqual(w, r.limits);
}

// github.test.ts:74
test "the limits a plugin gives with a fraction are rounded to whole numbers" {
    const f = try Fake.start(false);
    defer f.stop();
    const list = [_][]const u8{ "pr", "list", "--repo", "o/n" };
    try f.later(.{ .args = &list, .timeout_ms = askLimit(.{ .float = 1500.4 }), .max_buffer = askLimit(.{ .float = 2048.5 }) });
    try testing.expectEqual(Limits{ .timeout_ms = 1500, .max_buffer = 2049 }, f.runs.items[0].limits);
    // The same limits as whole numbers wait for the same gh.
    try f.later(.{ .args = &list, .timeout_ms = 1500, .max_buffer = 2049 });
    try testing.expectEqual(@as(usize, 1), f.ran());
    f.answer(0);
    try f.settle();
    // 0.4 seconds is 0 (gh runs again), 9.6 is 10.
    try f.later(.{ .args = &list, .max_age_seconds = askLimit(.{ .float = 0.4 }) });
    try testing.expectEqual(@as(usize, 2), f.ran());
    f.answer(1);
    try f.settle();
    f.pass(9_800);
    try f.later(.{ .args = &list, .max_age_seconds = askLimit(.{ .float = 9.6 }) });
    try testing.expectEqual(@as(usize, 2), f.ran());
}

/// The ask of a `github` line of a daemon part with these limits.
fn askOfLine(a: Allocator, limits: []const u8) !Ask {
    const v = try json.parse(a, limits);
    return .{
        .args = &.{ "pr", "list", "--repo", "o/n" },
        .max_age_seconds = askLimit(v.get("maxAgeSeconds")),
        .timeout_ms = askLimit(v.get("timeoutMs")),
        .max_buffer = askLimit(v.get("maxBuffer")),
    };
}

// As github.ts's clamp: a limit that is no number is as not given, and a number past the range of i64 is as the nearest
// end of it (so at the limit's bound).
test "the limits a plugin gives that are no number or too large are the default or the bound" {
    const f = try Fake.start(false);
    defer f.stop();
    const a = f.arena.allocator();
    const mb8 = 8 * 1024 * 1024;
    try f.later(try askOfLine(a, "{\"timeoutMs\":\"1000\",\"maxBuffer\":true}"));
    try f.later(try askOfLine(a, "{\"timeoutMs\":1e20,\"maxBuffer\":-1e20}"));
    try f.later(try askOfLine(a, "{\"timeoutMs\":-1e20,\"maxBuffer\":18446744073709551615}"));
    try f.later(try askOfLine(a, "{\"timeoutMs\":[1000],\"maxBuffer\":{\"n\":1}}"));
    const want = [_]Limits{ .{ .timeout_ms = 30_000, .max_buffer = mb8 }, .{ .timeout_ms = 120_000, .max_buffer = 1024 }, .{ .timeout_ms = 1000, .max_buffer = 32 * 1024 * 1024 } };
    try testing.expectEqual(want.len, f.ran());
    for (want, f.runs.items) |w, r| try testing.expectEqual(w, r.limits);
    f.answer(0);
    try f.settle();
    // 100 s on: 1e20 seconds is at most 600 (kept), "1000" is the default 30 (gh runs again).
    f.pass(100_000);
    try f.later(try askOfLine(a, "{\"maxAgeSeconds\":1e20}"));
    try testing.expectEqual(@as(usize, 3), f.ran());
    try f.later(try askOfLine(a, "{\"maxAgeSeconds\":\"1000\"}"));
    try testing.expectEqual(@as(usize, 4), f.ran());
}

const Writing = struct {
    fake: *Fake,
    ask: Ask,
    failed: bool = false,

    fn run(w: *Writing) void {
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        _ = w.fake.proxy.write(arena.allocator(), w.ask) catch {
            w.failed = true;
        };
    }
};

// github.test.ts:94
test "a write drops what is kept of its repository and a read that ran across it is not kept" {
    const f = try Fake.start(false);
    defer f.stop();
    const a = f.arena.allocator();
    const pulls = [_][]const u8{ "pr", "list", "--repo", "o/n" };
    const issue = [_][]const u8{ "api", "repos/o/n/issues/1" };
    const other = [_][]const u8{ "pr", "list", "-R", "o/other" };
    const search = [_][]const u8{ "search", "prs", "--author", "@me" };
    const all = [_][]const []const u8{ &pulls, &issue, &other, &search };
    for (all) |args| try f.later(.{ .args = args });
    for (0..4) |i| f.answer(i);
    try f.settle();
    try testing.expectEqual(@as(usize, 4), f.ran());

    // Asked before the write ends: what gh says may be from before it.
    try f.later(.{ .args = &pulls, .max_age_seconds = 0 });
    var writing: Writing = .{ .fake = f, .ask = .{ .args = &.{ "issue", "edit", "1", "--repo", "o/n", "--add-assignee", "@me" }, .repo = "o/n" } };
    var future = try testing.io.concurrent(Writing.run, .{&writing});
    while (f.ran() < 6) try testing.io.sleep(.fromMilliseconds(1), .awake);
    f.answer(5);
    future.await(testing.io);
    try testing.expect(!writing.failed);
    f.answer(4);
    try f.settle();

    const before = f.ran();
    for (all) |args| try f.later(.{ .args = args });
    // o/n and the search (its repository is not known) run gh again; o/other is answered from what was kept.
    try testing.expectEqual(before + 3, f.ran());
    for ([_][]const []const u8{ &pulls, &issue, &search }, f.runs.items[before..]) |args, run| {
        try testing.expectEqualStrings(try std.mem.join(a, " ", args), run.args);
    }
    const e = (try f.proxy.write(a, .{ .args = &.{ "issue", "comment", "1" } })).err;
    try testing.expect(std.mem.find(u8, e.message, "repo") != null);
}

test "exec fails as exec ts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    const ok = (try exec(a, io, "sh", &.{ "-c", "printf out; printf err >&2" }, 5000, 1024)).ok;
    try testing.expectEqualStrings("out", ok.stdout);
    try testing.expectEqualStrings("err", ok.stderr);
    var e = (try exec(a, io, "sh", &.{ "-c", "echo no >&2; exit 3" }, 5000, 1024)).err;
    try testing.expectEqualStrings("Command failed: sh -c echo no >&2; exit 3 (exit code 3)\nno\n", e.message);
    try testing.expectEqual(@as(i64, 3), e.code.?.number);
    try testing.expectEqual(@as(?bool, false), e.killed);
    e = (try exec(a, io, "gasho-no-such-command", &.{}, 5000, 1024)).err;
    try testing.expectEqualStrings("gasho-no-such-command: spawn gasho-no-such-command ENOENT", e.message);
    try testing.expectEqualStrings("ENOENT", e.code.?.name);
    e = (try exec(a, io, "sleep", &.{"5"}, 100, 1024)).err;
    try testing.expect(std.mem.endsWith(u8, e.message, "(stopped (took too long or was aborted))\n"));
    try testing.expectEqual(@as(?bool, true), e.killed);
    e = (try exec(a, io, "sh", &.{ "-c", "yes | head -c 100000" }, 5000, 10)).err;
    try t.expectContains(e.message, "(output too large)");
}

// The end of sh is known before what it left behind writes: `$$` is there until exec has waited for it.
test "output over the limit fails also when the command has ended with 0 before it is read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const late = [_][]const u8{ "-c", "(while kill -0 $$ 2>/dev/null; do sleep 0.05; done; head -c 100 /dev/zero) & exit 0" };
    // `$$` is there until exec has reaped sh, which it does when it looks whether to stop it.
    const e = (try exec(a, testing.io, "/bin/sh", &late, 10_000, 99)).err;
    try t.expectContains(e.message, "(output too large)");
    try testing.expectEqual(@as(i64, 0), e.code.?.number);
    try testing.expectEqual(@as(?bool, false), e.killed);
    // Up to the limit, all of it is there.
    const ok = (try exec(a, testing.io, "/bin/sh", &late, 10_000, 100)).ok;
    try testing.expectEqual(@as(usize, 100), ok.stdout.len);
}

// plugins.test.ts:524
test "a command that takes too long is stopped with the processes it started and says so" {
    var env = try t.Env.init("gasho-exec-");
    defer env.deinit();
    const a = env.arena.allocator();
    const pid_file = try env.path("pid");
    // Long enough for sh to write the pid on a busy machine.
    const script = try std.fmt.allocPrint(a, "sleep 60 & echo $! > \"{s}\"; wait", .{pid_file});
    const e = (try exec(a, env.io, "/bin/sh", &.{ "-c", script }, 2000, 1024)).err;
    try testing.expect(std.mem.startsWith(u8, e.message, "Command failed: /bin/sh -c "));
    try t.expectContains(e.message, " (stopped (took too long or was aborted))");
    try testing.expectEqual(@as(?bool, true), e.killed);
    const pid = try std.fmt.parseInt(std.c.pid_t, common.trim(try env.read("pid")), 10);
    // kill(2) with no signal only asks whether the process is there.
    for (0..200) |_| {
        if (std.c.kill(pid, @fromBackingInt(0)) != 0) return;
        try env.io.sleep(.fromMilliseconds(50), .awake);
    }
    return error.StillAlive;
}

// plugins.test.ts:554. Only what gh is run with: the commands of ctx.exec are run by the plugin SDK in the daemon
// part's own process now, not by gasho-daemon.
test "a command runs where it is told never asked anything by gh or git and only with arguments as strings" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const said = (try exec(arena.allocator(), testing.io, "/bin/sh", &.{ "-c", "echo \"$GH_PROMPT_DISABLED $GIT_TERMINAL_PROMPT $NO_COLOR\"" }, 5000, 1024)).ok;
    try testing.expectEqualStrings("1 0 1\n", said.stdout);
}
