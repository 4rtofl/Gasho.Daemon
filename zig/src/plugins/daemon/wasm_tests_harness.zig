// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests of the daemon parts of plugin API 2 run them with (the harness of daemon/src/wasm_plugins/tests.rs):
//! the tests' component (wasm-host/probe, named by GASHO_WASM_PROBE), a host that answers with fixed things, and a
//! gasho-daemon side that keeps what it is told to send. Without the component the tests are skipped; in CI they fail.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const clone = @import("../../base/clone.zig").clone;
const protocol = @import("../../proto/protocol.zig");
const github = @import("../../repo/github.zig");
const cache = @import("../wasm/cache.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const messages = @import("messages.zig");
const attachments_mod = @import("attachments.zig");
const assets_mod = @import("assets.zig");

pub const WasmPlugins = wp.WasmPlugins;
pub const Value = json.Value;
pub const testing = std.testing;
pub const io = testing.io;
pub const gpa = testing.allocator;

/// A component of the tests, by the variable that names it; null where it was not built.
pub fn built(arena: Allocator, name: [:0]const u8) !?[]const u8 {
    const path = util.getenv(name) orelse {
        if (util.getenv("CI") != null) {
            std.debug.print("CI builds the probe: {s} is missing\n", .{name});
            return error.NoProbe;
        }
        return null;
    };
    return try fs.readFile(arena, io, path);
}

pub const Which = enum {
    v2_0,
    v2_1,
    now,

    fn variable(w: Which) [:0]const u8 {
        return switch (w) {
            .v2_0 => "GASHO_WASM_PROBE_2_0",
            .v2_1 => "GASHO_WASM_PROBE_2_1",
            .now => "GASHO_WASM_PROBE",
        };
    }
};

pub fn sleep(ms: u64) !void {
    try io.sleep(.fromMilliseconds(@intCast(ms)), .awake);
}

pub fn now() Io.Timestamp {
    return Io.Clock.awake.now(io);
}

pub fn elapsedMs(from: Io.Timestamp) i64 {
    return from.untilNow(io, .awake).toMilliseconds();
}

/// Waits until `done(ctx)`, a minute at most.
pub fn until(ctx: anytype, comptime done: fn (@TypeOf(ctx)) bool) !void {
    for (0..1200) |_| {
        if (done(ctx)) return;
        try sleep(50);
    }
    return error.TimedOut;
}

pub fn parse(arena: Allocator, text: []const u8) !Value {
    return json.parse(arena, text);
}

pub fn text_of(arena: Allocator, v: anytype) ![]const u8 {
    return json.stringifyAlloc(arena, v);
}

/// `v` as a JSON string.
pub fn quoted(arena: Allocator, v: []const u8) ![]const u8 {
    return json.stringifyAlloc(arena, Value{ .string = v });
}

pub fn expectJson(arena: Allocator, expected: []const u8, actual: ?Value) !void {
    const want = try parse(arena, expected);
    const got: Value = actual orelse .null;
    if (!want.eql(got)) {
        std.debug.print("\nexpected: {s}\n   found: {s}\n", .{ try text_of(arena, want), try text_of(arena, got) });
        return error.TestExpectedEqual;
    }
}

pub fn str(v: ?Value) []const u8 {
    return Value.asString(v) orelse "";
}

pub fn expectContains(haystack: []const u8, needle: []const u8) !void {
    if (std.mem.find(u8, haystack, needle) != null) return;
    std.debug.print("\n{s}\ndoes not contain: {s}\n", .{ haystack, needle });
    return error.TestExpectedContains;
}

pub fn expectStarts(haystack: []const u8, prefix: []const u8) !void {
    if (std.mem.startsWith(u8, haystack, prefix)) return;
    std.debug.print("\n{s}\ndoes not start with: {s}\n", .{ haystack, prefix });
    return error.TestExpectedStart;
}

/// A question put to a copy of a session.
pub const Question = struct { prompt: []const u8, options: imports.AskOptions };

pub const FakeHost = struct {
    mutex: Io.Mutex = .init,
    arena: std.heap.ArenaAllocator,
    folders: []const []const u8 = &.{},
    /// What runs for "claude" (as GASHO_CLAUDE_BIN names it).
    claude: []const u8 = "",
    asked: std.ArrayList(Question) = .empty,
    stopped: std.atomic.Value(u32) = .init(0),
    sessions: []const values.Session = &.{},
    worktrees: []const values.Worktree = &.{},
    /// What was asked to be started, to be removed when it is not used, and of the commands.
    launched: std.ArrayList(imports.LaunchOptions) = .empty,
    removed: std.ArrayList(imports.RemoveUnused) = .empty,
    commands: std.ArrayList([]const u8) = .empty,
    /// The command.result of both and of the commands, as JSON.
    answer: []const u8 = "{\"ok\":false,\"error\":\"no\"}",
    /// They are answered once this has a permit, when it is set.
    held: ?*Io.Semaphore = null,
    in_use: ?[]const u8 = null,

    fn of(ctx: *anyopaque) *FakeHost {
        return @ptrCast(@alignCast(ctx));
    }

    fn lock(f: *FakeHost) void {
        f.mutex.lockUncancelable(io);
    }

    fn unlock(f: *FakeHost) void {
        f.mutex.unlock(io);
    }

    pub fn partHost(f: *FakeHost) wp.PartHost {
        return .{ .ctx = f, .vtable = &.{
            .sessions = sessionsOf,
            .activity = activity,
            .worktrees = worktreesOf,
            .folders = foldersOf,
            .program = program,
            .command = command,
            .launch = launch,
            .remove_unused = removeUnused,
            .messages = said,
            .can_ask_copy = canAsk,
            .ask_copy = askCopy,
        } };
    }

    fn sessionsOf(ctx: *anyopaque, arena: Allocator) anyerror![]const values.Session {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        return clone(arena, f.sessions);
    }

    fn activity(_: *anyopaque, _: Allocator, _: []const u8) anyerror!wp.Activity {
        return .{};
    }

    fn worktreesOf(ctx: *anyopaque, arena: Allocator) anyerror![]const values.Worktree {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        return clone(arena, f.worktrees);
    }

    fn foldersOf(ctx: *anyopaque, arena: Allocator) anyerror![]const []const u8 {
        return clone(arena, of(ctx).folders);
    }

    fn program(ctx: *anyopaque, arena: Allocator, name: []const u8) anyerror![]const u8 {
        if (std.mem.eql(u8, name, "claude")) return arena.dupe(u8, of(ctx).claude);
        return arena.dupe(u8, name);
    }

    fn answered(f: *FakeHost, arena: Allocator) !Value {
        f.lock();
        const held = f.held;
        const answer = f.answer;
        f.unlock();
        if (held) |s| try s.wait(io);
        return parse(arena, answer);
    }

    fn command(ctx: *anyopaque, arena: Allocator, m: Value) anyerror!Value {
        const f = of(ctx);
        {
            f.lock();
            defer f.unlock();
            const a = f.arena.allocator();
            try f.commands.append(a, try json.stringifyAlloc(a, m));
        }
        return f.answered(arena);
    }

    fn launch(ctx: *anyopaque, arena: Allocator, options: imports.LaunchOptions) anyerror!Value {
        const f = of(ctx);
        {
            f.lock();
            defer f.unlock();
            const a = f.arena.allocator();
            try f.launched.append(a, try clone(a, options));
        }
        return f.answered(arena);
    }

    fn removeUnused(ctx: *anyopaque, arena: Allocator, options: imports.RemoveUnused) anyerror!imports.RemoveOutcome {
        const f = of(ctx);
        f.lock();
        defer f.unlock();
        const a = f.arena.allocator();
        try f.removed.append(a, try clone(a, options));
        if (f.in_use) |why| return .{ .in_use = try arena.dupe(u8, why) };
        return .{ .result = try parse(arena, f.answer) };
    }

    /// The messages of the session "s1".
    fn said(_: *anyopaque, arena: Allocator, id: []const u8, _: usize) anyerror!imports.MessagesOutcome {
        if (!std.mem.eql(u8, id, "s1")) return .{ .fail = wp.no_session };
        const out = try arena.alloc(messages.Message, 60);
        for (out, 0..) |*m, n| m.* = .{
            .id = try std.fmt.allocPrint(arena, "m{d}", .{n}),
            .role = if (n % 2 == 0) "user" else "assistant",
            .text = try std.fmt.allocPrint(arena, "発言 {d}", .{n}),
            .at = 1000 + n,
        };
        return .{ .ok = out };
    }

    fn canAsk(_: *anyopaque, _: Allocator, id: []const u8) anyerror!?[]const u8 {
        return if (std.mem.eql(u8, id, "s1")) null else wp.no_session;
    }

    /// Answers "待つ" only once it is stopped.
    fn askCopy(ctx: *anyopaque, arena: Allocator, _: []const u8, prompt: []const u8, options: imports.AskOptions, stop: *const @import("ask.zig").Stop) anyerror!imports.AskOutcome {
        const f = of(ctx);
        {
            f.lock();
            defer f.unlock();
            const a = f.arena.allocator();
            try f.asked.append(a, .{ .prompt = try a.dupe(u8, prompt), .options = try clone(a, options) });
        }
        if (!std.mem.eql(u8, prompt, "待つ")) return .{ .ok = try std.fmt.allocPrint(arena, "答え：{s}", .{prompt}) };
        while (!stop.isSet()) try sleep(10);
        _ = f.stopped.fetchAdd(1, .seq_cst);
        return .{ .user = "止めました。" };
    }
};

/// A call of a task of its own.
pub fn Bg(comptime R: type) type {
    return struct {
        arena: std.heap.ArenaAllocator,
        done: Io.Event = .unset,
        result: Io.Cancelable!R = error.Canceled,
        future: Io.Future(void) = undefined,

        /// Its answer, waited for.
        pub fn wait(t: *@This()) !R {
            try t.done.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(240), .clock = .awake } });
            return t.result;
        }

        pub fn finished(t: *@This()) bool {
            return t.done.isSet();
        }
    };
}

