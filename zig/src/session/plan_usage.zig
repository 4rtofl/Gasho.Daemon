// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The Claude.ai plan's usage limits (plan-usage.ts), read through Claude Code as its /usage reads them, for the footer
//! of Gasho's session screen (usage.get). A Claude Code started with -p and stream-json input answers the Agent SDK's
//! control request get_usage with them, without any message to the model (no tokens used). Unlike the status line's
//! rate_limits (SessionInfo.limits), they hold the weekly limits of single models (Fable, …).
//!
//! It runs in a folder of its own inside the plugins' data folder, where gasho-daemon does not take a Claude Code for a
//! session. get_usage is experimental: only the fields read here are relied on, and an answer without them is "could
//! not read", so that the screen falls back to what the status line reported.
//!
//! `runClaude` also serves the other short runs of Claude Code (a turn's title).

const std = @import("std");
const Io = std.Io;
const File = Io.File;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");

/// The two requests, a line each: the SDK's handshake, then get_usage without the scan of local transcripts.
const INIT = "{\"type\":\"control_request\",\"request_id\":\"init\",\"request\":{\"subtype\":\"initialize\"}}";
const USAGE = "{\"type\":\"control_request\",\"request_id\":\"usage\",\"request\":{\"subtype\":\"get_usage\",\"skip_behaviors\":true}}";

/// Claude Code's arguments. Its hooks are off: else the SessionStart and SessionEnd hooks of the person's settings and
/// plugins would run at every read. --bare would not read Claude Code's login (OAuth).
const ARGS = [_][]const u8{
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--settings",
    "{\"disableAllHooks\":true}",
};

/// A result is told again for this long: get_usage starts a Claude Code, and the limits change slowly.
const KEEP_MS: i64 = 30_000;
/// How long Claude Code may take to answer: a few seconds on a Mac at rest, up to a minute on one under heavy load.
const RUN: Io.Duration = .fromSeconds(90);
/// After SIGTERM, Claude Code gets this long before SIGKILL.
const KILL: Io.Duration = .fromSeconds(5);
/// The most of its stderr that is kept.
const STDERR_MAX: usize = 64 * 1024;

/// The logins gasho-daemon's own environment may hold, which a process for an API connection must not take
/// (accounts/api.rs OTHER_LOGINS).
const OTHER_LOGINS = [_][]const u8{ "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN" };

fn windowOf(v: ?json.Value) ?protocol.PlanUsageWindow {
    const w = v orelse return null;
    if (w != .object) return null;
    const percent = json.Value.asFloat(w.get("utilization")) orelse return null;
    if (!std.math.isFinite(percent)) return null;
    const resets_at = if (json.Value.asString(w.get("resets_at"))) |s| js.dateParse(s) else null;
    return .{ .percent = percent, .resets_at = resets_at };
}

/// The answer to get_usage, if this line of what Claude Code printed (stream-json: a message per line) is it.
fn answerOf(arena: Allocator, line: []const u8) Allocator.Error!?json.Value {
    if (std.mem.find(u8, line, "\"usage\"") == null) return null;
    const m = json.parse(arena, line) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const res = m.get("response") orelse return null;
    const is = std.mem.eql(u8, json.Value.asString(m.get("type")) orelse "", "control_response") and
        std.mem.eql(u8, json.Value.asString(res.get("request_id")) orelse "", "usage");
    return if (is) res else null;
}

fn isUsageAnswer(arena: Allocator, line: []const u8) bool {
    return (answerOf(arena, line) catch null) != null;
}

/// The first `max` UTF-16 code units of a text; a character cut in half becomes U+FFFD (from_utf16_lossy).
fn takeUtf16(arena: Allocator, s: []const u8, max: usize) Allocator.Error![]const u8 {
    var units: usize = 0;
    var i: usize = 0;
    while (i < s.len and units < max) {
        const n = std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
        const u: usize = if (n == 4) 2 else 1;
        if (units + u > max) return std.fmt.allocPrint(arena, "{s}\u{fffd}", .{s[0..i]});
        units += u;
        i += n;
    }
    return s[0..@min(i, s.len)];
}

/// The limits in what Claude Code printed, or why there are none (in words for the person, in `why`). The result points
/// into `arena`.
pub fn usageOf(arena: Allocator, stdout: []const u8, now: i64, why: *Why) error{ Failed, OutOfMemory }!protocol.PlanUsage {
    var lines = std.mem.splitScalar(u8, stdout, '\n');
    while (lines.next()) |line| {
        const res = try answerOf(arena, line) orelse continue;
        if (!std.mem.eql(u8, json.Value.asString(res.get("subtype")) orelse "", "success")) {
            const text = if (json.Value.asString(res.get("error"))) |e|
                try takeUtf16(arena, e, 200)
            else
                "Claude Code がエラーを返しました";
            return why.fail(arena, "使用量の上限を読めませんでした（{s}）。", .{text});
        }
        const r = res.get("response") orelse json.Value.null;
        if (json.Value.asBool(r.get("rate_limits_available")) == false) {
            return .{ .at = now, .available = false, .models = &.{} };
        }
        const rl: json.Value = rl: {
            if (r.get("rate_limits")) |v| if (v == .object or v == .array) break :rl v;
            return why.fail(arena, "使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。", .{});
        };
        const five_hour = windowOf(rl.get("five_hour"));
        const seven_day = windowOf(rl.get("seven_day"));
        // /usage shows the Sonnet week on these plans only, and when the plan is not known.
        const plan = r.get("subscription_type") orelse json.Value.null;
        const sonnet_plan = plan == .null or (plan == .string and (std.mem.eql(u8, plan.string, "max") or std.mem.eql(u8, plan.string, "team")));
        const seven_day_sonnet = if (sonnet_plan) windowOf(rl.get("seven_day_sonnet")) else null;
        var models: std.ArrayList(protocol.PlanUsageModelsItem) = .empty;
        for (json.Value.asArray(rl.get("model_scoped")) orelse &.{}) |s| {
            const display = json.Value.asString(s.get("display_name")) orelse continue;
            const name = js.trim(display);
            if (name.len == 0) continue;
            const w = windowOf(s) orelse continue;
            try models.append(arena, .{ .name = try takeUtf16(arena, name, 40), .percent = w.percent, .resets_at = w.resets_at });
        }
        if (five_hour == null and seven_day == null and seven_day_sonnet == null and models.items.len == 0) {
            return why.fail(arena, "使用量の上限を読めませんでした（答えに上限がありませんでした）。", .{});
        }
        return .{
            .at = now,
            .available = true,
            .five_hour = five_hour,
            .seven_day = seven_day,
            .seven_day_sonnet = seven_day_sonnet,
            .models = models.items,
        };
    }
    return why.fail(arena, "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。", .{});
}

