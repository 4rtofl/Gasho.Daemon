// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-plugin-host as gasho-hub runs it (plugin-host/tests/host.rs): the built binary, with a Unix socket at fd 3,
//! spoken to in lines of JSON, with the tests' hub part (plugin-host/probe, named by GASHO_HUB_PROBE). Without it the
//! tests are skipped; in CI (CI is set) they fail.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const cache = @import("../wasm/cache.zig");
const api = @import("../wasm/api.zig");
const screens = @import("../wasm/screens.zig");
const why_mod = @import("../wasm/why.zig");
const send = @import("send.zig");
const parts = @import("parts.zig");

const Value = json.Value;
const testing = std.testing;
const io = testing.io;

const timed_out = why_mod.timed_out;
/// The longest line gasho-hub reads from gasho-plugin-host, which it ends at a longer one.
const hub_max_line = 8 << 20;
const answer_too_large = "答えが大きすぎます（JSON にして 8MB まで）。";
const given_too_much = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
const shared_too_large = "値が大きすぎます（64KB まで）。";
const no_view = "この view はありません。開き直してください。";
const fd_3_not_open = "fd 3 is not open";
const fd_3_not_a_socket = "fd 3 is not a Unix socket";

extern "c" fn mkfifo(path: [*:0]const u8, mode: c_uint) c_int;

fn program() []const u8 {
    return util.getenv("GASHO_TEST_PLUGIN_HOST") orelse @import("test_paths").plugin_host;
}

/// A component of the tests, by the variable that names it; null (skipped) where it was not built.
fn component(arena: Allocator, name: [:0]const u8) !?[]const u8 {
    const path = util.getenv(name) orelse {
        if (util.getenv("CI") != null) {
            std.debug.print("CI builds the probe: {s} is missing\n", .{name});
            return error.NoProbe;
        }
        return null;
    };
    return try fs.readFile(arena, io, path);
}

/// The hub part of the tests; the same built against plugin API 2.1's WIT draws with revision 1 of the parts.
fn probe(arena: Allocator) !?[]const u8 {
    return component(arena, "GASHO_HUB_PROBE");
}

fn probe21(arena: Allocator) !?[]const u8 {
    return component(arena, "GASHO_HUB_PROBE_2_1");
}

/// The same component with other bytes (a custom section at its end), so another SHA-256: another version.
fn otherVersion(arena: Allocator, bytes: []const u8, tag: []const u8) ![]const u8 {
    const name = "gasho-test";
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(arena, bytes);
    try out.append(arena, 0);
    try out.append(arena, @intCast(1 + name.len + tag.len));
    try out.append(arena, name.len);
    try out.appendSlice(arena, name);
    try out.appendSlice(arena, tag);
    return out.items;
}

fn now() Io.Timestamp {
    return Io.Clock.awake.now(io);
}

fn elapsedMs(from: Io.Timestamp) i64 {
    return from.untilNow(io, .awake).toMilliseconds();
}

fn sleep(ms: u64) !void {
    try io.sleep(.fromMilliseconds(@intCast(ms)), .awake);
}

fn str(v: ?Value) []const u8 {
    return Value.asString(v) orelse "";
}

fn parse(arena: Allocator, text: []const u8) !Value {
    return json.parse(arena, text);
}

fn expectJson(arena: Allocator, expected: []const u8, actual: ?Value) !void {
    const want = try parse(arena, expected);
    const got: Value = actual orelse .null;
    if (!want.eql(got)) {
        std.debug.print("\nexpected: {f}\n   found: {f}\n", .{ want, got });
        return error.TestExpectedEqual;
    }
}

fn isType(m: Value, kind: []const u8) bool {
    return std.mem.eql(u8, str(m.get("type")), kind);
}

const Want = struct {
    kind: ?[]const u8 = null,
    request_id: ?[]const u8 = null,
    params_null: bool = false,
    /// plugin.status with `id` in `state` (and, when given, of `sha`).
    status_of: ?struct { id: []const u8, state: []const u8, sha: ?[]const u8 = null } = null,
    /// plugin.status without `id`.
    status_without: ?[]const u8 = null,

    fn takes(w: Want, m: Value) bool {
        if (w.kind) |k| if (!isType(m, k)) return false;
        if (w.request_id) |id| if (!std.mem.eql(u8, str(m.get("requestId")), id)) return false;
        if (w.params_null) {
            const p = m.get("params") orelse return false;
            if (p != .null) return false;
        }
        if (w.status_of) |s| {
            if (!isType(m, "plugin.status")) return false;
            return listed(m, s.id, s.state, s.sha) != null;
        }
        if (w.status_without) |id| {
            if (!isType(m, "plugin.status")) return false;
            for (Value.asArray(m.get("plugins")) orelse return false) |p| {
                if (std.mem.eql(u8, str(p.get("id")), id)) return false;
            }
        }
        return true;
    }

    fn listed(m: Value, id: []const u8, state: []const u8, sha: ?[]const u8) ?Value {
        for (Value.asArray(m.get("plugins")) orelse return null) |p| {
            if (!std.mem.eql(u8, str(p.get("id")), id)) continue;
            if (!std.mem.eql(u8, str(p.get("state")), state)) continue;
            if (sha) |s| if (!std.mem.eql(u8, str(p.get("sha256")), s)) continue;
            return p;
        }
        return null;
    }
};

const Answer = union(enum) { ok: Value, err: []const u8 };

