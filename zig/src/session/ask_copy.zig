// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A question asked once of a copy (a fork) of a session, while the session works on (daemon/ask_copy.rs): the
//! session's agent, with its account and connection as session_run.zig decides them, forks the conversation, answers
//! without tools (ask_copy_claude.zig, ask_copy_codex.zig, ask_copy_agy.zig), and leaves nothing.
//!
//! Each copy runs in a folder of its own, <the plugins' data folder>/_copies/<a UUID>/, where a Claude Code is no
//! session of Gasho's (`AskCopies.holds`). What it makes outside that folder is written down there first (copy.json),
//! so that the next gasho-daemon removes it when this one ends in the middle (`AskCopies.sweep`). A copy holds the
//! lock of its folder (`lock`), which goes with its gasho-daemon: a folder still locked is another's, at work.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const Why = @import("../base/why.zig").Why;
const history = @import("history.zig");
const claude_tmp = @import("claude_tmp.zig");
const permissions = @import("permissions.zig");
const session_run = @import("session_run.zig");
const plugin_runs = @import("../plugins/plugin_runs.zig");
const claude = @import("ask_copy_claude.zig");
const codex = @import("ask_copy_codex.zig");
const agy = @import("ask_copy_agy.zig");

pub const Agent = session_run.Agent;
pub const RunSpec = plugin_runs.RunSpec;

/// The copies that run at once, of all the plugins together: the others wait for their turn, within their time.
pub const MAX_COPIES = 8;
/// How long a copy may take, its wait for its turn included, in ms.
pub const TIMEOUT_MS: u64 = 90_000;
const MIN_SECONDS: u64 = 10;
const MAX_SECONDS: u64 = 110;
/// The effort Claude Code answers with when none is asked for: it thinks less, so that the answer comes sooner.
const EFFORT = "low";

pub const STOPPED = "覗くのを止めました。";
pub const BAD_ID = "セッションの ID が正しくありません。";
pub const BAD_MODEL = "セッションのモデルが正しくありません。";
pub const BAD_EFFORT = "Effort が正しくありません。";

/// The folder of the copies in the plugins' data folder: no plugin's id begins with "_".
pub const FOLDER = "_copies";
/// In a copy's folder: its lock, and what it leaves outside the folder.
pub const LOCK = "lock";
pub const LEFT = "copy.json";

/// How often a copy that waits looks whether it is to stop.
pub const POLL: Io.Duration = .fromMilliseconds(10);

/// How to ask a copy. The model and the effort are Claude Code's only.
pub const Options = struct {
    /// Null: the session's.
    model: ?[]const u8 = null,
    /// Null: EFFORT.
    effort: ?[]const u8 = null,
    /// Kept between MIN_SECONDS and MAX_SECONDS.
    timeout_ms: u64 = TIMEOUT_MS,
};

/// What asking a copy gave. The text is in the caller's arena.
pub const Outcome = union(enum) {
    answer: []const u8,
    /// Why there is none, for the person.
    say: []const u8,
    /// Why there is none, for the log.
    log: []const u8,
};

/// What tells a copy to stop: the caller sets it, also when it lets go of what would set it.
pub const Stop = struct {
    flag: std.atomic.Value(bool) = .init(false),

    pub fn set(s: *Stop) void {
        s.flag.store(true, .seq_cst);
    }

    pub fn isSet(s: *const Stop) bool {
        return s.flag.load(.seq_cst);
    }
};

/// What stopped a copy.
pub const Halted = enum { time_is_up, asked };

/// When a copy is to stop: its time is up, or one of `stops` is set.
pub const Halt = struct {
    io: Io,
    until: Io.Timestamp,
    stops: [3]?*const Stop = @splat(null),

    pub fn check(h: *const Halt) ?Halted {
        for (h.stops) |s| if (s) |stop| if (stop.isSet()) return .asked;
        if (h.until.untilNow(h.io, .awake).nanoseconds >= 0) return .time_is_up;
        return null;
    }
};

/// How asking a copy failed, inside this module (`Job.failed`, with error.Copy).
pub const Failed = union(enum) {
    say: []const u8,
    log: []const u8,
    halted: Halted,
};

pub const Error = error{ Copy, OutOfMemory };