/// What a run of Claude Code gave.
pub const Asked = struct {
    /// Its answer (a line of its output), once it printed one.
    answer: ?[]const u8 = null,
    stderr: []const u8 = "",
    /// It had not answered within the time.
    killed: bool = false,
    /// Its exit code once it ended without answering.
    code: ?i32 = null,
    /// The code of the error that kept it from starting ("ENOENT").
    spawn_error: ?[]const u8 = null,
};

/// The name of an error that keeps a command from starting, as Node.js names it.
fn errnoName(e: anyerror) []const u8 {
    return switch (e) {
        error.FileNotFound => "ENOENT",
        error.AccessDenied => "EACCES",
        error.InvalidExe => "ENOEXEC",
        error.NotDir => "ENOTDIR",
        error.IsDir => "EISDIR",
        error.PermissionDenied => "EPERM",
        else => "UNKNOWN",
    };
}

/// What a run of Claude Code is for: its arguments, what is written on its stdin, and which line of its output is the
/// answer (the arena is for parsing the line).
pub const Ask = struct {
    args: []const []const u8,
    input: []const u8,
    is_answer: *const fn (arena: Allocator, line: []const u8) bool,
};

/// What Claude Code's environment changes of gasho-daemon's.
pub const ClaudeEnv = struct {
    env: []const proc.EnvVar,
    env_remove: []const []const u8,
};

/// Claude Code with gasho-daemon's environment and an account's `env`.
pub fn claudeEnv(arena: Allocator, env: []const util.EnvVar) Allocator.Error!ClaudeEnv {
    var remove: std.ArrayList([]const u8) = .empty;
    // The default account's login, as the sessions have it (not gasho-daemon's own CLAUDE_CONFIG_DIR).
    try remove.append(arena, "CLAUDE_CONFIG_DIR");
    // An API connection's (a turn's title): gasho-daemon's own login would go to its URL.
    for (env) |v| {
        if (std.mem.eql(u8, v[0], "ANTHROPIC_BASE_URL")) {
            try remove.appendSlice(arena, &OTHER_LOGINS);
            break;
        }
    }
    const out = try arena.alloc(proc.EnvVar, env.len);
    for (out, env) |*o, v| o.* = .{ .name = v[0], .value = v[1] };
    return .{ .env = out, .env_remove = remove.items };
}

/// A running Claude Code, owned by the task that reaps it.
const Live = struct {
    gpa: Allocator,
    child: proc.Child,
    stderr_mutex: Io.Mutex = .init,
    stderr: std.ArrayList(u8) = .empty,
    stderr_end: Io.Event = .unset,
    stderr_task: ?Io.Future(void) = null,
    deadline: Io.Timestamp,
    stopped: *Io.Event,

    fn readStderr(l: *Live, io: Io, file: File) void {
        defer l.stderr_end.set(io);
        var buf: [4096]u8 = undefined;
        while (true) {
            const n = file.readStreaming(io, &.{&buf}) catch return;
            if (n == 0) return;
            l.stderr_mutex.lockUncancelable(io);
            defer l.stderr_mutex.unlock(io);
            if (l.stderr.items.len < STDERR_MAX) l.stderr.appendSlice(l.gpa, buf[0..n]) catch {};
        }
    }

    fn remaining(l: *const Live, io: Io) Io.Duration {
        const left = Io.Clock.awake.now(io).durationTo(l.deadline);
        return .{ .nanoseconds = @max(left.nanoseconds, 0) };
    }

    fn destroy(l: *Live, io: Io) void {
        if (l.stderr_task) |*t| t.cancel(io);
        l.child.deinit(io);
        l.stderr.deinit(l.gpa);
        l.gpa.destroy(l);
    }

    fn waitStopped(io: Io, stopped: *Io.Event) Io.Cancelable!void {
        return stopped.wait(io);
    }

    const Ending = union(enum) { ended: Io.Cancelable!?proc.Term, stop: Io.Cancelable!void };

    /// Waits for it to end until the deadline or the stop; whether it ended first.
    fn awaitEnd(l: *Live, io: Io) Io.Cancelable!bool {
        if (l.stopped.isSet()) return false;
        var buffer: [2]Ending = undefined;
        var select: Io.Select(Ending) = .init(io, &buffer);
        defer select.cancelDiscard();
        select.concurrent(.stop, waitStopped, .{ io, l.stopped }) catch return false;
        select.concurrent(.ended, proc.Child.waitTimeout, .{ &l.child, io, l.remaining(io) }) catch return false;
        return switch (try select.await()) {
            .ended => |t| !l.stopped.isSet() and (try t) != null,
            .stop => false,
        };
    }

    /// It is stopped once the time is up or the reader is stopped, also after it has answered; and it is waited for,
    /// not to stay a zombie.
    fn reap(l: *Live, io: Io) Io.Cancelable!void {
        // Canceled: killed with its group at once.
        defer l.destroy(io);
        if (try l.awaitEnd(io)) return;
        l.child.signal(.TERM);
        if (try l.child.waitTimeout(io, KILL) == null) {
            l.child.signal(.KILL);
            _ = l.child.wait(io) catch |e| if (e == error.Canceled) return error.Canceled;
        }
    }
};