const Host = struct {
    pid: std.c.pid_t,
    fd: c_int,
    closed: bool = false,
    reaped: ?c_int = null,
    arena_state: std.heap.ArenaAllocator,
    arena: Allocator = undefined,
    buf: std.ArrayList(u8) = .empty,
    /// Messages read and not taken yet.
    kept: std.ArrayList(Value) = .empty,
    /// The last plugin.status.
    status: []const Value = &.{},
    tmp: fs.TempDir,
    dir: []const u8 = "",
    next: u64 = 0,

    /// gasho-plugin-host, started as gasho-hub starts it: its first message (hello) is read already.
    fn start() !*Host {
        return startLogging(null);
    }

    /// The same, with its log in `log`.
    fn startLogging(log: ?[]const u8) !*Host {
        const h = try testing.allocator.create(Host);
        h.* = .{ .pid = 0, .fd = -1, .arena_state = .init(testing.allocator), .tmp = try fs.TempDir.init(io, testing.allocator, "plugin-host") };
        h.arena = h.arena_state.allocator();
        h.dir = std.mem.trimEnd(u8, try h.tmp.join(h.arena, ""), "/");
        var fds: [2]c_int = undefined;
        if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM, 0, &fds) != 0) return error.Failed;
        for (fds) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        const exe = try h.arena.dupeSentinel(u8, program(), 0);
        const cache_dir = try std.fmt.allocPrintSentinel(h.arena, "{s}/cache", .{h.dir}, 0);
        const argv = [_:null]?[*:0]const u8{ exe, "--cache-dir", cache_dir };
        const null_fd = std.c.open("/dev/null", .{ .ACCMODE = .RDWR });
        var err_fd: c_int = -1;
        if (log) |path| {
            err_fd = std.c.open(try h.arena.dupeSentinel(u8, path, 0), .{ .ACCMODE = .WRONLY, .CREAT = true, .APPEND = true }, @as(std.c.mode_t, 0o600));
        }
        const pid = std.c.fork();
        if (pid < 0) return error.Failed;
        if (pid == 0) {
            _ = std.c.dup2(null_fd, 0);
            _ = std.c.dup2(null_fd, 1);
            if (err_fd >= 0) _ = std.c.dup2(err_fd, 2);
            if (fds[1] == 3) {
                _ = std.c.fcntl(3, std.c.F.SETFD, @as(c_int, 0));
            } else _ = std.c.dup2(fds[1], 3);
            _ = std.c.execve(exe, &argv, @ptrCast(std.c.environ));
            std.c._exit(127);
        }
        h.pid = pid;
        h.fd = fds[0];
        _ = std.c.close(fds[1]);
        _ = std.c.close(null_fd);
        if (err_fd >= 0) _ = std.c.close(err_fd);
        const hello = try h.take(.{ .kind = "hello" }, 10_000);
        try testing.expectEqualStrings("2.3", str(hello.get("api")));
        try testing.expect(str(hello.get("version")).len > 0);
        return h;
    }

    fn deinit(h: *Host) void {
        h.close();
        if (h.reaped == null) {
            _ = std.c.kill(h.pid, .KILL);
            var status: c_int = 0;
            _ = std.c.waitpid(h.pid, &status, 0);
        }
        h.tmp.deinit();
        h.arena_state.deinit();
        testing.allocator.destroy(h);
    }

    fn close(h: *Host) void {
        if (h.closed) return;
        h.closed = true;
        _ = std.c.close(h.fd);
    }

    /// The exit status, once it has ended within `ms`.
    fn wait(h: *Host, ms: i64) !?c_int {
        const from = now();
        while (h.reaped == null) {
            var status: c_int = 0;
            const r = std.c.waitpid(h.pid, &status, std.c.W.NOHANG);
            if (r == h.pid) h.reaped = status else if (elapsedMs(from) >= ms) break else try sleep(20);
        }
        return h.reaped;
    }

    fn sendText(h: *Host, text: []const u8) !void {
        const line = try std.fmt.allocPrint(h.arena, "{s}\n", .{text});
        var rest: []const u8 = line;
        while (rest.len > 0) {
            const n = std.c.write(h.fd, rest.ptr, rest.len);
            if (n <= 0) return error.Failed;
            rest = rest[@intCast(n)..];
        }
    }

    fn sendValue(h: *Host, v: Value) !void {
        try h.sendText(try json.stringifyAlloc(h.arena, v));
    }

    fn msg(h: *Host, x: anytype) !void {
        try h.sendValue(try json.from(h.arena, x));
    }

    /// The next line, within `ms`.
    fn readLine(h: *Host, from: Io.Timestamp, ms: i64) ![]const u8 {
        var scanned: usize = 0;
        while (true) {
            if (std.mem.indexOfScalarPos(u8, h.buf.items, scanned, '\n')) |at| {
                const line = try h.arena.dupe(u8, h.buf.items[0..at]);
                const rest = h.buf.items.len - at - 1;
                std.mem.copyForwards(u8, h.buf.items[0..rest], h.buf.items[at + 1 ..]);
                h.buf.items.len = rest;
                return line;
            }
            scanned = h.buf.items.len;
            var p = [1]std.c.pollfd{.{ .fd = h.fd, .events = std.c.POLL.IN, .revents = 0 }};
            const left = ms - elapsedMs(from);
            if (left <= 0 or std.c.poll(&p, 1, @intCast(left)) == 0) return error.Timeout;
            var chunk: [64 << 10]u8 = undefined;
            const n = std.c.read(h.fd, &chunk, chunk.len);
            if (n <= 0) return error.SocketClosed;
            try h.buf.appendSlice(h.arena, chunk[0..@intCast(n)]);
        }
    }

    /// The first message that `want` takes (kept ones first), within `ms`.
    fn take(h: *Host, want: Want, ms: i64) !Value {
        for (h.kept.items, 0..) |m, i| {
            if (want.takes(m)) return h.kept.orderedRemove(i);
        }
        const from = now();
        while (true) {
            const line = h.readLine(from, ms) catch |e| {
                std.debug.print("\nno such message ({t}); kept: {d}\n", .{ e, h.kept.items.len });
                for (h.kept.items) |m| std.debug.print("  {f}\n", .{m});
                return e;
            };
            // gasho-hub ends it at a line this long.
            try testing.expect(line.len < hub_max_line);
            const m = try parse(h.arena, line);
            if (isType(m, "plugin.status")) h.status = Value.asArray(m.get("plugins")) orelse &.{};
            if (want.takes(m)) return m;
            if (!isType(m, "plugin.status")) try h.kept.append(h.arena, m);
        }
    }

    fn stateOf(h: *Host, id: []const u8) ?Value {
        for (h.status) |s| if (std.mem.eql(u8, str(s.get("id")), id)) return s;
        return null;
    }

    /// Waits for plugin.status to say `id` is in `state` (compiling may take a while).
    fn state(h: *Host, id: []const u8, want: []const u8) !Value {
        if (h.stateOf(id)) |s| if (std.mem.eql(u8, str(s.get("state")), want)) return s;
        const m = try h.take(.{ .status_of = .{ .id = id, .state = want } }, 120_000);
        return Want.listed(m, id, want, null).?;
    }

    fn file(h: *Host, name: []const u8, bytes: []const u8) ![]const u8 {
        const p = try std.fmt.allocPrint(h.arena, "{s}/{s}", .{ h.dir, name });
        try fs.write(io, p, bytes, .{});
        return p;
    }

    fn dataDir(h: *Host, id: []const u8) ![]const u8 {
        return std.fmt.allocPrint(h.arena, "{s}/data/{s}", .{ h.dir, id });
    }

    fn sha(h: *Host, bytes: []const u8) ![]const u8 {
        return h.arena.dupe(u8, &cache.sha256Hex(bytes));
    }

    /// plugin.start of `bytes` as plugin `id`, version `version`, built for the plugin API `for_api`.
    fn startFor(h: *Host, for_api: []const u8, id: []const u8, version: []const u8, bytes: []const u8, settings: []const u8) ![]const u8 {
        const digest = try h.sha(bytes);
        const path = try h.file(try std.fmt.allocPrint(h.arena, "{s}-{s}.wasm", .{ id, digest[0..12] }), bytes);
        try h.msg(.{
            .type = "plugin.start",
            .plugin = id,
            .version = version,
            .api = for_api,
            .sha256 = digest,
            .path = path,
            .dataDir = try h.dataDir(id),
            .settings = try parse(h.arena, settings),
            .shared = .{ .k = 1 },
        });
        return digest;
    }

    fn startPlugin(h: *Host, id: []const u8, version: []const u8, bytes: []const u8, settings: []const u8) ![]const u8 {
        return h.startFor("2.0", id, version, bytes, settings);
    }

    fn heldPath(h: *Host) ![]const u8 {
        return std.fmt.allocPrint(h.arena, "{s}/held.wasm", .{h.dir});
    }

    /// plugin.start of "probe", kept starting: its component's file is a pipe, returned once gasho-plugin-host (which
    /// has taken `start` by then) has opened it. `start_`: the version, the settings and the shared values.
    fn startHeld(h: *Host, bytes: []const u8, start_: []const u8) !c_int {
        const path = try h.arena.dupeSentinel(u8, try h.heldPath(), 0);
        try testing.expectEqual(@as(c_int, 0), mkfifo(path, 0o600));
        try h.sendHeld(bytes, start_);
        const from = now();
        while (true) {
            const fd = std.c.open(path, .{ .ACCMODE = .WRONLY, .NONBLOCK = true, .CLOEXEC = true });
            if (fd >= 0) return fd;
            if (std.c.errno(-1) != .NXIO) return error.Failed;
            try testing.expect(elapsedMs(from) < 20_000);
            try sleep(20);
        }
    }

    /// plugin.start of the component `startHeld` keeps.
    fn sendHeld(h: *Host, bytes: []const u8, start_: []const u8) !void {
        var m = try json.from(h.arena, .{
            .type = "plugin.start",
            .plugin = "probe",
            .api = "2.0",
            .sha256 = try h.sha(bytes),
            .path = try h.heldPath(),
            .dataDir = try h.dataDir("probe"),
        });
        const more = try parse(h.arena, start_);
        for (more.object.keys(), more.object.values()) |k, v| try json.put(h.arena, &m, k, v);
        try h.sendValue(m);
    }

    fn feed(fd: c_int, bytes: []const u8) !void {
        _ = std.c.fcntl(fd, std.c.F.SETFL, @as(c_int, 0));
        var rest = bytes;
        while (rest.len > 0) {
            const n = std.c.write(fd, rest.ptr, rest.len);
            if (n <= 0) return error.Failed;
            rest = rest[@intCast(n)..];
        }
        _ = std.c.close(fd);
    }

    /// Gives gasho-plugin-host the component `startHeld` keeps, once it has taken every message sent before.
    fn letRun(h: *Host, held: c_int, bytes: []const u8) !void {
        // Messages are taken in the order they came: the answer (it does not run yet) says those before were taken.
        try testing.expect(try h.call("probe", "info", "{}") == .err);
        try feed(held, bytes);
        _ = try h.state("probe", "running");
    }

    /// What lifecycle.changed told "probe", in order, until now: a shared value set here is told after all of it.
    fn told(h: *Host) ![]const Value {
        try h.msg(.{ .type = "plugin.shared", .plugin = "probe", .key = "last", .value = true });
        const marker = try parse(h.arena, "{\"what\":\"shared\",\"key\":\"last\"}");
        for (0..200) |_| {
            const all = Value.asArray(try h.ok("probe", "changed", "{}")).?;
            for (all, 0..) |t, i| if (t.eql(marker)) return all[0..i];
            try sleep(50);
        }
        return error.NotTold;
    }

    fn daemons(h: *Host) !void {
        try h.sendText(
            \\{"type":"daemons","machines":[{"id":"m1","name":"one","online":true,"plugins":{"probe":"1.0.0"}},{"id":"m2","name":"two","online":false,"plugins":{}}],"sessions":[{"machine":"m1","sessionId":"s1","cwd":"/w/a","status":"idle","managed":true},{"machine":"m2","sessionId":"s2","agent":"codex","cwd":"/w/b","status":"busy"}],"worktrees":[{"machine":"m1","path":"/w/a","branch":"main","sessions":["s1"]}]}
        );
    }

    fn requestId(h: *Host) ![]const u8 {
        h.next += 1;
        return std.fmt.allocPrint(h.arena, "r{d}", .{h.next});
    }

    /// Sends plugin.request, and gives its requestId.
    fn ask(h: *Host, plugin: []const u8, method: []const u8, params: []const u8, timeout_ms: u64, more: []const u8) ![]const u8 {
        const id = try h.requestId();
        var m = try json.from(h.arena, .{
            .type = "plugin.request",
            .requestId = id,
            .plugin = plugin,
            .method = method,
            .params = try parse(h.arena, params),
            .timeoutMs = timeout_ms,
            .caller = "app",
        });
        const extra = try parse(h.arena, more);
        for (extra.object.keys(), extra.object.values()) |k, v| try json.put(h.arena, &m, k, v);
        try h.sendValue(m);
        return id;
    }

    fn answer(h: *Host, id: []const u8, ms: i64) !Answer {
        const r = try h.take(.{ .kind = "plugin.response", .request_id = id }, ms);
        if (Value.asString(r.get("error"))) |e| return .{ .err = e };
        return .{ .ok = r.get("result") orelse .null };
    }

    fn call(h: *Host, plugin: []const u8, method: []const u8, params: []const u8) !Answer {
        const id = try h.ask(plugin, method, params, 15_000, "{}");
        return h.answer(id, 20_000);
    }

    /// The answer of a call that is to succeed.
    fn ok(h: *Host, plugin: []const u8, method: []const u8, params: []const u8) !Value {
        return okOf(try h.call(plugin, method, params));
    }

    fn okOf(a: Answer) !Value {
        switch (a) {
            .ok => |v| return v,
            .err => |e| {
                std.debug.print("\nthe call failed: {s}\n", .{e});
                return error.CallFailed;
            },
        }
    }

    fn errOf(a: Answer) ![]const u8 {
        switch (a) {
            .err => |e| return e,
            .ok => |v| {
                std.debug.print("\nthe call answered: {f}\n", .{v});
                return error.CallSucceeded;
            },
        }
    }

    /// Waits until the method `method` of "probe" answers `want`.
    fn answers(h: *Host, method: []const u8, want: []const u8) !void {
        const w = try parse(h.arena, want);
        var last: Value = .null;
        for (0..200) |_| {
            last = try h.ok("probe", method, "{}");
            if (last.eql(w)) return;
            try sleep(50);
        }
        std.debug.print("\n{s} answers {f}, not {f}\n", .{ method, last, w });
        return error.TestExpectedEqual;
    }

    /// Sends plugin.view.event to the view `instance` of "probe", and gives its requestId.
    fn event(h: *Host, instance: []const u8, action: []const u8) ![]const u8 {
        const id = try h.requestId();
        try h.msg(.{
            .type = "plugin.view.event",
            .requestId = id,
            .plugin = "probe",
            .instance = instance,
            .event = .{ .action = action, .key = "k", .value = .{ .tag = "none" } },
        });
        return id;
    }

    /// What was sent of the type `kind` and not taken, up to now: read as the answer to a call that comes after it.
    fn sent(h: *Host, kind: []const u8) ![]const Value {
        _ = try h.ok("probe", "inits", "{}");
        var taken: std.ArrayList(Value) = .empty;
        var i: usize = 0;
        while (i < h.kept.items.len) {
            if (isType(h.kept.items[i], kind)) {
                try taken.append(h.arena, h.kept.orderedRemove(i));
            } else i += 1;
        }
        return taken.items;
    }

    /// The answer to plugin.view.render or plugin.view.event.
    fn viewAnswer(h: *Host, id: []const u8) !Value {
        return h.take(.{ .request_id = id }, 10_000);
    }

    /// plugin.view.render of the view `instance` of "probe", and its answer.
    fn draw(h: *Host, instance: []const u8, view: Value) !Value {
        const id = try h.requestId();
        try h.msg(.{ .type = "plugin.view.render", .requestId = id, .plugin = "probe", .instance = instance, .view = view });
        return h.viewAnswer(id);
    }

    /// plugin.view.event to it, and its answer.
    fn act(h: *Host, instance: []const u8, action: []const u8, value: []const u8) !Value {
        const id = try h.requestId();
        try h.msg(.{
            .type = "plugin.view.event",
            .requestId = id,
            .plugin = "probe",
            .instance = instance,
            .event = .{ .action = action, .value = try parse(h.arena, value) },
        });
        return h.viewAnswer(id);
    }

    /// A view of the page `id`, in an app of `kind` that draws the parts up to `revision`.
    fn pageIn(h: *Host, kind: []const u8, id: []const u8, revision: u32) !Value {
        return json.from(h.arena, .{
            .slot = "page",
            .id = id,
            .app = .{ .kind = kind, .revision = revision, .narrow = false, .settings = json.empty_object },
        });
    }

    fn page(h: *Host, id: []const u8, revision: u32) !Value {
        return h.pageIn("web", id, revision);
    }

    fn close_(h: *Host, instance: []const u8) !void {
        try h.msg(.{ .type = "plugin.view.close", .plugin = "probe", .instance = instance });
    }

    /// The length of the list the method `method` answers.
    fn count(h: *Host, method: []const u8) !usize {
        return (Value.asArray(try h.ok("probe", method, "{}")) orelse return error.NotAList).len;
    }
};