const Cleanup = struct {
    ctx: *anyopaque,
    run: *const fn (ctx: *anyopaque) void,
};

/// Where the compiled code of the components is kept from one test to the next: compiling them for each takes minutes.
pub const compiled_dir = ".zig-cache/gasho-wasm-compiled";

/// Copies the compiled code (not the components) from `from` to `to`, which has not got it.
pub fn copyCompiled(from: []const u8, to: []const u8) void {
    // compiled/<engine>/<sha256>.cwasm (cache.Cache.compiledPath).
    var buf: [2][std.fs.max_path_bytes]u8 = undefined;
    const compiled = std.fmt.bufPrint(&buf[0], "{s}/compiled", .{from}) catch return;
    var engines = Io.Dir.cwd().openDir(io, compiled, .{ .iterate = true }) catch return;
    defer engines.close(io);
    var it = engines.iterate();
    while (it.next(io) catch return) |engine| {
        if (engine.kind != .directory) continue;
        var src = engines.openDir(io, engine.name, .{ .iterate = true }) catch continue;
        defer src.close(io);
        const made = std.fmt.bufPrint(&buf[1], "{s}/compiled/{s}", .{ to, engine.name }) catch continue;
        fs.makeDirs(io, made, 0o700) catch continue;
        var dst = Io.Dir.cwd().openDir(io, made, .{}) catch continue;
        defer dst.close(io);
        var files = src.iterate();
        while (files.next(io) catch break) |e| {
            if (e.kind != .file or !std.mem.endsWith(u8, e.name, ".cwasm")) continue;
            if (dst.access(io, e.name, .{})) |_| continue else |_| {}
            src.copyFile(e.name, dst, e.name, io, .{}) catch {};
        }
    }
}