/// The answer's line (in `gpa`), or null when the output ends without one.
fn readAnswer(gpa: Allocator, io: Io, file: File, ask: Ask) Io.Cancelable!?[]u8 {
    var reader: proc.LineReader = undefined;
    reader.init(gpa, io, file);
    defer reader.deinit();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    while (true) {
        const line = reader.next() catch |e| {
            if (e == error.Canceled) return error.Canceled;
            return null;
        } orelse return null;
        _ = arena.reset(.retain_capacity);
        if (ask.is_answer(arena.allocator(), line)) return gpa.dupe(u8, line) catch null;
    }
}

const Race = union(enum) {
    line: Io.Cancelable!?[]u8,
    stop: Io.Cancelable!void,
    time: Io.Cancelable!void,
};

/// Waits for the answer, the deadline or the stop.
fn awaitAnswer(arena: Allocator, io: Io, l: *Live, ask: Ask, asked: *Asked) error{ OutOfMemory, Canceled }!void {
    if (l.stopped.isSet()) {
        asked.killed = true;
        return;
    }
    const line: ?[]u8 = line: {
        var buffer: [3]Race = undefined;
        var select: Io.Select(Race) = .init(io, &buffer);
        defer while (select.cancel()) |left| switch (left) {
            .line => |r| if (r catch null) |s| l.gpa.free(s),
            else => {},
        };
        const out = l.child.stdout.?;
        select.concurrent(.stop, Live.waitStopped, .{ io, l.stopped }) catch {
            asked.killed = true;
            return;
        };
        select.concurrent(.time, Io.sleep, .{ io, l.remaining(io), .awake }) catch {
            asked.killed = true;
            return;
        };
        select.concurrent(.line, readAnswer, .{ l.gpa, io, out, ask }) catch {
            asked.killed = true;
            return;
        };
        switch (try select.await()) {
            .line => |r| {
                const got = try r;
                if (l.stopped.isSet()) {
                    if (got) |s| l.gpa.free(s);
                    asked.killed = true;
                    return;
                }
                break :line got;
            },
            .stop, .time => {
                asked.killed = true;
                return;
            },
        }
    };
    if (line) |s| {
        defer l.gpa.free(s);
        asked.answer = try arena.dupe(u8, s);
        return;
    }
    // It ended (or closed its output) without answering.
    if (!try l.awaitEnd(io)) {
        asked.killed = true;
        return;
    }
    if (l.child.term) |t| asked.code = if (proc.exitCode(t)) |c| c else null;
    l.stderr_end.waitTimeout(io, .{ .duration = .{ .raw = .fromMilliseconds(200), .clock = .awake } }) catch |e| {
        if (e == error.Canceled) return error.Canceled;
    };
}