/// A probe that runs, as plugin "probe" (with `daemons` told first).
fn runningProbe(bytes: []const u8) !struct { *Host, []const u8 } {
    const h = try Host.start();
    errdefer h.deinit();
    try h.daemons();
    const sha = try h.startPlugin("probe", "1.0.0", bytes, "{\"mode\":\"a\"}");
    const st = try h.state("probe", "running");
    try testing.expectEqualStrings(sha, str(st.get("sha256")));
    return .{ h, sha };
}

fn modeOf(path: []const u8) !std.posix.mode_t {
    const stat = try std.Io.Dir.cwd().statFile(io, path, .{});
    return stat.permissions.toMode() & 0o777;
}

fn contains(list: []const Value, arena: Allocator, expected: []const u8) !bool {
    const want = try parse(arena, expected);
    for (list) |v| if (v.eql(want)) return true;
    return false;
}

/// The arena and, when it was built, the probe.
const Setup = struct {
    arena_state: std.heap.ArenaAllocator,

    fn init() Setup {
        return .{ .arena_state = .init(testing.allocator) };
    }

    fn deinit(s: *Setup) void {
        s.arena_state.deinit();
    }

    fn arena(s: *Setup) Allocator {
        return s.arena_state.allocator();
    }

    fn need(s: *Setup) ![]const u8 {
        return try probe(s.arena()) orelse error.SkipZigTest;
    }

    /// The probes of revision 1 and of revision 2.
    fn both(s: *Setup) ![2][]const u8 {
        const old = try probe21(s.arena()) orelse return error.SkipZigTest;
        return .{ old, try s.need() };
    }
};

test "a hub part is started with init and run and said running" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    try expectJson(a, "1", try h.ok("probe", "inits", "{}"));
    // run is a task of its own beside the calls: it has begun, once, soon after.
    const from = now();
    while (true) {
        const runs = Value.asInt(try h.ok("probe", "runs", "{}")).?;
        if (runs == 1) break;
        try testing.expectEqual(@as(i64, 0), runs);
        try testing.expect(elapsedMs(from) < 20_000);
        try sleep(50);
    }
    // The compiled code it loads is in a folder only this user can enter (its files are run as native code).
    try testing.expectEqual(@as(std.posix.mode_t, 0o700), try modeOf(try std.fmt.allocPrint(a, "{s}/cache", .{h.dir})));
    const info = try h.ok("probe", "info", "{}");
    try testing.expectEqualStrings("probe", str(info.get("id")));
    try testing.expectEqualStrings("1.0.0", str(info.get("version")));
    try testing.expectEqualStrings(api.version, str(info.get("api")));
    try expectJson(a, "{\"mode\":\"a\"}", info.get("settings"));
    const data = try h.dataDir("probe");
    try testing.expectEqualStrings(data, str(info.get("dataDir")));
    try testing.expectEqual(@as(std.posix.mode_t, 0o700), try modeOf(data));

    // Settings and shared values that change are told (lifecycle.changed) and read anew.
    try h.sendText("{\"type\":\"plugin.settings\",\"plugin\":\"probe\",\"settings\":{\"mode\":\"b\"}}");
    try h.sendText("{\"type\":\"plugin.shared\",\"plugin\":\"probe\",\"key\":\"k\",\"value\":2}");
    try sleep(300);
    try expectJson(a, "{\"mode\":\"b\"}", (try h.ok("probe", "info", "{}")).get("settings"));
    try expectJson(a, "2", (try h.ok("probe", "shared-get", "{\"key\":\"k\"}")).get("value"));
    const changed = Value.asArray(try h.ok("probe", "changed", "{}")).?;
    try testing.expect(try contains(changed, a, "{\"what\":\"settings\",\"key\":null}"));
    try testing.expect(try contains(changed, a, "{\"what\":\"shared\",\"key\":\"k\"}"));

    // A component whose bytes are not those of its SHA-256 does not run: failed, with why.
    var path = try h.file("bad.wasm", "not this one");
    try h.msg(.{ .type = "plugin.start", .plugin = "bad", .version = "1.0.0", .api = "2.0", .sha256 = try h.sha(bytes), .path = path, .dataDir = try h.dataDir("bad"), .settings = json.empty_object, .shared = json.empty_object });
    const st = try h.state("bad", "failed");
    try testing.expect(str(st.get("error")).len > 0);
    // So does one for a plugin API it does not serve.
    path = try h.file("new.wasm", bytes);
    try h.msg(.{ .type = "plugin.start", .plugin = "new", .version = "1.0.0", .api = "2.99", .sha256 = try h.sha(bytes), .path = path, .dataDir = try h.dataDir("new"), .settings = json.empty_object, .shared = json.empty_object });
    _ = try h.state("new", "failed");

    // plugin.stop ends it; it is no longer listed.
    try h.sendText("{\"type\":\"plugin.stop\",\"plugin\":\"probe\"}");
    _ = try h.take(.{ .status_without = "probe" }, 10_000);
    try testing.expect(try h.call("probe", "info", "{}") == .err);
}

test "hub parts for 2 2 and 2 3 run and one for 2 4 does not" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    for ([_][]const u8{ "2.2", "2.3" }) |for_api| {
        const h = try Host.start();
        defer h.deinit();
        try h.daemons();
        _ = try h.startFor(for_api, "probe", "1.0.0", bytes, "{}");
        _ = try h.state("probe", "running");
        try testing.expectEqualStrings("2.3", str((try h.ok("probe", "info", "{}")).get("api")));
        const t = try h.draw("v", try h.page("ok", 2));
        try expectJson(h.arena, "2", t.get("revision"));
        try testing.expect(t.get("error") == null);
    }
    const h = try Host.start();
    defer h.deinit();
    _ = try h.startFor("2.4", "probe", "1.0.0", bytes, "{}");
    const st = try h.state("probe", "failed");
    try testing.expectEqualStrings("この gasho-plugin-host は plugin API 2.4 の hub part を動かせません（2.3 まで）。", str(st.get("error")));
}

test "methods are called with the caller and answered within their time" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    var id = try h.ask("probe", "echo", "{\"a\":1}", 15_000, "{\"caller\":\"app\",\"write\":true}");
    const echo = try Host.okOf(try h.answer(id, 20_000));
    try expectJson(a, "{\"a\":1}", echo.get("params"));
    try testing.expectEqualStrings("app", str(echo.get("caller")));
    try testing.expectEqualStrings("write", str(echo.get("kind")));
    try expectJson(a, "null", echo.get("machine"));
    try testing.expectEqualStrings("read", str((try h.ok("probe", "echo", "{}")).get("kind")));
    try testing.expectEqualStrings("probe: failed", try Host.errOf(try h.call("probe", "fail", "{}")));

    // Past timeoutMs: an error, at once, while the call goes on in the part.
    const started = now();
    id = try h.ask("probe", "sleep", "{\"ms\":5000}", 1000, "{}");
    try testing.expectEqualStrings(timed_out, try Host.errOf(try h.answer(id, 4000)));
    try testing.expect(elapsedMs(started) < 3000);
    // Code that runs past it is stopped (at the least time a call may run, 5 s), and the part starts again.
    id = try h.ask("probe", "spin", "{}", 5000, "{}");
    try testing.expectEqualStrings(timed_out, try Host.errOf(try h.answer(id, 15_000)));
    _ = try h.state("probe", "failed");
    _ = try h.state("probe", "running");
    try expectJson(a, "1", try h.ok("probe", "inits", "{}"));
}