/// What a copy leaves outside its folder until it is cleaned up, kept in the folder (LEFT).
pub const Left = struct {
    /// Claude Code's folder in ~/.claude/projects/ for the copy's, with the link to the transcript.
    claude_project: ?[]const u8 = null,
    /// The conversation of agy's fork, and the account it was made with.
    agy_conversation: ?[]const u8 = null,
    agy_account: ?[]const u8 = null,

    pub fn toText(l: Left, arena: Allocator) Allocator.Error![]const u8 {
        var o: json.Object = .empty;
        if (l.claude_project) |v| try o.put(arena, "claudeProject", .{ .string = v });
        if (l.agy_conversation) |v| try o.put(arena, "agyConversation", .{ .string = v });
        if (l.agy_account) |v| try o.put(arena, "agyAccount", .{ .string = v });
        return json.stringifyAlloc(arena, .{ .object = o });
    }

    /// What cannot be read is nothing left.
    pub fn parse(arena: Allocator, text: []const u8) Allocator.Error!Left {
        const v = json.parse(arena, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return .{},
        };
        if (v != .object) return .{};
        var l: Left = .{};
        inline for (.{
            .{ "claudeProject", &l.claude_project },
            .{ "agyConversation", &l.agy_conversation },
            .{ "agyAccount", &l.agy_account },
        }) |field| if (v.get(field[0])) |x| switch (x) {
            .string => |s| field[1].* = s,
            .null => {},
            else => return .{},
        };
        return l;
    }
};

/// What the rest of the daemon answers for the copies.
pub const Host = struct {
    run: session_run.Host,
    ctx: *anyopaque,
    vtable: *const VTable,
    /// ~/.claude, whose projects/ every account's folder links to (accounts.rs).
    claude_dir: []const u8,
    /// The home of agy's "home" account.
    agy_home: []const u8,

    pub const VTable = struct {
        /// The model a session of Codex or Antigravity runs on, as far as gasho-daemon knows it.
        copyModel: *const fn (ctx: *anyopaque, arena: Allocator, agent: Agent, id: []const u8) Allocator.Error!?[]const u8,
        /// The folder of a tracked session.
        sessionCwd: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) Allocator.Error!?[]const u8,
        /// Whether the id is a session's of an ACP agent.
        acpHas: *const fn (ctx: *anyopaque, id: []const u8) bool,
    };
};

/// One question, as each agent's way of asking gets it.
pub const Job = struct {
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    session_id: []const u8,
    /// The session's folder.
    cwd: []const u8,
    /// The copy's own folder (its real path), where the agent runs.
    dir: []const u8,
    prompt: []const u8,
    /// Claude Code: the one asked for, null for that of the transcript. Codex and Antigravity: the session's, null to
    /// leave it to the agent.
    model: ?[]const u8,
    effort: []const u8,
    account: []const u8,
    spec: RunSpec,
    claude_dir: []const u8,
    halt: Halt,
    left: Left = .{},
    failed: Failed = .{ .log = "" },

    pub fn say(job: *Job, text: []const u8) Error {
        job.failed = .{ .say = text };
        return error.Copy;
    }

    pub fn halted(job: *Job, why: Halted) Error {
        job.failed = .{ .halted = why };
        return error.Copy;
    }

    pub fn logged(job: *Job, what: []const u8, e: anyerror) Error {
        job.failed = .{ .log = try std.fmt.allocPrint(job.arena, "{s}: {s}", .{ what, try @import("../base/why.zig").osError(job.arena, e) }) };
        return error.Copy;
    }

    /// "覗けませんでした", with why when it is known.
    pub fn notAnswered(job: *Job, why: ?[]const u8) Error {
        const text = if (why) |w| try std.fmt.allocPrint(job.arena, "覗けませんでした（{s}）。", .{w}) else "覗けませんでした。";
        return job.say(text);
    }

    /// Writes down what the copy leaves (`job.left`), before it is made (agy's conversation: as soon as its id is
    /// known).
    pub fn mark(job: *Job) Error!void {
        const what = "could not write down what a copy leaves";
        const tmp = try std.fmt.allocPrint(job.arena, "{s}/{s}.tmp", .{ job.dir, LEFT });
        const file = try std.fmt.allocPrint(job.arena, "{s}/{s}", .{ job.dir, LEFT });
        const text = try job.left.toText(job.arena);
        fs.write(job.io, tmp, text, .{ .mode = 0o666 }) catch |e| return job.logged(what, e);
        fs.rename(job.io, tmp, file) catch |e| return job.logged(what, e);
    }
};