/// Runs Claude Code with `ask.input` on its stdin and gives its answer as soon as it prints it: it takes seconds more
/// to end, which it does by itself once it has answered (its stdin is closed). Its process group gets SIGTERM, then
/// SIGKILL, if it still runs `run` after its start, or when the reader is stopped (`stopped`); the answer is then
/// "killed" at once. The task that waits for it goes into `group`: await it after `stopped` is set.
pub fn runClaude(
    gpa: Allocator,
    arena: Allocator,
    io: Io,
    group: *Io.Group,
    claude: []const u8,
    cwd: []const u8,
    env: []const util.EnvVar,
    ask: Ask,
    run: Io.Duration,
    stopped: *Io.Event,
) error{ OutOfMemory, Canceled }!Asked {
    const changes = try claudeEnv(arena, env);
    const argv = try std.mem.concat(arena, []const u8, &.{ &.{claude}, ask.args });
    var child = proc.spawn(arena, io, .{
        .argv = argv,
        .cwd = cwd,
        .env = changes.env,
        .env_remove = changes.env_remove,
        // A group of its own, so that what it starts is stopped with it.
        .own_group = true,
        .stdin = .pipe,
        .stdout = .pipe,
        .stderr = .pipe,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return .{ .spawn_error = errnoName(e) },
    };
    const l = gpa.create(Live) catch |e| {
        child.deinit(io);
        return e;
    };
    l.* = .{ .gpa = gpa, .child = child, .deadline = Io.Clock.awake.now(io).addDuration(run), .stopped = stopped };
    var handed = false;
    defer if (!handed) l.destroy(io);

    if (l.child.stdin) |stdin| {
        // It may end before it has read all of its stdin.
        stdin.writeStreamingAll(io, ask.input) catch |e| if (e == error.Canceled) return error.Canceled;
    }
    l.child.closeStdin(io);
    l.stderr_task = io.concurrent(Live.readStderr, .{ l, io, l.child.stderr.? }) catch null;

    var asked: Asked = .{};
    try awaitAnswer(arena, io, l, ask, &asked);
    // Closed as tokio drops it once the answer is read.
    if (l.child.stdout) |f| f.close(io);
    l.child.stdout = null;
    {
        l.stderr_mutex.lockUncancelable(io);
        defer l.stderr_mutex.unlock(io);
        asked.stderr = try arena.dupe(u8, try util.utf8Lossy(arena, l.stderr.items));
    }
    handed = true;
    group.concurrent(io, Live.reap, .{ l, io }) catch {
        Live.reap(l, io) catch return error.Canceled;
    };
    return asked;
}

/// Runs Claude Code with the two requests on its stdin and gives its answer to get_usage (see runClaude).
fn askClaude(
    gpa: Allocator,
    arena: Allocator,
    io: Io,
    group: *Io.Group,
    claude: []const u8,
    cwd: []const u8,
    env: []const util.EnvVar,
    run: Io.Duration,
    stopped: *Io.Event,
) error{ OutOfMemory, Canceled }!Asked {
    const ask: Ask = .{ .args = &ARGS, .input = INIT ++ "\n" ++ USAGE ++ "\n", .is_answer = isUsageAnswer };
    return runClaude(gpa, arena, io, group, claude, cwd, env, ask, run, stopped);
}

/// Why Claude Code gave no answer, for the person. In `arena`.
fn failure(arena: Allocator, a: Asked) Allocator.Error![]const u8 {
    if (a.killed) return "使用量の上限を、時間内に読めませんでした。";
    if (a.code == 127 or (a.spawn_error != null and std.mem.eql(u8, a.spawn_error.?, "ENOENT"))) {
        return "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。";
    }
    // The code of the error that kept it from starting, such as EACCES for a file that may not be run.
    if (a.spawn_error) |code| {
        return std.fmt.allocPrint(arena, "Claude Code を起動できませんでした（gasho-daemon の GASHO_CLAUDE_BIN、{s}）。", .{code});
    }
    var lines = std.mem.splitScalar(u8, js.trim(a.stderr), '\n');
    const text = try takeUtf16(arena, lines.first(), 200);
    if (text.len == 0) return "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。";
    return std.fmt.allocPrint(arena, "使用量の上限を読めませんでした（{s}）。", .{text});
}

fn dupeUsage(arena: Allocator, u: protocol.PlanUsage) Allocator.Error!protocol.PlanUsage {
    var out = u;
    const models = try arena.alloc(protocol.PlanUsageModelsItem, u.models.len);
    for (models, u.models) |*m, from| {
        m.* = from;
        m.name = try arena.dupe(u8, from.name);
    }
    out.models = models;
    if (u.account) |a| out.account = try arena.dupe(u8, a);
    return out;
}

/// One read under way, shared by those that ask while it runs.
const Run = struct {
    /// The work and each caller; counted under the reader's mutex.
    refs: usize,
    done: Io.Event = .unset,
    arena: std.heap.ArenaAllocator,
    account: []const u8,
    env: []const util.EnvVar,
    usage: ?protocol.PlanUsage = null,
    err: []const u8 = "使用量の上限を読めませんでした。",
};

const Account = struct {
    arena: std.heap.ArenaAllocator,
    last: ?protocol.PlanUsage = null,
    running: ?*Run = null,
};

/// Reads the limits of each account at most once every KEEP_MS: asks that come while Claude Code is being asked get the
/// same answer, so that several browsers do not start several Claude Codes.
pub const PlanUsageReader = struct {
    gpa: Allocator,
    io: Io,
    /// The time now, in ms (the tests set it).
    now: *const fn () i64 = util.nowMs,
    claude: []u8,
    /// Where Claude Code runs: a folder gasho-daemon does not list sessions of.
    dir: []u8,
    mutex: Io.Mutex = .init,
    /// By account id (accounts.rs).
    accounts: std.StringHashMapUnmanaged(*Account) = .empty,
    /// How long Claude Code may take to answer (`RUN`).
    run: Io.Duration = RUN,
    /// Set when gasho-daemon stops: a read under way, and any later one, ends at once and Claude Code is stopped.
    stopped: Io.Event = .unset,
    reads: Io.Group = .init,
    reapers: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, claude: []const u8, dir: []const u8) Allocator.Error!*PlanUsageReader {
        const r = try gpa.create(PlanUsageReader);
        errdefer gpa.destroy(r);
        const c = try gpa.dupe(u8, claude);
        errdefer gpa.free(c);
        r.* = .{ .gpa = gpa, .io = io, .claude = c, .dir = try gpa.dupe(u8, dir) };
        return r;
    }

    /// Stops what runs and waits for it (Claude Code that ignores SIGTERM takes `KILL`), then frees the reader.
    pub fn destroy(r: *PlanUsageReader) void {
        const io = r.io;
        r.stop();
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        r.reads.await(io) catch {};
        r.reapers.await(io) catch {};
        var it = r.accounts.iterator();
        while (it.next()) |e| {
            r.gpa.free(e.key_ptr.*);
            e.value_ptr.*.arena.deinit();
            r.gpa.destroy(e.value_ptr.*);
        }
        r.accounts.deinit(r.gpa);
        r.gpa.free(r.claude);
        r.gpa.free(r.dir);
        r.gpa.destroy(r);
    }

    /// Stops a read under way (gasho-daemon is stopping).
    pub fn stop(r: *PlanUsageReader) void {
        r.stopped.set(r.io);
    }

    fn accountOf(r: *PlanUsageReader, name: []const u8) Allocator.Error!*Account {
        if (r.accounts.get(name)) |a| return a;
        const a = try r.gpa.create(Account);
        errdefer r.gpa.destroy(a);
        a.* = .{ .arena = .init(r.gpa) };
        const key = try r.gpa.dupe(u8, name);
        errdefer r.gpa.free(key);
        try r.accounts.put(r.gpa, key, a);
        return a;
    }

    fn release(r: *PlanUsageReader, run: *Run) void {
        r.mutex.lockUncancelable(r.io);
        run.refs -= 1;
        const left = run.refs;
        r.mutex.unlock(r.io);
        if (left > 0) return;
        run.arena.deinit();
        r.gpa.destroy(run);
    }

    fn newRun(r: *PlanUsageReader, account: []const u8, env: []const util.EnvVar) Allocator.Error!*Run {
        const run = try r.gpa.create(Run);
        errdefer r.gpa.destroy(run);
        run.* = .{ .refs = 2, .arena = .init(r.gpa), .account = "", .env = &.{} };
        errdefer run.arena.deinit();
        const a = run.arena.allocator();
        run.account = try a.dupe(u8, account);
        const copy = try a.alloc(util.EnvVar, env.len);
        for (copy, env) |*c, v| c.* = .{ try a.dupe(u8, v[0]), try a.dupe(u8, v[1]) };
        run.env = copy;
        return run;
    }

    fn ask(r: *PlanUsageReader, run: *Run) !protocol.PlanUsage {
        const a = run.arena.allocator();
        fs.makeDirs(r.io, r.dir, 0o777) catch |e| {
            log("could not read the plan's usage limits {s}", .{try why_mod.osError(a, e)});
            return error.Failed;
        };
        const asked = try askClaude(r.gpa, a, r.io, &r.reapers, r.claude, r.dir, run.env, r.run, &r.stopped);
        const answer = asked.answer orelse {
            run.err = try failure(a, asked);
            return error.Failed;
        };
        var why: Why = .{};
        var usage = usageOf(a, answer, r.now(), &why) catch |e| {
            if (e == error.Failed) run.err = why.text;
            return e;
        };
        usage.account = run.account;
        return usage;
    }

    fn work(r: *PlanUsageReader, run: *Run) void {
        run.usage = r.ask(run) catch null;
        {
            r.mutex.lockUncancelable(r.io);
            defer r.mutex.unlock(r.io);
            if (r.accounts.get(run.account)) |a| if (a.running == run) {
                a.running = null;
                if (run.usage) |u| {
                    a.last = null;
                    _ = a.arena.reset(.retain_capacity);
                    a.last = dupeUsage(a.arena.allocator(), u) catch null;
                }
            };
        }
        run.done.set(r.io);
        r.release(run);
    }

    /// The limits of the account `account`, read with Claude Code run with `env` besides gasho-daemon's environment
    /// (the account's CLAUDE_CONFIG_DIR), or why they could not be read (in words for the person, in `why`). The result
    /// is in `arena`.
    pub fn read(
        r: *PlanUsageReader,
        arena: Allocator,
        account: []const u8,
        env: []const util.EnvVar,
        why: *Why,
    ) error{ Failed, OutOfMemory, Canceled }!protocol.PlanUsage {
        const io = r.io;
        var start = false;
        const run = run: {
            r.mutex.lockUncancelable(io);
            defer r.mutex.unlock(io);
            const a = try r.accountOf(account);
            if (a.last) |last| if (r.now() - last.at < KEEP_MS) return try dupeUsage(arena, last);
            if (a.running) |running| {
                running.refs += 1;
                break :run running;
            }
            a.running = try r.newRun(account, env);
            start = true;
            break :run a.running.?;
        };
        defer r.release(run);
        if (start) r.reads.concurrent(io, work, .{ r, run }) catch r.work(run);
        try run.done.wait(io);
        if (run.usage) |u| return try dupeUsage(arena, u);
        why.text = try arena.dupe(u8, run.err);
        return error.Failed;
    }
};