test "daemons call goes to gasho hub and its answer back" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    var id = try h.ask("probe", "daemons-call", "{\"machine\":\"m1\",\"method\":\"meaning\",\"params\":{\"w\":1}}", 15_000, "{}");
    var asked = try h.take(.{ .kind = "daemons.call" }, 10_000);
    try testing.expectEqualStrings("probe", str(asked.get("plugin")));
    try testing.expectEqualStrings("m1", str(asked.get("machine")));
    try testing.expectEqualStrings("meaning", str(asked.get("method")));
    try expectJson(a, "{\"w\":1}", asked.get("params"));
    try h.msg(.{ .type = "daemons.result", .requestId = str(asked.get("requestId")), .result = .{ .ok = true } });
    try expectJson(a, "{\"result\":{\"ok\":true}}", try Host.okOf(try h.answer(id, 10_000)));

    // An error of gasho-hub is the part's user error.
    id = try h.ask("probe", "daemons-call", "{\"machine\":\"m2\",\"method\":\"meaning\"}", 15_000, "{}");
    asked = try h.take(.{ .kind = "daemons.call" }, 10_000);
    try h.msg(.{ .type = "daemons.result", .requestId = str(asked.get("requestId")), .@"error" = "つながっていません。" });
    try expectJson(a, "{\"user\":\"つながっていません。\"}", try Host.okOf(try h.answer(id, 10_000)));

    // daemons.all, sessions and worktrees are what gasho-hub told, each for this plugin.
    const d = try h.ok("probe", "daemons", "{}");
    try expectJson(a,
        \\[{"id":"m1","name":"one","online":true,"pluginVersion":"1.0.0"},{"id":"m2","name":"two","online":false,"pluginVersion":null}]
    , d.get("all"));
    try expectJson(a,
        \\[{"id":"s1","machine":"m1","cwd":"/w/a","status":"idle","agent":"claude","profile":null},{"id":"s2","machine":"m2","cwd":"/w/b","status":"busy","agent":"codex","profile":null}]
    , d.get("sessions"));
    try expectJson(a, "[{\"machine\":\"m1\",\"path\":\"/w/a\",\"branch\":\"main\",\"sessions\":[\"s1\"]}]", d.get("worktrees"));
    try h.sendText("{\"type\":\"daemons\",\"machines\":[],\"sessions\":[],\"worktrees\":[]}");
    try sleep(300);
    const changed = Value.asArray(try h.ok("probe", "changed", "{}")).?;
    for ([_][]const u8{ "machines", "sessions", "worktrees" }) |what| {
        try testing.expect(try contains(changed, a, try std.fmt.allocPrint(a, "{{\"what\":\"{s}\",\"key\":null}}", .{what})));
    }
    try expectJson(a, "[]", (try h.ok("probe", "daemons", "{}")).get("all"));
}

fn newerDaemons(h: *Host, agent: []const u8) !void {
    try h.msg(.{
        .type = "daemons",
        .machines = .{.{
            .id = "m1",
            .name = "one",
            .online = true,
            .plugins = .{ .probe = "1.0.0" },
            .agents = .{.{ .id = agent, .status = "resting", .canLaunch = true, .operations = .{ "model", "juggle" }, .models = try parse(h.arena, "[]") }},
            .profiles = .{ "chat", "poem" },
        }},
        .sessions = .{.{ .machine = "m1", .sessionId = "s1", .agent = agent, .cwd = "/w/a", .status = "dreaming", .profile = "poem" }},
        .worktrees = .{.{ .machine = "m1", .path = "/w/a", .sessions = .{"s1"} }},
    });
}

/// How often lifecycle.changed told of machines and of sessions.
fn toldOf(h: *Host) ![2]usize {
    var n = [2]usize{ 0, 0 };
    for (Value.asArray(try h.ok("probe", "changed", "{}")).?) |c| {
        if (std.mem.eql(u8, str(c.get("what")), "machines")) n[0] += 1;
        if (std.mem.eql(u8, str(c.get("what")), "sessions")) n[1] += 1;
    }
    return n;
}

test "values of a newer working server reach the part as they came" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    try newerDaemons(h, "newer");
    // A status the WIT does not name is "unknown" there.
    const session = try parse(a, "[{\"id\":\"s1\",\"machine\":\"m1\",\"cwd\":\"/w/a\",\"status\":\"unknown\",\"agent\":\"newer\",\"profile\":\"poem\"}]");
    var said: Value = .null;
    for (0..200) |_| {
        said = try h.ok("probe", "daemons", "{}");
        if ((said.get("sessions") orelse Value{ .null = {} }).eql(session)) break;
        try sleep(50);
    }
    try testing.expect(said.get("sessions").?.eql(session));
    try testing.expectEqualStrings("m1", str(Value.asArray(said.get("all")).?[0].get("id")));
    try testing.expectEqualStrings("/w/a", str(Value.asArray(said.get("worktrees")).?[0].get("path")));

    const before = try toldOf(h);
    try newerDaemons(h, "newest");
    for (0..200) |_| {
        const after = try toldOf(h);
        if (after[0] > before[0] and after[1] > before[1]) return;
        try sleep(50);
    }
    return error.NotToldThatAnAgentChanged;
}

test "a hub part reads what 2 2 added to sessions and working servers" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    try h.sendText(
        \\{"type":"daemons","machines":[{"id":"m1","name":"one","online":true,"plugins":{},"agents":[{"id":"codex","status":"available","canLaunch":true,"operations":["model","juggle"],"models":[{"id":"gpt-a","name":"GPT A","efforts":["low","high"],"defaultEffort":"low"},{"id":"gpt-b","name":"GPT B","efforts":[]}]},{"id":"newer","status":"resting","canLaunch":false,"operations":[],"models":[]}],"profiles":["chat","poem"]},{"id":"m2","name":"two","online":true,"plugins":{}}],"sessions":[{"machine":"m1","sessionId":"s1","cwd":"/w","status":"busy","title":"表を直す","startedAt":1000,"lastActivityAt":2000,"pendingInputs":3,"background":2,"awaiting":"CI の結果","previousSessionIds":["s-old"],"model":"Opus 5.5"},{"machine":"m2","sessionId":"s2","cwd":"/w","status":"idle"}],"worktrees":[]}
    );
    // Taken before the calls: messages are taken in the order they came.
    try expectJson(a,
        \\[{"id":"m1","agents":[{"id":"codex","status":"available","canLaunch":true,"operations":["model","juggle"],"models":[{"id":"gpt-a","name":"GPT A","efforts":["low","high"],"defaultEffort":"low"},{"id":"gpt-b","name":"GPT B","efforts":[],"defaultEffort":null}]},{"id":"newer","status":"resting","canLaunch":false,"operations":[],"models":[]}],"profiles":["chat","poem"]},{"id":"m2","agents":[],"profiles":[]}]
    , try h.ok("probe", "machines", "{}"));
    try expectJson(a,
        \\[{"id":"s1","status":"busy","title":"表を直す","startedAt":1000,"lastActivityAt":2000,"pendingInputs":3,"background":2,"awaiting":"CI の結果","previousIds":["s-old"],"model":"Opus 5.5"},{"id":"s2","status":"idle","title":null,"startedAt":null,"lastActivityAt":null,"pendingInputs":0,"background":0,"awaiting":null,"previousIds":[],"model":null}]
    , try h.ok("probe", "sessions-more", "{}"));
}

test "a call of a daemon part has its summary and its own time" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    const call = "{\"machine\":\"m1\",\"method\":\"relabel\",\"params\":{\"n\":17},\"summary\":\"#17 のラベルを変える\",\"timeoutMs\":700}";
    const id = try h.ask("probe", "daemons-call-with", call, 15_000, "{}");
    var asked = try h.take(.{ .kind = "daemons.call" }, 10_000);
    try testing.expectEqualStrings("relabel", str(asked.get("method")));
    try expectJson(a, "{\"n\":17}", asked.get("params"));
    try testing.expectEqualStrings("#17 のラベルを変える", str(asked.get("summary")));
    try expectJson(a, "700", asked.get("timeoutMs"));
    try h.msg(.{ .type = "daemons.result", .requestId = str(asked.get("requestId")), .result = 1 });
    try expectJson(a, "{\"result\":1}", try Host.okOf(try h.answer(id, 10_000)));

    // Not answered.
    const began = now();
    const r = try h.ok("probe", "daemons-call-with", call);
    try testing.expect(Value.asString(r.get("user")) != null);
    try testing.expect(elapsedMs(began) >= 700);

    // With no options set, as daemons.call.
    _ = try h.ask("probe", "daemons-call-with", "{\"machine\":\"m1\",\"method\":\"relabel\"}", 15_000, "{}");
    asked = try h.take(.{ .kind = "daemons.call", .params_null = true }, 10_000);
    try testing.expect(asked.get("summary") == null and asked.get("timeoutMs") == null);
}

test "a hub part sets its settings through gasho hub" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    const p = "{\"key\":\"words\",\"value\":[\"a\",\"b\"]}";
    var id = try h.ask("probe", "set-setting", p, 15_000, "{}");
    var m = try h.take(.{ .kind = "plugin.setting.set" }, 10_000);
    try testing.expectEqualStrings("probe", str(m.get("plugin")));
    try testing.expectEqualStrings("words", str(m.get("key")));
    try expectJson(a, "[\"a\",\"b\"]", m.get("value"));
    try h.msg(.{ .type = "plugin.setting.result", .requestId = str(m.get("requestId")) });
    try expectJson(a, "{}", try Host.okOf(try h.answer(id, 10_000)));

    id = try h.ask("probe", "set-setting", p, 15_000, "{}");
    m = try h.take(.{ .kind = "plugin.setting.set" }, 10_000);
    try h.msg(.{ .type = "plugin.setting.result", .requestId = str(m.get("requestId")), .@"error" = "長すぎます。" });
    try expectJson(a, "{\"user\":\"長すぎます。\"}", try Host.okOf(try h.answer(id, 10_000)));
}