/// An id of a session or a conversation that may go into a path and among a command's arguments.
pub fn isId(id: []const u8) bool {
    if (id.len < 1 or id.len > 128 or id[0] == '-') return false;
    for (id) |c| if (!(std.ascii.isAlphanumeric(c) or c == '-' or c == '_')) return false;
    return true;
}

/// A model's name, as an agent takes it.
pub fn isModel(model: []const u8) bool {
    if (model.len < 1 or model.len > 100 or model[0] == '-') return false;
    for (model) |c| if (!(std.ascii.isAlphanumeric(c) or std.mem.findScalar(u8, "_.:[]/-", c) != null)) return false;
    return true;
}

/// The question as an argument of its own: one that begins with "-" would be read as an option.
pub fn asArgument(arena: Allocator, prompt: []const u8) Allocator.Error![]const u8 {
    if (std.mem.startsWith(u8, prompt, "-")) return std.fmt.allocPrint(arena, "\n{s}", .{prompt});
    return prompt;
}

/// The first `max` characters of `s`.
pub fn firstChars(s: []const u8, max: usize) []const u8 {
    var i: usize = 0;
    var n: usize = 0;
    while (i < s.len and n < max) : (n += 1) i += std.unicode.utf8ByteSequenceLength(s[i]) catch 1;
    return s[0..@min(i, s.len)];
}

/// The first line of `text` that says something, cut to 200 characters.
pub fn firstLine(text: []const u8) ?[]const u8 {
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |raw| {
        const line = js.trim(raw);
        if (line.len > 0) return firstChars(line, 200);
    }
    return null;
}