// ---- tests ------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn answerLine(a: Allocator, response: []const u8) ![]const u8 {
    return std.fmt.allocPrint(a, "{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"usage\",\"response\":{s}}}}}", .{response});
}

fn parsed(a: Allocator, stdout: []const u8, now: i64) !protocol.PlanUsage {
    var why: Why = .{};
    return usageOf(a, stdout, now, &why);
}

fn expectFails(a: Allocator, stdout: []const u8, expected: []const u8) !void {
    var why: Why = .{};
    try testing.expectError(error.Failed, usageOf(a, stdout, 1, &why));
    try testing.expectEqualStrings(expected, why.text);
}

test "limits of the answer" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const line = try answerLine(a,
        \\{"subscription_type":"max","rate_limits":{"five_hour":{"utilization":12.5,"resets_at":"2026-12-01T10:00:00.123456+00:00"},"seven_day":{"utilization":40},"seven_day_sonnet":{"utilization":3,"resets_at":"nope"},"model_scoped":[{"display_name":" Fable ","utilization":7},{"display_name":"","utilization":1},{"utilization":2}]}}
    );
    const u = try parsed(a, try std.fmt.allocPrint(a, "{{\"type\":\"system\"}}\n{s}\n", .{line}), 5);
    try testing.expectEqual(@as(i64, 5), u.at);
    try testing.expect(u.available);
    try testing.expectEqual(@as(f64, 12.5), u.five_hour.?.percent);
    try testing.expectEqual(@as(?i64, 1_796_119_200_123), u.five_hour.?.resets_at);
    try testing.expectEqual(@as(f64, 40.0), u.seven_day.?.percent);
    try testing.expectEqual(@as(?i64, null), u.seven_day.?.resets_at);
    try testing.expectEqual(@as(f64, 3.0), u.seven_day_sonnet.?.percent);
    try testing.expectEqual(@as(usize, 1), u.models.len);
    try testing.expectEqualStrings("Fable", u.models[0].name);
    // The Sonnet week on the plans /usage shows it for.
    const pro = try answerLine(a, "{\"subscription_type\":\"pro\",\"rate_limits\":{\"seven_day\":{\"utilization\":1},\"seven_day_sonnet\":{\"utilization\":2}}}");
    try testing.expect((try parsed(a, pro, 0)).seven_day_sonnet == null);
    const none = try answerLine(a, "{\"rate_limits_available\":false}");
    try testing.expect(!(try parsed(a, none, 0)).available);
}