test "a hub part has only its data dir and no environment network or commands" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    const inside = try std.fmt.allocPrint(a, "{s}/note.txt", .{try h.dataDir("probe")});
    const w = try h.ok("probe", "write", try std.fmt.allocPrint(a, "{{\"path\":\"{s}\",\"text\":\"hi\"}}", .{inside}));
    try testing.expectEqualStrings("hi", str(w.get("text")));
    const outside = try h.file("secret.txt", "secret");
    var r = try h.ok("probe", "read", try std.fmt.allocPrint(a, "{{\"path\":\"{s}\"}}", .{outside}));
    try testing.expect(Value.asString(r.get("error")) != null);
    r = try h.ok("probe", "read", "{\"path\":\"/etc/passwd\"}");
    try testing.expect(Value.asString(r.get("error")) != null);
    r = try h.ok("probe", "write", try std.fmt.allocPrint(a, "{{\"path\":\"{s}/../x.txt\",\"text\":\"x\"}}", .{try h.dataDir("probe")}));
    try testing.expect(Value.asString(r.get("error")) != null);
    try testing.expect(!fs.exists(io, try std.fmt.allocPrint(a, "{s}/data/x.txt", .{h.dir})));

    const env = try h.ok("probe", "env", "{}");
    try expectJson(a, "[]", env.get("vars"));

    var addr: Io.net.IpAddress = .{ .ip4 = .loopback(0) };
    var listener = try addr.listen(io, .{});
    defer listener.deinit(io);
    const port = listener.socket.address.getPort();
    const c = try h.ok("probe", "connect", try std.fmt.allocPrint(a, "{{\"addr\":\"127.0.0.1:{d}\"}}", .{port}));
    try testing.expect(Value.asString(c.get("error")) != null);
    const l = try h.ok("probe", "lookup", "{\"host\":\"localhost\"}");
    try testing.expect(Value.asString(l.get("error")) != null);

    // Commands and gh are not given at all: a component that imports them (a daemon part) does not start.
    if (try component(a, "GASHO_WASM_PROBE")) |daemon| {
        _ = try h.startPlugin("daemon-part", "1.0.0", daemon, "{}");
        const st = try h.state("daemon-part", "failed");
        try testing.expect(str(st.get("error")).len > 0);
    }
}

test "a part that fails or never ends leaves the others running" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    _ = try h.startPlugin("other", "1.0.0", bytes, "{}");
    _ = try h.state("other", "running");

    const spin = try h.ask("probe", "spin", "{}", 5000, "{}");
    try sleep(500);
    // The other answers while the probe spins.
    const echo = try h.ask("other", "echo", "{\"b\":1}", 15_000, "{}");
    try expectJson(a, "{\"b\":1}", (try Host.okOf(try h.answer(echo, 3000))).get("params"));
    try testing.expectEqualStrings(timed_out, try Host.errOf(try h.answer(spin, 15_000)));
    _ = try h.state("probe", "failed");
    _ = try h.state("probe", "running");

    // A part that traps fails with why, starts again later; the other goes on.
    try testing.expect(try h.call("probe", "panic", "{}") == .err);
    try testing.expectEqualStrings("app", str((try h.ok("other", "echo", "{}")).get("caller")));
    _ = try h.state("probe", "failed");
    _ = try h.state("probe", "running");
    try expectJson(a, "1", try h.ok("probe", "inits", "{}"));
    try testing.expect(try h.wait(0) == null);
}

test "a call from a daemon part reaches the methods with its working server" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const id = try h.ask("probe", "echo", "{\"x\":1}", 15_000, "{\"caller\":\"daemon\",\"machine\":\"m1\",\"sessionId\":\"s1\"}");
    const echo = try Host.okOf(try h.answer(id, 20_000));
    try testing.expectEqualStrings("daemon", str(echo.get("caller")));
    try testing.expectEqualStrings("m1", str(echo.get("machine")));
    try testing.expectEqualStrings("s1", str(echo.get("session").?.get("id")));
    try testing.expectEqualStrings("/w/a", str(echo.get("session").?.get("cwd")));
}

test "a new version takes the calls and the old one answers its own" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const slow = try h.ask("probe", "sleep", "{\"ms\":4000}", 30_000, "{}");
    try sleep(300);
    const v2 = try otherVersion(h.arena, bytes, "2");
    const sha2 = try h.startPlugin("probe", "2.0.0", v2, "{}");
    _ = try h.take(.{ .status_of = .{ .id = "probe", .state = "running", .sha = sha2 } }, 120_000);
    try testing.expectEqualStrings("2.0.0", str((try h.ok("probe", "info", "{}")).get("version")));
    try expectJson(h.arena, "{\"slept\":4000}", try Host.okOf(try h.answer(slow, 10_000)));
}

test "a version taken back while it started does not run" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, const sha = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    const v2 = try otherVersion(a, bytes, "2");
    // Compiled before: one that is not is not even compiled (the next test).
    _ = try h.startPlugin("other", "2.0.0", v2, "{}");
    _ = try h.state("other", "running");
    const held = try h.startHeld(v2, "{\"version\":\"2.0.0\",\"settings\":{\"mode\":\"b\"},\"shared\":{\"k\":2}}");
    _ = try h.startPlugin("probe", "1.0.1", bytes, "{\"mode\":\"b\"}");
    // Messages are taken in the order they came: the answer says that plugin.start was.
    try testing.expectEqualStrings("1.0.1", str((try h.ok("probe", "info", "{}")).get("version")));
    try Host.feed(held, v2);
    // The one of the two that is stopped leaves its file.
    const data = try h.dataDir("probe");
    const new = try std.fmt.allocPrint(a, "{s}/stopped-2.0.0", .{data});
    const old = try std.fmt.allocPrint(a, "{s}/stopped-1.0.1", .{data});
    const from = now();
    while (!fs.exists(io, new) and !fs.exists(io, old)) {
        try testing.expect(elapsedMs(from) < 120_000);
        try sleep(50);
    }
    try testing.expect(fs.exists(io, new));
    const info = try h.ok("probe", "info", "{}");
    try testing.expectEqualStrings("1.0.1", str(info.get("version")));
    try expectJson(a, "{\"mode\":\"b\"}", info.get("settings"));
    try testing.expectEqualStrings(sha, str((try h.state("probe", "running")).get("sha256")));
}

test "a version taken back before it was compiled is not compiled" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    const v2 = try otherVersion(a, bytes, "2");
    const held = try h.startHeld(v2, "{\"version\":\"2.0.0\",\"settings\":{},\"shared\":{}}");
    _ = try h.startPlugin("probe", "1.0.0", bytes, "{\"mode\":\"a\"}");
    try testing.expectEqualStrings("1.0.0", str((try h.ok("probe", "info", "{}")).get("version")));
    try Host.feed(held, v2);
    try sleep(500);
    // An empty component, which has none of the exports: it fails once it is compiled, after the one before.
    _ = try h.startPlugin("empty", "1.0.0", "\x00asm\x0d\x00\x01\x00", "{}");
    _ = try h.state("empty", "failed");
    const compiled = struct {
        fn of(host: *Host, b: []const u8) !bool {
            const name = try std.fmt.allocPrint(host.arena, "{s}.cwasm", .{try host.sha(b)});
            const root = try std.fmt.allocPrint(host.arena, "{s}/cache/compiled", .{host.dir});
            var dir = try std.Io.Dir.cwd().openDir(io, root, .{ .iterate = true });
            defer dir.close(io);
            var it = dir.iterate();
            while (try it.next(io)) |e| {
                if (fs.exists(io, try std.fmt.allocPrint(host.arena, "{s}/{s}/{s}", .{ root, e.name, name }))) return true;
            }
            return false;
        }
    }.of;
    try testing.expect(try compiled(h, bytes) and !try compiled(h, v2));
    try testing.expectEqualStrings("running", str(h.stateOf("probe").?.get("state")));
}

test "what changes while a hub part starts reaches it" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h = try Host.start();
    defer h.deinit();
    const a = h.arena;
    const held = try h.startHeld(bytes, "{\"version\":\"1.0.0\",\"settings\":{\"mode\":\"a\"},\"shared\":{\"kept\":1,\"changed\":1,\"removed\":1}}");
    // The same component, named by another version.
    try h.sendHeld(bytes, "{\"version\":\"1.0.1\",\"settings\":{\"mode\":\"a\"},\"shared\":{\"kept\":1,\"changed\":1,\"removed\":1}}");
    try h.sendText("{\"type\":\"plugin.settings\",\"plugin\":\"probe\",\"settings\":{\"mode\":\"b\"}}");
    try h.sendText("{\"type\":\"plugin.shared\",\"plugin\":\"probe\",\"key\":\"changed\",\"value\":2}");
    try h.sendText("{\"type\":\"plugin.shared\",\"plugin\":\"probe\",\"key\":\"added\",\"value\":3}");
    try h.sendText("{\"type\":\"plugin.shared\",\"plugin\":\"probe\",\"key\":\"removed\"}");
    try h.letRun(held, bytes);
    const info = try h.ok("probe", "info", "{}");
    try testing.expectEqualStrings("1.0.1", str(info.get("version")));
    try expectJson(a, "{\"mode\":\"b\"}", info.get("settings"));
    for ([_][2][]const u8{ .{ "kept", "1" }, .{ "changed", "2" }, .{ "added", "3" }, .{ "removed", "null" } }) |kv| {
        const r = try h.ok("probe", "shared-get", try std.fmt.allocPrint(a, "{{\"key\":\"{s}\"}}", .{kv[0]}));
        try expectJson(a, kv[1], r.get("value"));
    }
    var lines: std.ArrayList([]const u8) = .empty;
    for (try h.told()) |t| try lines.append(a, try std.fmt.allocPrint(a, "{s} {s}", .{ str(t.get("what")), str(t.get("key")) }));
    std.mem.sort([]const u8, lines.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    try testing.expectEqualStrings("settings ,shared added,shared changed,shared removed", try std.mem.join(a, ",", lines.items));
}