/// The copies of this gasho-daemon.
pub const AskCopies = struct {
    gpa: Allocator,
    io: Io,
    root: []const u8,
    mutex: Io.Mutex = .init,
    /// `root` without links, once there: the agents name the folder they run in so.
    real_root: ?[]const u8 = null,
    /// The slots taken (at most MAX_COPIES).
    taken: std.atomic.Value(u32) = .init(0),
    /// Set when gasho-daemon ends.
    closing: Stop = .{},
    /// The length of a second of a copy's time, in ms: the tests shorten it.
    second_ms: std.atomic.Value(u64) = .init(1000),
    /// The copies' tasks: they end on their own, once cleaned up.
    tasks: Io.Group = .init,
    /// The tasks that have not ended.
    running: std.atomic.Value(u32) = .init(0),

    pub fn create(gpa: Allocator, io: Io, plugin_data_dir: []const u8) Allocator.Error!*AskCopies {
        const c = try gpa.create(AskCopies);
        errdefer gpa.destroy(c);
        c.* = .{ .gpa = gpa, .io = io, .root = try std.fs.path.join(gpa, &.{ plugin_data_dir, FOLDER }) };
        return c;
    }

    pub fn destroy(c: *AskCopies) void {
        c.closing.set();
        c.tasks.await(c.io) catch {};
        if (c.real_root) |r| c.gpa.free(r);
        c.gpa.free(c.root);
        c.gpa.destroy(c);
    }

    fn setRealRoot(c: *AskCopies, real: []const u8) Allocator.Error!void {
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        if (c.real_root == null) c.real_root = try c.gpa.dupe(u8, real);
    }

    /// Whether `cwd` is a copy's folder.
    pub fn holds(c: *AskCopies, arena: Allocator, cwd: []const u8) Allocator.Error!bool {
        if (try util.isInside(arena, cwd, c.root)) return true;
        c.mutex.lockUncancelable(c.io);
        defer c.mutex.unlock(c.io);
        const real = c.real_root orelse return false;
        return util.isInside(arena, cwd, real);
    }

    const Made = struct { dir: []const u8, lock: Io.File };

    /// Makes the folder of a copy: its real path, and its lock, held until the copy is cleaned up.
    fn make(c: *AskCopies, arena: Allocator) !Made {
        const io = c.io;
        try fs.makeDirs(io, c.root, 0o700);
        const root = try fs.canonicalize(arena, io, c.root);
        try c.setRealRoot(root);
        const dir = try std.fmt.allocPrint(arena, "{s}/{s}", .{ root, try permissions.randomUuid(arena, io) });
        try Io.Dir.cwd().createDir(io, dir, .fromMode(0o700));
        errdefer Io.Dir.cwd().deleteTree(io, dir) catch {};
        const lock = try Io.Dir.cwd().createFile(io, try std.fmt.allocPrint(arena, "{s}/{s}", .{ dir, LOCK }), .{});
        errdefer lock.close(io);
        if (!try lock.tryLock(io, .exclusive)) return error.WouldBlock;
        return .{ .dir = dir, .lock = lock };
    }

    /// Stops every copy, and waits until each has been cleaned up: gasho-daemon ends. None starts after.
    pub fn stopAll(c: *AskCopies) void {
        c.closing.set();
        const start = Io.Clock.awake.now(c.io);
        const limit = plugin_runs.STOP.nanoseconds * 3;
        while (c.running.load(.seq_cst) > 0 and start.untilNow(c.io, .awake).nanoseconds < limit)
            c.io.sleep(POLL, .awake) catch return;
    }

    const Finished = union(enum) { answer: []const u8, say: []const u8, log: []const u8, time_is_up };

    /// A copy being asked, and what its task answers in: owned by the caller and the task, the last of them frees it.
    const Call = struct {
        arena: std.heap.ArenaAllocator,
        copies: *AskCopies,
        host: Host,
        agent: Agent,
        homes: []const []const u8,
        job: Job,
        /// Set when the caller no longer waits.
        gone: Stop = .{},
        done: Io.Event = .unset,
        outcome: Finished = .{ .log = "" },
        holders: std.atomic.Value(u32) = .init(2),

        fn drop(call: *Call) void {
            if (call.holders.fetchSub(1, .seq_cst) != 1) return;
            const gpa = call.copies.gpa;
            var arena = call.arena;
            arena.deinit();
            gpa.destroy(call);
        }
    };

    /// Asks a copy of the session `session_id` once, and gives its answer. It returns, however it ends, once what the
    /// copy made is removed. It stops when `stop` is set; when the caller is canceled, the copy stops too, and is
    /// cleaned up behind. What `host` points to must outlive the copies.
    pub fn ask(
        c: *AskCopies,
        host: Host,
        arena: Allocator,
        session_id: []const u8,
        prompt: []const u8,
        options: Options,
        stop: ?*const Stop,
    ) error{ OutOfMemory, Canceled, ConcurrencyUnavailable }!Outcome {
        var why: Why = .{};
        const s = session_run.sessionRunnable(host.run, arena, session_id, &why) catch |e| switch (e) {
            error.Failed => return .{ .say = why.text },
            error.OutOfMemory => return error.OutOfMemory,
        };
        if (!isId(session_id)) return .{ .say = BAD_ID };
        const model = if (s.agent == .claude) options.model else try host.vtable.copyModel(host.ctx, arena, s.agent, session_id);
        if (model) |m| if (!isModel(m)) return .{ .say = BAD_MODEL };
        const effort = options.effort orelse EFFORT;
        if (effort.len < 1 or effort.len > 20) return .{ .say = BAD_EFFORT };
        for (effort) |ch| if (!std.ascii.isLower(ch)) return .{ .say = BAD_EFFORT };
        const cwd = try host.vtable.sessionCwd(host.ctx, arena, session_id) orelse "";
        const seconds = std.math.clamp((options.timeout_ms +| 500) / 1000, MIN_SECONDS, MAX_SECONDS);
        const time: Io.Duration = .fromMilliseconds(@intCast(c.second_ms.load(.seq_cst) * seconds));

        const call = try c.gpa.create(Call);
        call.* = .{ .arena = .init(c.gpa), .copies = c, .host = host, .agent = s.agent, .homes = &.{}, .job = undefined };
        var held: u32 = 2;
        defer while (held > 0) : (held -= 1) call.drop();
        const a = call.arena.allocator();
        const account = try a.dupe(u8, s.account);
        const spec = try session_run.runSpec(host.run, a, s.agent, account);
        call.homes = try agyHomes(a, host.agy_home, account, spec);
        call.job = .{
            .arena = a,
            .gpa = c.gpa,
            .io = c.io,
            .session_id = try a.dupe(u8, session_id),
            .cwd = try a.dupe(u8, cwd),
            .dir = "",
            .prompt = try a.dupe(u8, prompt),
            .model = if (model) |m| try a.dupe(u8, m) else null,
            .effort = try a.dupe(u8, effort),
            .account = account,
            .spec = spec,
            .claude_dir = host.claude_dir,
            .halt = .{
                .io = c.io,
                .until = Io.Clock.awake.now(c.io).addDuration(time),
                .stops = .{ stop, &call.gone, &c.closing },
            },
        };
        _ = c.running.fetchAdd(1, .seq_cst);
        c.tasks.concurrent(c.io, run, .{call}) catch |e| {
            _ = c.running.fetchSub(1, .seq_cst);
            return e;
        };
        // The task's hold is its own now.
        held = 1;
        call.done.wait(c.io) catch |e| {
            call.gone.set();
            return e;
        };
        return switch (call.outcome) {
            .answer => |t| .{ .answer = try arena.dupe(u8, t) },
            .log => |t| .{ .log = try arena.dupe(u8, t) },
            .say => |t| .{ .say = try arena.dupe(u8, t) },
            .time_is_up => .{ .say = try std.fmt.allocPrint(arena, "{d} 秒のうちに答えが返らなかったので、止めました。", .{seconds}) },
        };
    }

    /// The task of one copy.
    fn run(call: *Call) Io.Cancelable!void {
        const io = call.copies.io;
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        defer call.drop();
        defer _ = call.copies.running.fetchSub(1, .seq_cst);
        defer call.done.set(io);
        const job = &call.job;
        if (answer(call)) |text| {
            call.outcome = .{ .answer = text };
        } else |e| call.outcome = switch (e) {
            error.OutOfMemory => .{ .log = "out of memory" },
            error.Copy => switch (job.failed) {
                .say => |t| .{ .say = t },
                .log => |t| .{ .log = t },
                .halted => |h| if (h == .asked) .{ .say = STOPPED } else .time_is_up,
            },
        };
    }

    fn answer(call: *Call) Error![]const u8 {
        const c = call.copies;
        const job = &call.job;
        while (true) {
            if (job.halt.check()) |h| return job.halted(h);
            const n = c.taken.load(.seq_cst);
            if (n < MAX_COPIES and c.taken.cmpxchgStrong(n, n + 1, .seq_cst, .seq_cst) == null) break;
            c.io.sleep(POLL, .awake) catch {};
        }
        defer _ = c.taken.fetchSub(1, .seq_cst);
        const made = c.make(job.arena) catch |e| return job.logged("could not make the folder of a copy", e);
        // The lock goes last, once the folder is gone.
        defer made.lock.close(c.io);
        job.dir = made.dir;
        const answered = switch (call.agent) {
            .claude => claude.ask(job),
            .codex => codex.ask(job),
            else => agy.ask(job),
        };
        try cleanUp(job.arena, job.gpa, c.io, job.dir, job.left, job.claude_dir, .{ .spec = job.spec, .homes = call.homes }, true);
        return answered;
    }

    /// Removes what the copies left that a gasho-daemon ended in the middle of (when this one starts). A folder that
    /// is not of a copy's shape, or whose copy runs, is left as it is.
    pub fn sweep(c: *AskCopies, host: Host) Allocator.Error!void {
        const io = c.io;
        var top: std.heap.ArenaAllocator = .init(c.gpa);
        defer top.deinit();
        const root = fs.canonicalize(top.allocator(), io, c.root) catch return;
        try c.setRealRoot(root);
        var dirs: std.ArrayList([]const u8) = .empty;
        {
            var d = Io.Dir.cwd().openDir(io, root, .{ .iterate = true }) catch return;
            defer d.close(io);
            var it = d.iterate();
            while (it.next(io) catch null) |e| {
                if (e.kind == .directory and claude_tmp.isSessionId(e.name))
                    try dirs.append(top.allocator(), try std.fmt.allocPrint(top.allocator(), "{s}/{s}", .{ root, e.name }));
            }
        }
        for (dirs.items) |dir| {
            var arena: std.heap.ArenaAllocator = .init(c.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            const lock = Io.Dir.cwd().openFile(io, try std.fmt.allocPrint(a, "{s}/{s}", .{ dir, LOCK }), .{}) catch {
                // The lock is the first thing in it: without one, it is empty (or not ours).
                Io.Dir.cwd().deleteDir(io, dir) catch {};
                continue;
            };
            defer lock.close(io);
            if (!(lock.tryLock(io, .exclusive) catch false)) continue;
            var left: Left = .{};
            const file = try std.fmt.allocPrint(a, "{s}/{s}", .{ dir, LEFT });
            if (fs.readText(a, io, file)) |text| {
                left = try Left.parse(a, text);
            } else |_| {}
            // Never a session's own conversation.
            if (left.agy_conversation) |conv| if (!isId(conv) or host.vtable.acpHas(host.ctx, conv)) {
                left.agy_conversation = null;
            };
            log("cleaning up the copy {s} left before", .{dir});
            const account = try host.run.vtable.agyAccount(host.run.ctx, a, left.agy_account);
            var with: ?WithAgy = null;
            if (left.agy_conversation != null) {
                const spec = try session_run.runSpec(host.run, a, .antigravity, account);
                with = .{ .spec = spec, .homes = try agyHomes(a, host.agy_home, account, spec) };
            }
            try cleanUp(a, c.gpa, io, dir, left, host.claude_dir, with, false);
        }
    }
};

/// The homes whose ~/.gemini may hold the conversations of an agy of `account`, which `spec` runs: that of "home",
/// which every account links to, and the account's own, which agy makes what "home" does not have yet in.
fn agyHomes(arena: Allocator, agy_home: []const u8, account: []const u8, spec: RunSpec) Allocator.Error![]const []const u8 {
    var homes: std.ArrayList([]const u8) = .empty;
    try homes.append(arena, agy_home);
    if (!std.mem.eql(u8, account, "home")) {
        var own: ?[]const u8 = null;
        for (spec.env) |v| if (std.mem.eql(u8, v[0], "HOME")) {
            own = v[1];
        };
        if (own) |h| try homes.append(arena, try arena.dupe(u8, h));
    }
    return homes.items;
}

/// How to run agy with the account of a copy's fork, and the homes that hold its conversations.
const WithAgy = struct { spec: RunSpec, homes: []const []const u8 };

/// Removes what a copy left outside `dir`, then `dir`. With `keep`, `dir` stays when agy could not remove the fork's
/// conversation: the next gasho-daemon tries once more.
fn cleanUp(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    dir: []const u8,
    left: Left,
    claude_dir: []const u8,
    with: ?WithAgy,
    keep: bool,
) Allocator.Error!void {
    var done = true;
    if (left.claude_project) |project| {
        // Read back from a file after a crash: only the folder Claude Code would make for this one.
        if (std.mem.eql(u8, project, try projectOf(arena, dir, claude_dir))) {
            if (!remove(arena, io, project)) done = false;
        } else {
            log("not removing {s}: it is not a copy's", .{project});
        }
    }
    if (left.agy_conversation) |conversation| if (with) |w| {
        if (try agy.clean(arena, gpa, io, conversation, w.spec, w.homes, dir)) |e| {
            log("could not remove the conversation {s} of a copy {s}", .{ conversation, e });
            done = false;
        }
    };
    if (done or !keep) _ = remove(arena, io, dir);
}

/// The folder of ~/.claude/projects/ named after the copy's folder `dir`.
pub fn projectOf(arena: Allocator, dir: []const u8, claude_dir: []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, &.{ claude_dir, "projects", try history.projectDirName(arena, dir) });
}

/// Removes a folder, without following links: whether it is gone.
fn remove(arena: Allocator, io: Io, dir: []const u8) bool {
    Io.Dir.cwd().deleteTree(io, dir) catch |e| {
        const why = @import("../base/why.zig").osError(arena, e) catch @errorName(e);
        log("could not remove {s} {s}", .{ dir, why });
        return false;
    };
    return true;
}

test "ids and models" {
    try std.testing.expect(isId("s-1_a"));
    try std.testing.expect(!isId("-x"));
    try std.testing.expect(!isId("../a1"));
    try std.testing.expect(isModel("claude-opus-5-5[1m]"));
    try std.testing.expect(!isModel("a b"));
    try std.testing.expect(!isModel("--x"));
}

test {
    _ = @import("ask_copy_tests.zig");
}