test "why not" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try expectFails(a, "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"usage\",\"error\":\"boom\"}}", "使用量の上限を読めませんでした（boom）。");
    try expectFails(a, try answerLine(a, "{\"rate_limits\":null}"), "使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。");
    try expectFails(a, try answerLine(a, "{\"rate_limits\":{}}"), "使用量の上限を読めませんでした（答えに上限がありませんでした）。");
    try expectFails(a, "", "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。");
    const cases = [_]struct { Asked, []const u8 }{
        .{ .{ .spawn_error = "ENOENT" }, "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。" },
        .{ .{ .code = 1, .stderr = "\n  bad login\nmore" }, "使用量の上限を読めませんでした（bad login）。" },
        // plan-usage.test.ts:209.
        .{ .{ .spawn_error = "EACCES" }, "Claude Code を起動できませんでした（gasho-daemon の GASHO_CLAUDE_BIN、EACCES）。" },
        .{ .{ .killed = true }, "使用量の上限を、時間内に読めませんでした。" },
        .{ .{ .code = 0 }, "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。" },
    };
    for (cases) |c| try testing.expectEqualStrings(c[1], try failure(a, c[0]));
}

/// A Claude Code that never answers: it starts a child and writes its own pid and the child's to files of `dir`, and
/// with `stays` it does not end on SIGTERM.
fn silentClaude(a: Allocator, dir: []const u8, stays: bool) ![]const u8 {
    const script = try std.fmt.allocPrint(a, "{s}/claude", .{dir});
    const trap = if (stays) "trap '' TERM\n" else "";
    try util.writeProgram(testing.io, script, try std.fmt.allocPrint(
        a,
        "#!/bin/sh\n{s}echo $$ > '{s}/pid'\nsleep 600 &\necho $! > '{s}/child'\nwait\n",
        .{ trap, dir, dir },
    ));
    return script;
}

fn pidIn(a: Allocator, file: []const u8) !i32 {
    for (0..100) |_| {
        if (fs.readFile(a, testing.io, file)) |s| {
            if (std.fmt.parseInt(i32, std.mem.trim(u8, s, " \n"), 10)) |pid| return pid else |_| {}
        } else |_| {}
        try testing.io.sleep(.fromMilliseconds(20), .awake);
    }
    return error.NoPid;
}

fn alive(pid: i32) bool {
    return proc.alive(pid);
}

fn untilGone(pids: []const i32, within: Io.Duration) !void {
    const end = Io.Clock.awake.now(testing.io).addDuration(within);
    while (true) {
        var any = false;
        for (pids) |p| any = any or alive(p);
        if (!any) return;
        if (Io.Clock.awake.now(testing.io).durationTo(end).nanoseconds <= 0) return error.StillRunning;
        try testing.io.sleep(.fromMilliseconds(50), .awake);
    }
}

// 4rtofl/Gasho.Epic#715
test "an api connection s claude code takes none of gasho daemon s own logins" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const Has = struct {
        fn removed(c: ClaudeEnv, k: []const u8) bool {
            for (c.env_remove) |r| if (std.mem.eql(u8, r, k)) return true;
            return false;
        }
        fn set(c: ClaudeEnv, k: []const u8) ?[]const u8 {
            for (c.env) |e| if (std.mem.eql(u8, e.name, k)) return e.value;
            return null;
        }
    };
    const api = try claudeEnv(a, &.{
        .{ "CLAUDE_CONFIG_DIR", "/s/accounts/claude/a" },
        .{ "ANTHROPIC_BASE_URL", "https://api.example.com" },
        .{ "ANTHROPIC_AUTH_TOKEN", "sk-gasho-test" },
    });
    try testing.expect(Has.removed(api, "ANTHROPIC_API_KEY") and Has.set(api, "ANTHROPIC_API_KEY") == null);
    try testing.expect(Has.removed(api, "CLAUDE_CODE_OAUTH_TOKEN") and Has.set(api, "CLAUDE_CODE_OAUTH_TOKEN") == null);
    try testing.expectEqualStrings("/s/accounts/claude/a", Has.set(api, "CLAUDE_CONFIG_DIR").?);
    try testing.expectEqualStrings("sk-gasho-test", Has.set(api, "ANTHROPIC_AUTH_TOKEN").?);
    // Another account's goes on as before.
    const other = try claudeEnv(a, &.{.{ "CLAUDE_CONFIG_DIR", "/s/accounts/claude/b" }});
    try testing.expect(!Has.removed(other, "ANTHROPIC_API_KEY") and !Has.removed(other, "CLAUDE_CODE_OAUTH_TOKEN"));
    const none = try claudeEnv(a, &.{});
    try testing.expect(Has.removed(none, "CLAUDE_CONFIG_DIR") and Has.set(none, "CLAUDE_CONFIG_DIR") == null);
}

test "claude code and what it started are stopped when it does not answer in time" {
    // plan-usage.test.ts:137.
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "plan-");
    defer dir.deinit();
    const claude = try silentClaude(a, dir.path, false);
    var group: Io.Group = .init;
    defer group.cancel(testing.io);
    var stopped: Io.Event = .unset;
    const asked = try askClaude(testing.allocator, a, testing.io, &group, claude, dir.path, &.{}, .fromMilliseconds(1500), &stopped);
    try testing.expect(asked.killed);
    try testing.expect(asked.answer == null);
    const child = try pidIn(a, try dir.join(a, "child"));
    try untilGone(&.{child}, .fromSeconds(3));
    try group.await(testing.io);
}

fn readIn(r: *PlanUsageReader, a: Allocator, why: *Why) error{ Failed, OutOfMemory, Canceled }!protocol.PlanUsage {
    return r.read(a, "home", &.{}, why);
}