test "a hub part is told nothing when nothing changed while it started" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h = try Host.start();
    defer h.deinit();
    const start_ = "{\"version\":\"1.0.0\",\"settings\":{\"mode\":\"a\"},\"shared\":{\"k\":1}}";
    const held = try h.startHeld(bytes, start_);
    try h.sendHeld(bytes, start_);
    try h.sendText("{\"type\":\"plugin.settings\",\"plugin\":\"probe\",\"settings\":{\"mode\":\"a\"}}");
    try h.sendText("{\"type\":\"plugin.shared\",\"plugin\":\"probe\",\"key\":\"k\",\"value\":1}");
    try h.letRun(held, bytes);
    try testing.expectEqual(@as(usize, 0), (try h.told()).len);
}

test "what a hub part set itself stays when its plugin start comes again" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    const id = try h.ask("probe", "shared-set", "{\"key\":\"k\",\"value\":3}", 15_000, "{}");
    const set = try h.take(.{ .kind = "plugin.shared.set" }, 5000);
    try h.msg(.{ .type = "plugin.shared.result", .requestId = str(set.get("requestId")) });
    try expectJson(a, "{}", try Host.okOf(try h.answer(id, 10_000)));
    // With the values it was first started with: `k` is not told as changed.
    _ = try h.startPlugin("probe", "1.0.1", bytes, "{\"mode\":\"a\"}");
    const from = now();
    while (!std.mem.eql(u8, str((try h.ok("probe", "info", "{}")).get("version")), "1.0.1")) {
        try testing.expect(elapsedMs(from) < 20_000);
        try sleep(50);
    }
    try expectJson(a, "3", (try h.ok("probe", "shared-get", "{\"key\":\"k\"}")).get("value"));
}

test "views contributions and shared values go over the socket" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try probe21(s.arena()) orelse return error.SkipZigTest;
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    const a = h.arena;
    const app = try parse(a, "{\"kind\":\"web\",\"revision\":1,\"narrow\":false,\"settings\":{}}");
    try h.msg(.{ .type = "plugin.view.render", .requestId = "v1", .plugin = "probe", .instance = "i1", .view = .{ .slot = "page", .id = "ok", .app = app } });
    var t = try h.take(.{ .request_id = "v1" }, 10_000);
    try testing.expectEqualStrings("plugin.view.tree", str(t.get("type")));
    try expectJson(a, "1", t.get("revision"));
    var nodes = Value.asArray(t.get("tree").?.get("nodes")).?;
    try testing.expectEqualStrings("instance i1", str(nodes[0].get("part").?.get("val").?.get("text")));
    try testing.expectEqualStrings("slot page", str(nodes[1].get("part").?.get("val").?.get("text")));

    try h.sendText("{\"type\":\"plugin.view.event\",\"requestId\":\"e1\",\"plugin\":\"probe\",\"instance\":\"i1\",\"event\":{\"action\":\"toast\",\"key\":\"k1\",\"value\":{\"tag\":\"none\"}}}");
    var r = try h.take(.{ .request_id = "e1" }, 10_000);
    try testing.expectEqualStrings("plugin.view.result", str(r.get("type")));
    try expectJson(a, "[{\"type\":\"toast\",\"message\":\"probe: k1\"}]", r.get("screen"));

    try h.msg(.{ .type = "plugin.view.render", .requestId = "v2", .plugin = "probe", .instance = "i2", .view = .{ .slot = "page", .id = "ahead", .app = app } });
    t = try h.take(.{ .request_id = "v2" }, 10_000);
    try testing.expect(Value.asString(t.get("error")) != null and t.get("tree") == null);

    try h.msg(.{ .type = "plugin.view.contributions", .requestId = "c1", .plugin = "probe", .place = "session-categories", .app = app });
    t = try h.take(.{ .request_id = "c1" }, 10_000);
    nodes = Value.asArray(t.get("tree").?.get("nodes")).?;
    try testing.expectEqual(@as(usize, 3), nodes.len);
    // As before 2.2, which added to the group of revision 2 only (4rtofl/Gasho.Daemon#474, 9).
    try expectJson(a, "{\"tag\":\"group\",\"val\":{\"id\":\"all\",\"title\":\"all\",\"collapsed\":false,\"children\":[0,1]}}", nodes[2].get("part"));
    try expectJson(a, "{\"machine\":\"m1\",\"sessionId\":\"s1\"}", nodes[0].get("part").?.get("val"));

    _ = try h.ok("probe", "invalidate", "{\"instance\":\"i1\"}");
    var m = try h.take(.{ .kind = "plugin.view.invalidate" }, 5000);
    try testing.expectEqualStrings("probe", str(m.get("plugin")));
    try testing.expectEqualStrings("i1", str(m.get("instance")));
    _ = try h.ok("probe", "refresh", "{}");
    m = try h.take(.{ .kind = "plugin.view.refresh" }, 5000);
    try testing.expectEqualStrings("probe", str(m.get("plugin")));
    try h.close_("i1");

    const id = try h.ask("probe", "shared-set", "{\"key\":\"k\",\"value\":3}", 15_000, "{}");
    const set = try h.take(.{ .kind = "plugin.shared.set" }, 5000);
    try testing.expectEqualStrings("probe", str(set.get("plugin")));
    try testing.expectEqualStrings("k", str(set.get("key")));
    try expectJson(a, "3", set.get("value"));
    try h.msg(.{ .type = "plugin.shared.result", .requestId = str(set.get("requestId")) });
    try expectJson(a, "{}", try Host.okOf(try h.answer(id, 10_000)));
    r = try h.ok("probe", "shared-get", "{\"key\":\"k\"}");
    try expectJson(a, "3", r.get("value"));
}

test "a view closed while its handler waits is dropped once the handler ends" {
    var s: Setup = .init();
    defer s.deinit();
    for (try s.both()) |bytes| {
        const h, _ = try runningProbe(bytes);
        defer h.deinit();
        const a = h.arena;
        for ([_][]const u8{ "v1", "v2" }) |v| {
            const t = try h.draw(v, try h.page("ok", 2));
            try testing.expect(t.get("tree") != null);
        }
        const waiting = try h.event("v1", "wait");
        try h.answers("waiting", "1");
        try h.close_("v1");
        // For the screen it is closed at once.
        var toast = try h.event("v1", "toast");
        try testing.expectEqualStrings(no_view, str((try h.viewAnswer(toast)).get("error")));
        toast = try h.event("v2", "toast");
        try expectJson(a, "[{\"type\":\"toast\",\"message\":\"probe: k\"}]", (try h.viewAnswer(toast)).get("screen"));
        try h.answers("dropped", "[]");

        _ = try h.ok("probe", "go", "{}");
        try expectJson(a, "[{\"type\":\"toast\",\"message\":\"waited: v1\"}]", (try h.viewAnswer(waiting)).get("screen"));
        try h.answers("dropped", "[\"v1\"]");
        // With no call under way, it is dropped at once.
        try h.close_("v2");
        try h.answers("dropped", "[\"v1\",\"v2\"]");
    }
}

test "a close that comes right after a render leaves no view" {
    var s: Setup = .init();
    defer s.deinit();
    for (try s.both()) |bytes| {
        const h, _ = try runningProbe(bytes);
        defer h.deinit();
        const a = h.arena;
        var drawing: std.ArrayList([2][]const u8) = .empty;
        for (0..50) |i| {
            const id = try h.requestId();
            const instance = try std.fmt.allocPrint(a, "v{d}", .{i});
            try h.msg(.{ .type = "plugin.view.render", .requestId = id, .plugin = "probe", .instance = instance, .view = try h.page("ok", 2) });
            try h.close_(instance);
            try drawing.append(a, .{ id, instance });
        }
        // Each was drawn before its close, and dropped then, or never.
        var made: usize = 0;
        for (drawing.items) |d| {
            const r = try h.viewAnswer(d[0]);
            if (r.get("tree") != null) {
                made += 1;
            } else try testing.expectEqualStrings(screens.view_closed, str(r.get("error")));
            const toast = try h.event(d[1], "toast");
            try testing.expectEqualStrings(no_view, str((try h.viewAnswer(toast)).get("error")));
        }
        var dropped: usize = 0;
        for (0..200) |_| {
            dropped = try h.count("dropped");
            if (dropped == made) break;
            try sleep(50);
        }
        try testing.expectEqual(made, dropped);
        // Asked for after the close, it is made.
        try testing.expect((try h.draw("v0", try h.page("ok", 2))).get("tree") != null);
        const toast = try h.event("v0", "toast");
        try testing.expect((try h.viewAnswer(toast)).get("error") == null);
    }
}

test "hub parts draw with the parts they were built with" {
    var s: Setup = .init();
    defer s.deinit();
    for (try s.both(), [_]u32{ 1, 2 }) |bytes, revision| {
        const h, _ = try runningProbe(bytes);
        defer h.deinit();
        const a = h.arena;
        const t = try h.draw("v", try h.page("ok", 2));
        try testing.expectEqual(@as(?i64, revision), Value.asInt(t.get("revision")));
        try testing.expect(t.get("error") == null);
        const old = try h.draw("old", try h.pageIn("gpui", "ok", 1));
        if (revision == 1) {
            try testing.expect(old.get("tree") != null);
            continue;
        }
        const old_app = "このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。";
        try testing.expectEqualStrings(old_app, str(old.get("error")));
        try testing.expect(old.get("tree") == null);
        for ([_]u32{ 1, 2 }) |rev| {
            const id = try h.requestId();
            const app = (try h.pageIn("gpui", "", rev)).get("app").?;
            try h.msg(.{ .type = "plugin.view.contributions", .requestId = id, .plugin = "probe", .place = "sidebar-badges", .app = app });
            const added = try h.viewAnswer(id);
            if (rev == 1) {
                try testing.expectEqualStrings(old_app, str(added.get("error")));
            } else try testing.expect(added.get("error") == null);
        }
        const bad = try h.draw("bad", try h.page("header-twice", 2));
        try testing.expect(Value.asString(bad.get("error")) != null and bad.get("tree") == null);
        const none = try h.draw("none", try h.page("none", 2));
        try expectJson(a, "{\"nodes\":[],\"fill\":false}", none.get("tree"));
    }
}