pub const H = struct {
    /// Of the test's own thread.
    arena_state: std.heap.ArenaAllocator,
    arena: Allocator = undefined,
    dir: fs.TempDir,
    /// The temporary folder, without a slash at its end.
    root: []const u8 = "",
    host: FakeHost,
    w: *WasmPlugins = undefined,
    gh: github.GhRunner = undefined,
    proxy: github.Proxy = undefined,
    attachments: attachments_mod.Attachments = undefined,
    assets: assets_mod.Assets = undefined,
    bytes: []const u8 = "",
    next_bytes: []const u8 = "",
    sha: []const u8 = "",
    /// The SHA-256 of another version, which does the same.
    next: []const u8 = "",
    fetched: std.atomic.Value(u32) = .init(0),
    /// The component is got once this is set.
    gate: Io.Event = .unset,
    /// So is `next`, and the bytes of any other SHA-256: they are the component's too, so that version fails.
    other_gate: Io.Event = .unset,
    sent_mutex: Io.Mutex = .init,
    /// What was told to the Gasho server, as JSON.
    sent: std.ArrayList([]const u8) = .empty,
    /// How many of `sent` were taken.
    taken: usize = 0,
    cleanups: std.ArrayList(Cleanup) = .empty,

    /// Null without the component.
    pub fn open(which: Which) !?*H {
        const h = (try held(which)) orelse return null;
        h.gate.set(io);
        h.other_gate.set(io);
        return h;
    }

    /// A harness whose parts stay starting (their component is not got) until `gate` is set; null without the component.
    pub fn held(which: Which) !?*H {
        var probe_arena: std.heap.ArenaAllocator = .init(gpa);
        defer probe_arena.deinit();
        const bytes = (try built(probe_arena.allocator(), which.variable())) orelse return null;
        return try heldWith(bytes);
    }

    /// With these bytes for the component.
    pub fn openWith(bytes: []const u8) !*H {
        const h = try heldWith(bytes);
        h.gate.set(io);
        h.other_gate.set(io);
        return h;
    }

    pub fn heldWith(bytes: []const u8) !*H {
        const h = try gpa.create(H);
        h.* = .{
            .arena_state = .init(gpa),
            .dir = try fs.TempDir.init(io, gpa, "gasho-wasm-"),
            .host = .{ .arena = .init(gpa) },
        };
        h.arena = h.arena_state.allocator();
        const a = h.arena;
        h.root = std.mem.trimEnd(u8, try h.dir.join(a, ""), "/");
        h.bytes = try a.dupe(u8, bytes);
        // With a custom section "x" more.
        h.next_bytes = try std.mem.concat(a, u8, &.{ bytes, &.{ 0, 2, 1, 'x' } });
        h.sha = try a.dupe(u8, &cache.sha256Hex(h.bytes));
        h.next = try a.dupe(u8, &cache.sha256Hex(h.next_bytes));

        try fs.makeDirs(io, try h.path("bin"), 0o700);
        const claude = try h.path("bin/my-claude");
        try util.writeProgram(io, claude, "#!/bin/sh\necho \"cwd=$(pwd -P) args=$* stdin=$(cat)\"\n");
        h.host.claude = claude;
        const folders = try a.alloc([]const u8, 1);
        folders[0] = try h.path("folder");
        h.host.folders = folders;
        h.host.sessions = try a.dupe(values.Session, &.{.{
            .id = "s1",
            .machine = "m1",
            .agent = "claude",
            .cwd = "/tmp",
            .managed = true,
            .status = "idle",
        }});

        const gh = try h.path("gh");
        try util.writeProgram(io, gh, "#!/bin/sh\nif [ \"$1\" = fail ]; then echo bad >&2; exit 4; fi\nprintf '%s ' \"$@\"\n");
        h.gh = .{ .bin = gh };
        h.proxy = .init(gpa, io, h.gh.runner(), github.system_clock);
        h.attachments = .init(gpa, io, attachments_mod.proxyTokens(&h.proxy), .{ .ctx = h, .get = noWeb });
        h.assets = .init(gpa, io, try h.path("images"), assets_mod.MAX_BYTES);
        copyCompiled(compiled_dir, try h.path("cache"));
        h.w = try WasmPlugins.create(gpa, io, .{
            .cache_dir = try h.path("cache"),
            .data_dir = try h.path("data"),
            .machine_id = "m1",
            .machine_name = "test",
            .send_ctx = h,
            .send = send,
            .fetch = .{ .ctx = h, .get = fetch },
            .host = h.host.partHost(),
            .changed_ctx = h,
            .changed = changed,
            .services = .{
                .github = &h.proxy,
                .attachments = &h.attachments,
                .assets = &h.assets,
                .home = h.root,
                .ctx = h,
                .assets_only = assetsOnly,
            },
        });
        return h;
    }

    pub fn deinit(h: *H) void {
        // What still waits for the component or the host is let go.
        h.gate.set(io);
        h.other_gate.set(io);
        h.w.stopAll();
        for (h.cleanups.items) |c| c.run(c.ctx);
        h.cleanups.deinit(gpa);
        h.w.destroy();
        if (h.path("cache")) |dir| copyCompiled(dir, compiled_dir) else |_| {}
        h.assets.deinit();
        h.attachments.deinit();
        h.proxy.deinit();
        for (h.sent.items) |s| gpa.free(s);
        h.sent.deinit(gpa);
        h.host.arena.deinit();
        h.dir.deinit();
        h.arena_state.deinit();
        gpa.destroy(h);
    }

    fn noWeb(_: *anyopaque, _: Allocator, _: Io, _: []const u8, _: ?[]const u8, _: Io.Duration) attachments_mod.Web.Got {
        return .{ .fail = "no web in the tests" };
    }

    fn send(ctx: *anyopaque, m: protocol.DaemonToHub) void {
        const h: *H = @ptrCast(@alignCast(ctx));
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const text = protocol.stringify(arena.allocator(), m) catch return;
        const own = gpa.dupe(u8, text) catch return;
        h.sent_mutex.lockUncancelable(io);
        defer h.sent_mutex.unlock(io);
        h.sent.append(gpa, own) catch gpa.free(own);
    }

    fn changed(_: *anyopaque) void {}

    fn assetsOnly(ctx: *anyopaque, ids: []const []const u8) void {
        const h: *H = @ptrCast(@alignCast(ctx));
        h.assets.only(ids) catch {};
    }

    fn fetch(ctx: *anyopaque, arena: Allocator, _: []const u8, sha: []const u8, _: *[]const u8) anyerror![]const u8 {
        const h: *H = @ptrCast(@alignCast(ctx));
        _ = h.fetched.fetchAdd(1, .seq_cst);
        const gate = if (std.mem.eql(u8, sha, h.sha)) &h.gate else &h.other_gate;
        const bytes = if (std.mem.eql(u8, sha, h.next)) h.next_bytes else h.bytes;
        try gate.wait(io);
        return arena.dupe(u8, bytes);
    }

    // ---- files ----

    pub fn path(h: *H, name: []const u8) ![]const u8 {
        return std.fmt.allocPrint(h.arena, "{s}/{s}", .{ h.root, name });
    }

    pub fn read(h: *H, file: []const u8) []const u8 {
        return fs.readFile(h.arena, io, file) catch "";
    }

    pub fn exists(h: *H, file: []const u8) bool {
        _ = h;
        Io.Dir.cwd().access(io, file, .{}) catch return false;
        return true;
    }

    pub fn writeFile(h: *H, file: []const u8, text: []const u8) !void {
        _ = h;
        try Io.Dir.cwd().writeFile(io, .{ .sub_path = file, .data = text });
    }

    pub fn program(h: *H, name: []const u8, text: []const u8) !void {
        try util.writeProgram(io, try h.path(name), text);
    }

    // ---- entries ----

    pub const Declared = struct {
        id: []const u8 = "probe",
        api: []const u8 = "2.0",
        /// h.sha when null.
        sha: ?[]const u8 = null,
        permissions: []const []const u8 = &.{},
        commands: []const []const u8 = &.{},
        session_stop: bool = true,
        run: bool = true,
        /// As JSON objects.
        settings: []const u8 = "{}",
        shared: []const u8 = "{}",
    };

    pub fn entry(h: *H, d: Declared) !protocol.DaemonPluginEntry {
        const a = h.arena;
        return .{
            .hash = "0123456789abcdef",
            .id = d.id,
            .run = d.run,
            .session_stop = if (d.session_stop) true else null,
            .settings = (try parse(a, d.settings)).object,
            .shared = (try parse(a, d.shared)).object,
            .wasm = try wasmOf(a, d, d.sha orelse h.sha),
        };
    }

    fn wasmOf(a: Allocator, d: Declared, sha: []const u8) !protocol.DaemonPluginWasm {
        const v = try json.from(a, .{
            .api = d.api,
            .commands = d.commands,
            .components = &[_]struct { part: []const u8, sha256: []const u8, size: u32 }{.{ .part = "daemon", .sha256 = sha, .size = 1 }},
            .permissions = d.permissions,
        });
        return protocol.DaemonPluginWasm.parse(a, v);
    }

    pub fn update(h: *H, entries: []const protocol.DaemonPluginEntry) !void {
        try h.w.update(entries);
    }

    pub fn one(h: *H, d: Declared) !void {
        try h.w.update(&.{try h.entry(d)});
    }

    /// Declares it and waits for it to run.
    pub fn start(h: *H, d: Declared) !void {
        try h.one(d);
        try h.running(d.id);
    }

    // ---- state ----

    pub const State = struct { state: protocol.DaemonPluginStatusState, @"error": ?[]const u8, sha: ?[]const u8 };

    pub fn state(h: *H, id: []const u8) State {
        const all = h.w.status(h.arena) catch return .{ .state = .off, .@"error" = null, .sha = null };
        for (all) |s| if (std.mem.eql(u8, s.id, id)) return .{ .state = s.state, .@"error" = s.@"error", .sha = s.sha256 };
        return .{ .state = .off, .@"error" = null, .sha = null };
    }

    pub fn starting(h: *H, id: []const u8) bool {
        h.w.mutex.lockUncancelable(io);
        defer h.w.mutex.unlock(io);
        const s = h.w.slots.get(id) orelse return false;
        return s.starting_key != null;
    }

    pub fn waiting(h: *H, id: []const u8) usize {
        h.w.mutex.lockUncancelable(io);
        defer h.w.mutex.unlock(io);
        const s = h.w.slots.get(id) orelse return 0;
        return s.waiting.items.len;
    }

    pub fn untilWaiting(h: *H, n: usize) !void {
        for (0..1200) |_| {
            if (h.waiting("probe") == n) return;
            try sleep(50);
        }
        std.debug.print("\n{d} wait, not {d}\n", .{ h.waiting("probe"), n });
        return error.TimedOut;
    }

    pub fn untilFetched(h: *H, n: u32) !void {
        for (0..1200) |_| {
            if (h.fetched.load(.seq_cst) >= n) return;
            try sleep(50);
        }
        return error.TimedOut;
    }

    pub fn untilState(h: *H, id: []const u8, want: protocol.DaemonPluginStatusState) !void {
        for (0..2400) |_| {
            if (h.state(id).state == want) return;
            try sleep(50);
        }
        std.debug.print("\n{s} is {t}, not {t}\n", .{ id, h.state(id).state, want });
        return error.TimedOut;
    }

    pub fn expectState(h: *H, id: []const u8, want: protocol.DaemonPluginStatusState, why: ?[]const u8) !void {
        const s = h.state(id);
        try testing.expectEqual(want, s.state);
        if (why) |text| try testing.expectEqualStrings(text, s.@"error" orelse "") else try testing.expect(s.@"error" == null);
    }

    /// Waits for `id` to run, in the version it was given last.
    pub fn running(h: *H, id: []const u8) !void {
        for (0..4800) |_| {
            if (h.state(id).state == .running and !h.starting(id)) return;
            try sleep(50);
        }
        const s = h.state(id);
        std.debug.print("\n{s} did not run: {t} {s}\n", .{ id, s.state, s.@"error" orelse "" });
        return error.TimedOut;
    }

    // ---- calls ----

    pub const Call = struct {
        id: []const u8 = "probe",
        method: []const u8,
        /// As JSON text; null for none.
        params: ?[]const u8 = "{}",
        ms: u64 = 15_000,
        write: bool = false,
        caller: []const u8 = "app",
    };

    /// plugin.request, waited for here.
    pub fn request(h: *H, c: Call) !wp.WasmPlugins.Requested {
        const params: ?Value = if (c.params) |p| try parse(h.arena, p) else null;
        return h.w.request(h.arena, "r1", c.id, null, c.method, params, c.ms, c.write, c.caller);
    }

    fn answerOf(r: wp.WasmPlugins.Requested) !Value {
        return switch (r) {
            .ok => |v| v orelse .null,
            .fail => |f| {
                std.debug.print("\nfailed: {s}\n", .{f.@"error"});
                return error.CallFailed;
            },
        };
    }

    /// What a method of "probe" answers.
    pub fn call(h: *H, method: []const u8, params: []const u8) !Value {
        return answerOf(try h.request(.{ .method = method, .params = params }));
    }

    /// The same in a write method.
    pub fn writeCall(h: *H, method: []const u8, params: []const u8) !Value {
        return answerOf(try h.request(.{ .method = method, .params = params, .write = true }));
    }

    pub fn callOf(h: *H, id: []const u8, method: []const u8, params: []const u8) !Value {
        return answerOf(try h.request(.{ .id = id, .method = method, .params = params }));
    }

    pub fn writeCallOf(h: *H, id: []const u8, method: []const u8, params: []const u8) !Value {
        return answerOf(try h.request(.{ .id = id, .method = method, .params = params, .write = true }));
    }

    pub fn expectCall(h: *H, method: []const u8, params: []const u8, want: []const u8) !void {
        try expectJson(h.arena, want, try h.call(method, params));
    }

    pub fn expectFail(h: *H, c: Call, why: []const u8) !void {
        switch (try h.request(c)) {
            .ok => return error.ExpectedFailure,
            .fail => |f| try testing.expectEqualStrings(why, f.@"error"),
        }
    }

    /// The version of "probe" that answers.
    pub fn version(h: *H) ![]const u8 {
        return str((try h.call("info", "{}")).get("version"));
    }

    fn background(h: *H, comptime R: type) !*Bg(R) {
        const t = try gpa.create(Bg(R));
        t.* = .{ .arena = .init(gpa) };
        const C = struct {
            fn clean(ctx: *anyopaque) void {
                const x: *Bg(R) = @ptrCast(@alignCast(ctx));
                x.future.await(io);
                x.arena.deinit();
                gpa.destroy(x);
            }
        };
        try h.cleanups.append(gpa, .{ .ctx = t, .run = C.clean });
        return t;
    }

    fn runCall(h: *H, t: *Bg(wp.WasmPlugins.Requested), c: Call, params: ?Value) void {
        t.result = h.w.request(t.arena.allocator(), "r1", c.id, null, c.method, params, c.ms, c.write, c.caller);
        t.done.set(io);
    }

    /// A call answered in a task of its own (120 s).
    pub fn calling(h: *H, c: Call) !*Bg(wp.WasmPlugins.Requested) {
        var own = c;
        if (own.ms == 15_000) own.ms = 120_000;
        const t = try h.background(wp.WasmPlugins.Requested);
        const a = t.arena.allocator();
        own.method = try a.dupe(u8, c.method);
        const params: ?Value = if (c.params) |p| try parse(a, try a.dupe(u8, p)) else null;
        t.future = try io.concurrent(runCall, .{ h, t, own, params });
        return t;
    }

    fn runEvent(h: *H, t: *Bg(wp.Screened), instance: []const u8, value: Value) void {
        t.result = h.w.event(t.arena.allocator(), "r1", "probe", instance, null, value);
        t.done.set(io);
    }

    /// An event of the view `instance` of "probe", in a task of its own.
    pub fn event(h: *H, instance: []const u8, action: []const u8) !*Bg(wp.Screened) {
        const t = try h.background(wp.Screened);
        const a = t.arena.allocator();
        const value = try json.from(a, .{ .action = action, .key = "k", .value = .{ .tag = "none" } });
        t.future = try io.concurrent(runEvent, .{ h, t, try a.dupe(u8, instance), value });
        return t;
    }

    /// plugin.view.event with `value` (the event as JSON text), waited for here.
    pub fn eventAt(h: *H, request_id: []const u8, instance: ?[]const u8, place: ?[]const u8, value: []const u8) !wp.Screened {
        return h.w.event(h.arena, request_id, "probe", instance, place, try parse(h.arena, value));
    }

    pub fn press(h: *H, instance: []const u8, action: []const u8) !wp.Screened {
        const t = try h.event(instance, action);
        return t.wait();
    }

    pub fn view(_: *H, id: []const u8) values.ViewContext {
        return .{ .slot = "session-panel", .id = id, .app = app("web", 2) };
    }

    pub fn app(kind: []const u8, revision: u32) values.AppInfo {
        return .{ .kind = kind, .revision = revision, .settings = "{}" };
    }

    fn runDraw(h: *H, t: *Bg(wp.Drawn), asked: @import("../wasm/screens.zig").AskedView, v: values.ViewContext) void {
        t.result = h.w.draw(t.arena.allocator(), asked, v);
        t.done.set(io);
    }

    /// plugin.view.render, in a task of its own: asked for now.
    pub fn drawing(h: *H, instance: []const u8, v: values.ViewContext) !*Bg(wp.Drawn) {
        const t = try h.background(wp.Drawn);
        const asked = try h.w.askedView("probe", instance);
        t.future = try io.concurrent(runDraw, .{ h, t, asked, v });
        return t;
    }

    pub fn render(h: *H, instance: []const u8, v: values.ViewContext) !wp.Drawn {
        const t = try h.drawing(instance, v);
        return t.wait();
    }

    /// The tree of the view `id` as `instance`, which has to be drawn.
    pub fn drawn(h: *H, instance: []const u8, v: values.ViewContext) !@FieldType(wp.Drawn, "ok") {
        return switch (try h.render(instance, v)) {
            .ok => |x| x,
            .fail => |f| {
                std.debug.print("\nnot drawn: {s}\n", .{f});
                return error.NotDrawn;
            },
        };
    }

    /// The screen actions of an event, as JSON.
    pub fn actions(h: *H, got: wp.Screened) !Value {
        return switch (got) {
            .ok => |list| try protocol.toJson(h.arena, list),
            .fail => |f| {
                std.debug.print("\nthe event failed: {s}\n", .{f});
                return error.EventFailed;
            },
        };
    }

    pub fn expectEventFail(_: *H, got: wp.Screened, why: []const u8) !void {
        switch (got) {
            .ok => return error.ExpectedFailure,
            .fail => |f| try testing.expectEqualStrings(why, f),
        }
    }

    /// Waits until the method `method` of "probe" answers `want`.
    pub fn answers(h: *H, method: []const u8, want: []const u8) !void {
        const expected = try parse(h.arena, want);
        var last: Value = .null;
        for (0..200) |_| {
            last = try h.call(method, "{}");
            if (last.eql(expected)) return;
            try sleep(50);
        }
        std.debug.print("\n{s} answers {s}, not {s}\n", .{ method, try text_of(h.arena, last), want });
        return error.TimedOut;
    }

    /// What process.run of `command` says in "probe": its stdout, or why it does not run.
    pub fn run(h: *H, command: []const u8, args: []const []const u8) ![]const u8 {
        const r = try h.call("run", try text_of(h.arena, try json.from(h.arena, .{ .command = command, .args = args })));
        return str(r.get("error") orelse r.get("stdout"));
    }

    // ---- what is sent ----

    fn sentAt(h: *H, i: usize) ?[]const u8 {
        h.sent_mutex.lockUncancelable(io);
        defer h.sent_mutex.unlock(io);
        return if (i < h.sent.items.len) h.sent.items[i] else null;
    }

    /// The next message told to the Gasho server, within `ms`; null when none comes.
    pub fn recv(h: *H, ms: u64) !?Value {
        const from = now();
        while (true) {
            if (h.sentAt(h.taken)) |t| {
                h.taken += 1;
                return try parse(h.arena, t);
            }
            if (elapsedMs(from) >= ms) return null;
            try sleep(10);
        }
    }

    /// The next message of type `kind` (the others are dropped).
    pub fn recvOf(h: *H, kind: []const u8) !Value {
        while (try h.recv(30_000)) |m| {
            if (std.mem.eql(u8, str(m.get("type")), kind)) return m;
        }
        return error.TimedOut;
    }

    /// The messages of ui-host sent until none has come for a while.
    pub fn redraws(h: *H) ![]const Value {
        var seen: std.ArrayList(Value) = .empty;
        while (try h.recv(500)) |m| try seen.append(h.arena, m);
        return seen.items;
    }

    /// What lifecycle.changed told the part of `e` (the one it has now), in order, until now: a shared value set here
    /// is told after all of it.
    pub fn told(h: *H, e: protocol.DaemonPluginEntry) ![]const Value {
        var last = e;
        var shared = (try parse(h.arena, try text_of(h.arena, Value{ .object = e.shared })));
        try json.put(h.arena, &shared, "last", Value{ .bool = true });
        last.shared = shared.object;
        try h.update(&.{last});
        const mark = try parse(h.arena, "{\"what\":\"shared\",\"key\":\"last\"}");
        for (0..200) |_| {
            const got = try h.callOf(e.id, "changed", "{}");
            const list = Value.asArray(got) orelse return error.NotAList;
            for (list, 0..) |t, i| if (t.eql(mark)) return list[0..i];
            try sleep(50);
        }
        return error.NotTold;
    }
};