test "stopping the reader ends a read at once and stops claude code with sigkill when sigterm does not" {
    // plan-usage.test.ts:150 and the end of 209.
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "plan-");
    defer dir.deinit();
    const r = try PlanUsageReader.create(testing.allocator, testing.io, try silentClaude(a, dir.path, true), try dir.join(a, "_usage"));
    defer r.destroy();
    r.run = .fromSeconds(60);
    var reading_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer reading_arena.deinit();
    var why: Why = .{};
    var reading = try testing.io.concurrent(readIn, .{ r, reading_arena.allocator(), &why });
    const child = try pidIn(a, try dir.join(a, "child"));
    const pid = try pidIn(a, try dir.join(a, "pid"));
    const stopped = Io.Clock.awake.now(testing.io);
    r.stop();
    try testing.expectError(error.Failed, reading.await(testing.io));
    try testing.expectEqualStrings("使用量の上限を、時間内に読めませんでした。", why.text);
    try testing.expect(stopped.untilNow(testing.io, .awake).nanoseconds < std.time.ns_per_s);
    try testing.io.sleep(.fromSeconds(1), .awake);
    // SIGTERM is ignored.
    try testing.expect(alive(pid));
    try untilGone(&.{ pid, child }, .fromSeconds(7));
    // A read after the stop starts no Claude Code that would stay.
    fs.removeQuietly(testing.io, try dir.join(a, "pid"));
    try testing.expectError(error.Failed, r.read(a, "home", &.{}, &why));
    try testing.expectEqualStrings("使用量の上限を、時間内に読めませんでした。", why.text);
}

test "asks a claude code once for those that come together" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(testing.io, testing.allocator, "plan-");
    defer dir.deinit();
    const count = try dir.join(a, "count");
    const script = try dir.join(a, "claude");
    const line = try answerLine(a, "{\"rate_limits\":{\"seven_day\":{\"utilization\":9}}}");
    try util.writeProgram(testing.io, script, try std.fmt.allocPrint(a, "#!/bin/sh\necho x >> '{s}'\nread a\nread b\nsleep 0.2\necho '{s}'\n", .{ count, line }));
    const usage_dir = try dir.join(a, "_usage");
    const r = try PlanUsageReader.create(testing.allocator, testing.io, script, usage_dir);
    defer r.destroy();
    var other_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer other_arena.deinit();
    var why: Why = .{};
    var why2: Why = .{};
    var second = try testing.io.concurrent(readIn, .{ r, other_arena.allocator(), &why2 });
    const first = try r.read(a, "home", &.{}, &why);
    _ = try second.await(testing.io);
    try testing.expectEqual(@as(f64, 9.0), first.seven_day.?.percent);
    // Kept for a while.
    _ = try r.read(a, "home", &.{}, &why);
    try testing.expectEqualStrings("x\n", try fs.readFile(a, testing.io, count));
    const missing = try PlanUsageReader.create(testing.allocator, testing.io, "/nonexistent/claude", usage_dir);
    defer missing.destroy();
    try testing.expectError(error.Failed, missing.read(a, "home", &.{}, &why));
    try testing.expectEqualStrings("Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。", why.text);
}

/// What Claude Code 2.1.325 answered to get_usage on a Claude.ai plan without a 5-hour limit (fields cut down).
const USAGE_ANSWER =
    \\{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"session":{"total_cost_usd":0,"model_usage":{}},"subscription_type":"max","rate_limits_available":true,"rate_limits":{"five_hour":null,"seven_day":{"utilization":36,"resets_at":"2026-11-18T08:00:00.027769+00:00","limit_dollars":null},"seven_day_opus":null,"seven_day_sonnet":null,"tangelo":null,"limits":[{"kind":"weekly_all","group":"weekly","percent":36,"resets_at":"2026-11-18T08:00:00.027769+00:00"}],"model_scoped":[{"display_name":"Fable","utilization":0,"resets_at":"2026-11-18T08:00:00+00:00"}]},"behaviors":null}}}
;

/// `USAGE_ANSWER` with the member `key` of its `response.response` (or of its rate_limits) set.
fn usageAnswer(a: Allocator, sets: []const struct { []const u8, []const u8 }) ![]const u8 {
    var m = try json.parse(a, USAGE_ANSWER);
    const response = m.object.getPtr("response").?.object.getPtr("response").?;
    for (sets) |s| {
        const v = try json.parse(a, s[1]);
        if (std.mem.startsWith(u8, s[0], "rate_limits.")) {
            const limits = response.object.getPtr("rate_limits").?;
            try json.put(a, limits, s[0]["rate_limits.".len..], v);
        } else try json.put(a, response, s[0], v);
    }
    return std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, m)});
}

// plan-usage.test.ts:53
test "usage of keeps a limit without a reset time and the sonnet week on the plans usage shows it for" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const five = .{ "rate_limits.five_hour", "{\"utilization\":0,\"resets_at\":null}" };
    const sonnet = .{ "rate_limits.seven_day_sonnet", "{\"utilization\":4,\"resets_at\":\"2026-11-18T08:00:00Z\"}" };
    const u = try parsed(a, try usageAnswer(a, &.{ five, sonnet }), 1);
    try testing.expectEqual(@as(f64, 0.0), u.five_hour.?.percent);
    try testing.expectEqual(@as(?i64, null), u.five_hour.?.resets_at);
    try testing.expectEqual(@as(f64, 4.0), u.seven_day_sonnet.?.percent);
    try testing.expectEqual(js.dateParse("2026-11-18T08:00:00Z"), u.seven_day_sonnet.?.resets_at);
    for ([_][]const u8{ "\"team\"", "null" }) |plan| {
        const got = try parsed(a, try usageAnswer(a, &.{ five, sonnet, .{ "subscription_type", plan } }), 1);
        try testing.expectEqual(@as(f64, 4.0), got.seven_day_sonnet.?.percent);
    }
    const pro = try parsed(a, try usageAnswer(a, &.{ five, sonnet, .{ "subscription_type", "\"pro\"" } }), 1);
    try testing.expect(pro.seven_day_sonnet == null);
}