test "gasho web is told to open gasho canary for the second parts only" {
    var s: Setup = .init();
    defer s.deinit();
    const not_on_web = "このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。";
    for (try s.both(), [_]bool{ true, false }) |bytes, drawn| {
        const h, _ = try runningProbe(bytes);
        defer h.deinit();
        var seen: [2][2]Value = undefined;
        for ([_][]const u8{ "web", "gpui" }, [_]u32{ 1, 2 }, 0..) |kind, revision, i| {
            const view = try h.pageIn(kind, "ok", revision);
            const id = try h.requestId();
            try h.msg(.{ .type = "plugin.view.contributions", .requestId = id, .plugin = "probe", .place = "session-categories", .app = view.get("app").? });
            const added = try h.viewAnswer(id);
            const shown = try h.draw("v", view);
            for ([_]Value{ added, shown }, 0..) |t, j| {
                seen[i][j] = try json.from(h.arena, .{ t.get("revision"), t.get("tree"), t.get("error") });
            }
        }
        for (0..2) |j| {
            if (drawn) {
                try testing.expect(Value.asArray(seen[0][j]).?[1] == .object);
                try testing.expect(seen[0][j].eql(seen[1][j]));
            } else try expectJson(h.arena, try std.fmt.allocPrint(h.arena, "[null,null,\"{s}\"]", .{not_on_web}), seen[0][j]);
        }
    }
}

test "a view of the second parts is told what changed and asks its screen" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h = try Host.start();
    defer h.deinit();
    const a = h.arena;
    try h.daemons();
    const path = try h.file("probe.wasm", bytes);
    var start_ = try json.from(a, .{
        .type = "plugin.start",
        .plugin = "probe",
        .version = "1.0.0",
        .api = "2.2",
        .sha256 = try h.sha(bytes),
        .path = path,
        .dataDir = try h.dataDir("probe"),
        .settings = json.empty_object,
        .shared = json.empty_object,
        .permissions = .{"session.input"},
    });
    try h.sendValue(start_);
    _ = try h.state("probe", "running");
    var view = try h.page("ok", 2);
    _ = try h.draw("v1", view);
    _ = try h.draw("v1", view);
    try json.put(a, &view, "params", try parse(a, "{\"a\":\"b\"}"));
    var app = view.get("app").?;
    try json.put(a, &app, "kept", try parse(a, "{\"sort\":\"new\"}"));
    try json.put(a, &view, "app", app);
    try json.put(a, &view, "drafts", try parse(a, "[\"k\"]"));
    _ = try h.draw("v1", view);
    _ = try h.draw("v1", view);
    const seen = Value.asArray(try h.ok("probe", "seen", "{}")).?;
    var kinds: std.ArrayList([]const u8) = .empty;
    for (seen) |x| try kinds.append(a, x.object.keys()[0]);
    try testing.expectEqualStrings("new,render,render,update,render,render", try std.mem.join(a, ",", kinds.items));
    const update = seen[3].get("update").?;
    try expectJson(a, "{\"a\":\"b\"}", update.get("params"));
    try expectJson(a, "\"new\"", update.get("kept"));
    try expectJson(a, "[\"k\"]", update.get("drafts"));

    var r = try h.act("v1", "echo", "{\"tag\":\"texts\",\"val\":[\"a\",\"b\"]}");
    try testing.expectEqualStrings("{\"texts\":[\"a\",\"b\"]}", str(Value.asArray(r.get("screen")).?[0].get("message")));
    r = try h.act("v1", "send-input", "{\"tag\":\"none\"}");
    try expectJson(a, "[{\"type\":\"send-input\",\"machine\":\"m1\",\"sessionId\":\"s1\",\"text\":\"text\"}]", r.get("screen"));
    r = try h.act("v1", "end-terminal", "{\"tag\":\"none\"}");
    try testing.expect(std.mem.endsWith(u8, str(r.get("error")), "terminal"));
    // The same component with other permissions: taken as it runs.
    try json.put(a, &start_, "permissions", try parse(a, "[\"terminal\"]"));
    try h.sendValue(start_);
    r = try h.act("v1", "end-terminal", "{\"tag\":\"none\"}");
    try testing.expectEqualStrings("end-terminal", str(Value.asArray(r.get("screen")).?[0].get("type")));
    r = try h.act("v1", "send-input", "{\"tag\":\"none\"}");
    try testing.expect(std.mem.endsWith(u8, str(r.get("error")), "session.input"));

    r = try h.act("v1", "later", "{\"tag\":\"none\"}");
    try expectJson(a, "[]", r.get("screen"));
    _ = try h.ok("probe", "go", "{}");
    const m = try h.take(.{ .kind = "plugin.view.screen" }, 5000);
    try expectJson(a, "{\"type\":\"plugin.view.screen\",\"plugin\":\"probe\",\"instance\":\"v1\",\"actions\":[{\"type\":\"toast\",\"message\":\"later: v1\"}]}", m);
    try h.close_("v1");
    try h.answers("dropped", "[\"v1\"]");
    try expectJson(a, "false", try h.ok("probe", "screen-of", "{\"instance\":\"v1\"}"));
    for (h.kept.items) |k| try testing.expect(!isType(k, "plugin.view.screen"));
}

test "it ends when the socket closes" {
    const h = try Host.start();
    defer h.deinit();
    h.close();
    const status = try h.wait(10_000) orelse return error.DidNotEnd;
    try testing.expectEqual(@as(c_int, 0), status);
}

/// Runs the program with `args`, `fd3` at its fd 3 (none when -1); its stderr, and its exit status.
fn run(arena: Allocator, args: []const []const u8, fd3: c_int, env_extra: ?[]const u8, out: c_int, err: c_int) !c_int {
    const exe = try arena.dupeSentinel(u8, program(), 0);
    var argv: std.ArrayList(?[*:0]const u8) = .empty;
    try argv.append(arena, exe);
    for (args) |x| try argv.append(arena, try arena.dupeSentinel(u8, x, 0));
    try argv.append(arena, null);
    var envp: std.ArrayList(?[*:0]const u8) = .empty;
    var i: usize = 0;
    while (std.c.environ[i]) |e| : (i += 1) {
        const text = std.mem.span(e);
        if (env_extra) |x| if (std.mem.startsWith(u8, text, x[0 .. std.mem.indexOfScalar(u8, x, '=').? + 1])) continue;
        try envp.append(arena, e);
    }
    if (env_extra) |x| try envp.append(arena, try arena.dupeSentinel(u8, x, 0));
    try envp.append(arena, null);
    const null_fd = std.c.open("/dev/null", .{ .ACCMODE = .RDWR });
    defer _ = std.c.close(null_fd);
    const pid = std.c.fork();
    if (pid < 0) return error.Failed;
    if (pid == 0) {
        // 0 to 2 first: `out` or `err` may be at fd 3.
        _ = std.c.dup2(null_fd, 0);
        _ = std.c.dup2(if (out >= 0) out else null_fd, 1);
        _ = std.c.dup2(err, 2);
        if (fd3 < 0) {
            _ = std.c.close(3);
        } else if (fd3 == 3) {
            _ = std.c.fcntl(3, std.c.F.SETFD, @as(c_int, 0));
        } else _ = std.c.dup2(fd3, 3);
        _ = std.c.execve(exe, @ptrCast(argv.items.ptr), @ptrCast(envp.items.ptr));
        std.c._exit(127);
    }
    const from = now();
    while (true) {
        var status: c_int = 0;
        if (std.c.waitpid(pid, &status, std.c.W.NOHANG) == pid) return status;
        if (elapsedMs(from) > 120_000) {
            _ = std.c.kill(pid, .KILL);
            _ = std.c.waitpid(pid, &status, 0);
            return error.DidNotEnd;
        }
        try sleep(20);
    }
}

fn create(arena: Allocator, path: []const u8) !c_int {
    const fd = std.c.open(try arena.dupeSentinel(u8, path, 0), .{ .ACCMODE = .RDWR, .CREAT = true, .TRUNC = true, .CLOEXEC = true }, @as(std.c.mode_t, 0o600));
    if (fd < 0) return error.Failed;
    return fd;
}

test "it ends saying why when fd 3 is not a Unix socket" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.arena();
    var tmp = try fs.TempDir.init(io, testing.allocator, "fd3");
    defer tmp.deinit();
    const dir = std.mem.trimEnd(u8, try tmp.join(a, ""), "/");
    const file_path = try std.fmt.allocPrint(a, "{s}/fd3", .{dir});
    const file = try create(a, file_path);
    defer _ = std.c.close(file);
    var pipe: [2]c_int = undefined;
    try testing.expectEqual(@as(c_int, 0), std.c.pipe(&pipe));
    for (pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    defer _ = std.c.close(pipe[0]);
    var write_open = true;
    defer if (write_open) {
        _ = std.c.close(pipe[1]);
    };
    const err_path = try std.fmt.allocPrint(a, "{s}/err", .{dir});
    const args = [_][]const u8{ "--cache-dir", try std.fmt.allocPrint(a, "{s}/cache", .{dir}) };
    for ([_]c_int{ -1, file, pipe[1] }, [_][]const u8{ fd_3_not_open, fd_3_not_a_socket, fd_3_not_a_socket }) |fd, said| {
        const err = try create(a, err_path);
        defer _ = std.c.close(err);
        const status = try run(a, &args, fd, null, -1, err);
        try testing.expect(status != 0);
        const text = try fs.readFile(a, io, err_path);
        if (std.mem.indexOf(u8, text, said) == null) {
            std.debug.print("\nit said: {s}\n", .{text});
            return error.TestExpectedEqual;
        }
    }
    _ = std.c.close(pipe[1]);
    write_open = false;
    var buf: [64]u8 = undefined;
    try testing.expectEqual(@as(isize, 0), std.c.read(pipe[0], &buf, buf.len));
    try testing.expectEqualStrings("", try fs.readFile(a, io, file_path));
}