// plan-usage.test.ts:67
test "usage of tells an account without a claude ai plan from an answer it cannot read" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const api_key = try parsed(a, try usageAnswer(a, &.{ .{ "rate_limits_available", "false" }, .{ "rate_limits", "null" } }), 5);
    try testing.expectEqualDeep(protocol.PlanUsage{ .at = 5, .available = false, .models = &.{} }, api_key);
    try expectFails(a, try usageAnswer(a, &.{ .{ "rate_limits_available", "true" }, .{ "rate_limits", "null" } }), "使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。");
    const empty = try usageAnswer(a, &.{.{ "rate_limits", "{\"five_hour\":null,\"seven_day\":null,\"model_scoped\":[{\"display_name\":\"Fable\",\"utilization\":null,\"resets_at\":null}]}" }});
    try expectFails(a, empty, "使用量の上限を読めませんでした（答えに上限がありませんでした）。");
}

// plan-usage.test.ts:82
test "usage of passes over what is not its answer and says when there is none" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const init_answer = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"init\",\"response\":{\"commands\":[{\"name\":\"usage\"}]}}}\n";
    const noise = "not json \"usage\"\n{\"type\":\"system\",\"subtype\":\"init\",\"usage\":1}\n";
    const u = try parsed(a, try std.mem.concat(a, u8, &.{ noise, try usageAnswer(a, &.{}) }), 1);
    try testing.expectEqual(@as(f64, 36.0), u.seven_day.?.percent);
    try expectFails(a, init_answer, "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。");
    const failed = "{\"type\":\"control_response\",\"response\":{\"subtype\":\"error\",\"request_id\":\"usage\",\"error\":\"get_usage is not supported in this context\"}}";
    try expectFails(a, failed, "使用量の上限を読めませんでした（get_usage is not supported in this context）。");
}

/// The reader's time in plan-usage.test.ts:175.
var clock: std.atomic.Value(i64) = .init(1_000_000);

fn testClock() i64 {
    return clock.load(.seq_cst);
}

// plan-usage.test.ts:175
test "the reader starts one claude code for asks that come together and keeps the answer for a while" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(testing.io, testing.allocator, "plan-");
    defer tmp.deinit();
    const real = try fs.canonicalize(a, testing.io, tmp.path);
    // A stand-in for Claude Code that notes each run and the folder it runs in.
    const script = try std.fmt.allocPrint(a, "{s}/claude", .{real});
    const runs_file = try std.fmt.allocPrint(a, "{s}/runs", .{real});
    try util.writeProgram(testing.io, script, try std.fmt.allocPrint(
        a,
        "#!/bin/sh\necho \"$(pwd) ${{CLAUDE_CONFIG_DIR:-home}}\" >> '{s}'\nread a\nread b\nsleep 0.1\necho '{s}'\n",
        .{ runs_file, USAGE_ANSWER },
    ));
    const Runs = struct {
        fn all(al: Allocator, file: []const u8) ![]const []const u8 {
            const text = (try fs.readFileIfExists(al, testing.io, file)) orelse return &.{};
            var out: std.ArrayList([]const u8) = .empty;
            var it = std.mem.tokenizeScalar(u8, text, '\n');
            while (it.next()) |l| try out.append(al, l);
            return out.items;
        }
    };
    const dir = try std.fmt.allocPrint(a, "{s}/_usage", .{real});
    const reader = try PlanUsageReader.create(testing.allocator, testing.io, script, dir);
    defer reader.destroy();
    reader.now = testClock;
    var other_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer other_arena.deinit();
    var why: Why = .{};
    var why2: Why = .{};
    var second = try testing.io.concurrent(readIn, .{ reader, other_arena.allocator(), &why2 });
    const first = try reader.read(a, "home", &.{}, &why);
    try testing.expectEqualDeep(first, try second.await(testing.io));
    try testing.expectEqual(@as(usize, 1), (try Runs.all(a, runs_file)).len);
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s} home", .{dir}), (try Runs.all(a, runs_file))[0]);
    try testing.expectEqual(@as(i64, 1_000_000), first.at);
    try testing.expectEqualStrings("home", first.account.?);

    _ = clock.fetchAdd(KEEP_MS - 1, .seq_cst);
    try testing.expectEqualDeep(first, try reader.read(a, "home", &.{}, &why));
    try testing.expectEqual(@as(usize, 1), (try Runs.all(a, runs_file)).len);

    // Another account is read with its own CLAUDE_CONFIG_DIR, and kept apart: the one of home stays.
    const env = [_]util.EnvVar{.{ "CLAUDE_CONFIG_DIR", "/accounts/b" }};
    const b = try reader.read(a, "b", &env, &why);
    try testing.expectEqualStrings("b", b.account.?);
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s} /accounts/b", .{dir}), (try Runs.all(a, runs_file))[1]);
    try testing.expectEqualDeep(first, try reader.read(a, "home", &.{}, &why));
    try testing.expectEqualDeep(b, try reader.read(a, "b", &env, &why));
    try testing.expectEqual(@as(usize, 2), (try Runs.all(a, runs_file)).len);

    _ = clock.fetchAdd(2, .seq_cst);
    const again = try reader.read(a, "home", &.{}, &why);
    try testing.expectEqual(@as(usize, 3), (try Runs.all(a, runs_file)).len);
    try testing.expectEqual(@as(i64, 1_000_000 + KEEP_MS + 1), again.at);
}