test "check runs a hub part once" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.arena();
    const bytes = try s.need();
    var tmp = try fs.TempDir.init(io, testing.allocator, "check");
    defer tmp.deinit();
    const dir = std.mem.trimEnd(u8, try tmp.join(a, ""), "/");
    const file = try std.fmt.allocPrint(a, "{s}/hub.wasm", .{dir});
    try fs.write(io, file, bytes, .{});
    const inner = try std.fmt.allocPrint(a, "{s}/tmp", .{dir});
    try fs.makeDirs(io, inner, 0o700);
    const out_path = try std.fmt.allocPrint(a, "{s}/out", .{dir});
    const out = try create(a, out_path);
    defer _ = std.c.close(out);
    const err_path = try std.fmt.allocPrint(a, "{s}/err", .{dir});
    const err = try create(a, err_path);
    defer _ = std.c.close(err);
    const status = try run(a, &.{ "check", file }, -1, try std.fmt.allocPrint(a, "TMPDIR={s}", .{inner}), out, err);
    if (status != 0) std.debug.print("\n{s}\n", .{try fs.readFile(a, io, err_path)});
    try testing.expectEqual(@as(c_int, 0), status);
    const r = try parse(a, try fs.readFile(a, io, out_path));
    try expectJson(a, "{\"check\":true}", r.get("echo").?.get("params"));
    try testing.expectEqual(@as(usize, 4), Value.asArray(r.get("tree").?.get("nodes")).?.len);
    var left = try std.Io.Dir.cwd().openDir(io, inner, .{ .iterate = true });
    defer left.close(io);
    var it = left.iterate();
    try testing.expect(try it.next(io) == null);
}

test "an answer too large for gasho hub is an error and the other parts go on" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    _ = try h.startPlugin("other", "1.0.0", bytes, "{}");
    _ = try h.state("other", "running");
    try testing.expectEqualStrings(answer_too_large, try Host.errOf(try h.call("probe", "big", "{\"mb\":9}")));
    try expectJson(h.arena, "{\"n\":1}", (try h.ok("other", "echo", "{\"n\":1}")).get("params"));
    // The part that answered it goes on too, and what fits goes whole.
    const r = try h.ok("probe", "big", "{\"mb\":7}");
    try testing.expectEqual(@as(usize, 7 << 20), Value.asString(r).?.len);
}

test "a long error of a part that does not start is cut in plugin status" {
    var s: Setup = .init();
    defer s.deinit();
    const bytes = try s.need();
    const h, _ = try runningProbe(bytes);
    defer h.deinit();
    _ = try h.startPlugin("bad", "1.0.0", bytes, "{\"initErrorMb\":9}");
    const st = try h.state("bad", "failed");
    const want = try h.arena.alloc(u8, 2000);
    @memset(want, 'x');
    try testing.expectEqualStrings(want, str(st.get("error")));
    try testing.expectEqualStrings("running", str(h.stateOf("probe").?.get("state")));
}

const trapped = "プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。";

test "a part that panics is told of in one line" {
    var s: Setup = .init();
    defer s.deinit();
    for (try s.both()) |bytes| {
        var tmp = try fs.TempDir.init(io, testing.allocator, "log");
        defer tmp.deinit();
        const log = try std.fmt.allocPrint(s.arena(), "{s}/log", .{std.mem.trimEnd(u8, try tmp.join(s.arena(), ""), "/")});
        const h = try Host.startLogging(log);
        defer h.deinit();
        const a = h.arena;
        try h.daemons();
        _ = try h.startPlugin("probe", "1.0.0", bytes, "{}");
        // In a view's handler: beside the button that was pressed.
        _ = try h.state("probe", "running");
        try testing.expect((try h.draw("i1", try h.page("ok", 2))).get("tree") != null);
        const r = try h.act("i1", "panic", "{\"tag\":\"none\"}");
        try testing.expectEqualStrings(trapped, str(r.get("error")));
        try testing.expectEqualStrings(trapped, str((try h.state("probe", "failed")).get("error")));
        // In a method.
        _ = try h.state("probe", "running");
        try testing.expectEqualStrings(trapped, try Host.errOf(try h.call("probe", "panic", "{}")));
        try testing.expectEqualStrings(trapped, str((try h.state("probe", "failed")).get("error")));
        // In init.
        _ = try h.startPlugin("bad", "1.0.0", bytes, "{\"initPanic\":true}");
        try testing.expectEqualStrings(trapped, str((try h.state("bad", "failed")).get("error")));

        const text = try fs.readFile(a, io, log);
        for ([_][]const u8{ "probe: its hub part stopped", "bad: its hub part does not run" }) |said| {
            const line = try std.fmt.allocPrint(a, "plugin {s}: error while executing at wasm backtrace:\n", .{said});
            if (std.mem.indexOf(u8, text, line) == null) {
                std.debug.print("\n{s} is not in the log:\n{s}\n", .{ line, text });
                return error.TestExpectedEqual;
            }
        }
    }
}

test "a shared value of more than 64 kb is an error and is not sent" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    const xs = try a.alloc(u8, 64 << 10);
    @memset(xs, 'x');
    // As JSON, with its quotes: 64 KB and a byte.
    const over = try std.fmt.allocPrint(a, "{{\"key\":\"k\",\"value\":\"{s}\"}}", .{xs[0 .. (64 << 10) - 1]});
    const r = try h.ok("probe", "shared-set", over);
    try testing.expectEqualStrings(shared_too_large, str(r.get("user")));
    try testing.expectEqual(@as(usize, 0), (try h.sent("plugin.shared.set")).len);

    const most = try std.fmt.allocPrint(a, "{{\"key\":\"k\",\"value\":\"{s}\"}}", .{xs[0 .. (64 << 10) - 2]});
    const id = try h.ask("probe", "shared-set", most, 15_000, "{}");
    const set = try h.take(.{ .kind = "plugin.shared.set" }, 5000);
    try h.msg(.{ .type = "plugin.shared.result", .requestId = str(set.get("requestId")) });
    try expectJson(a, "{}", try Host.okOf(try h.answer(id, 10_000)));
}

test "too much given to daemons call is an error and is not sent" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const a = h.arena;
    // Numbers that are longer once read and written again: 3 MB as the part gives them, more than 8 MiB as sent.
    var grows: std.ArrayList(u8) = .empty;
    try grows.appendSlice(a, "[1e15");
    for (0..600_000) |_| try grows.appendSlice(a, ",1e15");
    try grows.append(a, ']');
    const big = try a.alloc(u8, 5 << 20);
    @memset(big, 'x');
    for ([_][]const u8{
        try std.fmt.allocPrint(a, "{{\"machine\":\"m1\",\"method\":\"m\",\"params\":\"{s}\"}}", .{big}),
        try std.fmt.allocPrint(a, "{{\"machine\":\"m1\",\"method\":\"{s}\",\"params\":null}}", .{big}),
        try std.fmt.allocPrint(a, "{{\"machine\":\"m1\",\"method\":\"m\",\"raw\":\"{s}\"}}", .{grows.items}),
    }) |p| {
        const r = try h.ok("probe", "daemons-call", p);
        try testing.expectEqualStrings(given_too_much, str(r.get("user")));
    }
    try testing.expectEqual(@as(usize, 0), (try h.sent("daemons.call")).len);

    // What gasho-hub itself refuses, in its own words, still goes to it.
    const p = try std.fmt.allocPrint(a, "{{\"machine\":\"m1\",\"method\":\"m\",\"params\":\"{s}\"}}", .{big[0 .. 1 << 20]});
    const id = try h.ask("probe", "daemons-call", p, 15_000, "{}");
    const call = try h.take(.{ .kind = "daemons.call" }, 10_000);
    try h.msg(.{ .type = "daemons.result", .requestId = str(call.get("requestId")), .result = 1 });
    try expectJson(a, "{\"result\":1}", try Host.okOf(try h.answer(id, 10_000)));
}

test "views invalidated again and again are told of once each at a time" {
    var s: Setup = .init();
    defer s.deinit();
    const h, _ = try runningProbe(try s.need());
    defer h.deinit();
    const gather_ms: i64 = screens.gather.toMilliseconds();
    try testing.expect((try h.draw("i1", try h.page("ok", 2))).get("tree") != null);
    try testing.expect((try h.draw("i2", try h.page("ok", 2))).get("tree") != null);
    const began = now();
    _ = try h.ok("probe", "redraw", "{\"instances\":[\"i1\",\"i2\",\"none\"],\"times\":5000}");
    try sleep(@intCast(gather_ms * 10));
    var told = try h.sent("plugin.view.invalidate");
    const refreshed = (try h.sent("plugin.view.refresh")).len;
    const most: usize = @intCast(1 + @divTrunc(elapsedMs(began), gather_ms));
    var of = [2]usize{ 0, 0 };
    for (told) |m| {
        if (std.mem.eql(u8, str(m.get("instance")), "i1")) of[0] += 1;
        if (std.mem.eql(u8, str(m.get("instance")), "i2")) of[1] += 1;
    }
    for ([_]usize{ of[0], of[1], refreshed }) |n| try testing.expect(n >= 1 and n <= most);
    // Only of the views it has.
    try testing.expectEqual(told.len, of[0] + of[1]);

    // One that was closed is not told of, and one more asked later is.
    try h.close_("i1");
    const from = now();
    const gone = try parse(h.arena, "[\"i1\"]");
    while (!(try h.ok("probe", "dropped", "{}")).eql(gone)) {
        try testing.expect(elapsedMs(from) < 10_000);
        try sleep(20);
    }
    _ = try h.ok("probe", "redraw", "{\"instances\":[\"i1\",\"i2\"],\"times\":1}");
    try sleep(@intCast(gather_ms * 10));
    told = try h.sent("plugin.view.invalidate");
    try expectJson(h.arena, "[{\"type\":\"plugin.view.invalidate\",\"plugin\":\"probe\",\"instance\":\"i2\"}]", try json.from(h.arena, told));
}
