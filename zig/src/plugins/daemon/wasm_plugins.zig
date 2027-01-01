// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The daemon parts of plugins of plugin API 2 (daemon/src/wasm_plugins.rs): WebAssembly components of world
//! gasho:plugin/daemon-plugin, run in gasho-daemon, in place of daemon.js (plugins.zig chooses). The Gasho server names
//! a plugin's component by its SHA-256; gasho-daemon gets it once over HTTP, checks it, keeps it with its compiled code,
//! and runs each in a store of its own. A part that traps is failed with why, and started again later; the others go on.
//! What is asked of a part being made ready waits for it, in the order it was asked. A new version is made ready beside
//! the one that runs, and takes the calls once it is; the one before ends when the calls it took have.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const http = @import("../../base/http.zig");
const log = @import("../../base/log.zig").log;
const BaseWhy = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const api = @import("../wasm/api.zig");
const cache = @import("../wasm/cache.zig");
const runtime = @import("../wasm/runtime.zig");
const screens = @import("../wasm/screens.zig");
const values = @import("../wasm/values.zig");
const views = @import("../wasm/views.zig");
const tree = @import("../wasm/tree.zig");
const core_mod = @import("../wasm/core.zig");
const why_mod = @import("../wasm/why.zig");
const wit = @import("../wasm/wit.zig");
const Why = why_mod.Why;
const imports = @import("imports.zig");
const trimmed = @import("plugins.zig").trimmed;
const jsSlice = @import("plugins.zig").jsSlice;

/// A part that ends this many times within the window is not started again (until it is changed).
const max_crashes = 5;
const crash_window_ms = 10 * 60 * 1000;
const backoff_ms: u64 = 1000;
const max_backoff_ms: u64 = 60_000;
/// How long `stop` may take.
pub const stop_ms: u64 = 5000;
/// How long a hook (session-stopped) is waited for.
const session_stop_ms: u64 = 5000;
/// How long a view's render and contributions may take, and a handler: the Gasho server waits a little longer.
const render_wait_ms: u64 = 10_000;
const event_wait_ms: u64 = 61_000;
/// How long the views wait to be asked for again once gasho-daemon is connected again.
pub const view_wait_ms: u64 = 60_000;
/// The most a component may be, in bytes.
const max_component = 64 << 20;
const stop_title_max = 120;
const stop_body_max = 300;
/// How long the calls of a retired part go on (plugin_host.rs DRAIN).
const drain_ms: u64 = 130_000;
/// How long what changed of the sessions is gathered before the parts are told: longer where it is only when they were
/// last used.
pub const sessions_wait_ms: u64 = 1000;
pub const activity_wait_ms: u64 = 10_000;
/// The plugin API whose daemon parts are told that the sessions changed.
const sessions_since = "2.2";
/// The plugin API whose views' handlers may write to GitHub.
pub const screens_write_since = "2.2";

pub const no_component = "このプラグインには、working server で動く component（daemon）がありません。";
pub const not_running = "このプラグインは、この working server で動いていません。";
pub const no_view = "この view はありません。開き直してください。";
pub const no_session = "このセッションは見つかりません。";
pub const stopped = "プラグインが止まりました。";
const too_many_crashes = "10分間に5回止まったので、起動し直すのをやめました。";
const failed_text = "処理に失敗しました。詳しくは、working server の gasho-daemon のログを見てください。";
/// What is said when no answer comes (plugins.rs NO_ANSWER).
pub const no_answer = "working server から応答がありません。";

const lifecycle_iface = "gasho:plugin/lifecycle";
const methods_iface = "gasho:plugin/methods";
const hooks_iface = "gasho:plugin/hooks";

/// When a session's turn started, and the tool it runs.
pub const Activity = struct {
    turn_started_at: ?u64 = null,
    tool: ?struct { name: []const u8, summary: ?[]const u8 = null, started_at: u64 } = null,
};

/// What gasho-daemon gives the parts. Every function may wait; results are in `arena`.
pub const PartHost = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// The sessions gasho-daemon tracks, now.
        sessions: *const fn (ctx: *anyopaque, arena: Allocator) anyerror![]const values.Session,
        activity: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) anyerror!Activity,
        /// The worktrees of the registered repositories and of the sessions.
        worktrees: *const fn (ctx: *anyopaque, arena: Allocator) anyerror![]const values.Worktree,
        /// The folders Gasho offers to start sessions in.
        folders: *const fn (ctx: *anyopaque, arena: Allocator) anyerror![]const []const u8,
        /// What runs for a command's name (wasm.commands).
        program: *const fn (ctx: *anyopaque, arena: Allocator, name: []const u8) anyerror![]const u8,
        /// Runs a command of the screens (a HubToDaemon as JSON, without its requestId): its command.result, as JSON.
        command: *const fn (ctx: *anyopaque, arena: Allocator, m: json.Value) anyerror!json.Value,
        /// Starts a session (sessions.launch, sessions.start).
        launch: *const fn (ctx: *anyopaque, arena: Allocator, options: imports.LaunchOptions) anyerror!json.Value,
        /// worktrees.remove-unused: the command.result, or by what it is used.
        remove_unused: *const fn (ctx: *anyopaque, arena: Allocator, options: imports.RemoveUnused) anyerror!imports.RemoveOutcome,
        /// The end of what the person and the agent said in a session (messages.rs).
        messages: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8, max: usize) anyerror!imports.MessagesOutcome,
        /// Whether a copy of the session can be asked, or why not, for the person.
        can_ask_copy: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8) anyerror!?[]const u8,
        /// Asks a copy of the session. Stopped once `stop` is set; returns once what the copy left is removed.
        ask_copy: *const fn (ctx: *anyopaque, arena: Allocator, id: []const u8, prompt: []const u8, options: imports.AskOptions, stop: *const @import("ask.zig").Stop) anyerror!imports.AskOutcome,
    };
};

/// Gets a component from the Gasho server.
pub const Fetch = struct {
    ctx: *anyopaque,
    /// The bytes in `arena`; on error.Failed, `why` says.
    get: *const fn (ctx: *anyopaque, arena: Allocator, plugin: []const u8, sha: []const u8, why: *[]const u8) anyerror![]const u8,
};

pub const Options = struct {
    /// Where the components and their compiled code are kept.
    cache_dir: []const u8,
    /// Where each part keeps its own files, one folder per plugin (the same as daemon.js's).
    data_dir: []const u8,
    machine_id: []const u8,
    machine_name: []const u8,
    send_ctx: *anyopaque,
    send: *const fn (ctx: *anyopaque, m: protocol.DaemonToHub) void,
    fetch: Fetch,
    host: PartHost,
    /// What plugins.zig does when what runs changed (plugin.status).
    changed_ctx: *anyopaque,
    changed: *const fn (ctx: *anyopaque) void,
    /// What the imports use (gh, attachments, assets).
    services: imports.Services,
};

/// Why a call failed: for the person (`user`), or to log.
pub const Fail = struct {
    @"error": []const u8,
    user: bool = true,

    /// What the person sees of a failure: an internal one is logged.
    pub fn visible(f: Fail) []const u8 {
        if (f.user) return f.@"error";
        log("plugin: {s}", .{f.@"error"});
        return failed_text;
    }

    /// A plugin-error the guest returned.
    fn of(arena: Allocator, e: json.Value) Allocator.Error!Fail {
        const message = json.Value.asString(e.get("val")) orelse "";
        const tag = json.Value.asString(e.get("tag")) orelse "";
        return .{ .@"error" = try arena.dupe(u8, message), .user = std.mem.eql(u8, tag, "user") };
    }
};

/// The component of a plugin's daemon part.
fn daemonComponent(entry: protocol.DaemonPluginEntry) ?protocol.PluginComponent {
    const wasm = entry.wasm orelse return null;
    for (wasm.components) |c| if (c.part == .daemon) return c;
    return null;
}

/// Whether gasho-daemon runs `entry`'s component (and not its daemon.js): it has one of part "daemon", for a plugin API 2
/// this gasho-daemon serves.
pub fn runsComponent(entry: protocol.DaemonPluginEntry) bool {
    const wasm = entry.wasm orelse return false;
    return api.serves(wasm.api) and daemonComponent(entry) != null;
}

/// What a part keeps as long as it runs: when any of it changes, the part is started anew.
const Version = struct {
    sha256: []const u8,
    api: []const u8,
    permissions: []const []const u8,
    commands: []const []const u8,
    hears_stop: bool,

    fn of(arena: Allocator, entry: protocol.DaemonPluginEntry) !?Version {
        const wasm = entry.wasm orelse return null;
        const c = daemonComponent(entry) orelse return null;
        var permissions: std.ArrayList([]const u8) = .empty;
        for (wasm.permissions orelse &.{}) |p| {
            const v = try protocol.toJson(arena, p);
            if (json.Value.asString(v)) |s| try permissions.append(arena, s);
        }
        return .{
            .sha256 = c.sha256,
            .api = wasm.api,
            .permissions = permissions.items,
            .commands = wasm.commands orelse &.{},
            .hears_stop = entry.session_stop == true,
        };
    }

    fn dupe(v: Version, arena: Allocator) Allocator.Error!Version {
        return .{
            .sha256 = try arena.dupe(u8, v.sha256),
            .api = try arena.dupe(u8, v.api),
            .permissions = try dupeList(arena, v.permissions),
            .commands = try dupeList(arena, v.commands),
            .hears_stop = v.hears_stop,
        };
    }

    fn eql(a: ?Version, b: ?Version) bool {
        const x = a orelse return b == null;
        const y = b orelse return false;
        return std.mem.eql(u8, x.sha256, y.sha256) and std.mem.eql(u8, x.api, y.api) and
            listEql(x.permissions, y.permissions) and listEql(x.commands, y.commands) and x.hears_stop == y.hears_stop;
    }
};

fn dupeList(arena: Allocator, list: []const []const u8) Allocator.Error![]const []const u8 {
    const out = try arena.alloc([]const u8, list.len);
    for (out, list) |*o, s| o.* = try arena.dupe(u8, s);
    return out;
}

fn listEql(a: []const []const u8, b: []const []const u8) bool {
    if (a.len != b.len) return false;
    for (a, b) |x, y| if (!std.mem.eql(u8, x, y)) return false;
    return true;
}

/// A plugin's entry, owned by its arena.
const Entry = struct {
    arena: std.heap.ArenaAllocator,
    run: bool,
    id: []const u8,
    settings: json.Value,
    shared: json.Value,
    /// wasm.components' daemon one.
    sha256: ?[]const u8,
    size: i64,
    version: ?Version,

    fn create(gpa: Allocator, e: protocol.DaemonPluginEntry) !*Entry {
        const x = try gpa.create(Entry);
        errdefer gpa.destroy(x);
        x.arena = .init(gpa);
        errdefer x.arena.deinit();
        const a = x.arena.allocator();
        const c = daemonComponent(e);
        const version = try Version.of(a, e);
        x.run = e.run;
        x.id = try a.dupe(u8, e.id);
        x.settings = try runtime.copy(a, .{ .object = e.settings });
        x.shared = try runtime.copy(a, .{ .object = e.shared });
        x.sha256 = if (c) |v| try a.dupe(u8, v.sha256) else null;
        x.size = if (c) |v| v.size else 0;
        x.version = if (version) |v| try v.dupe(a) else null;
        return x;
    }

    fn clone(e: *const Entry, gpa: Allocator) !*Entry {
        const x = try gpa.create(Entry);
        errdefer gpa.destroy(x);
        x.* = e.*;
        x.arena = .init(gpa);
        errdefer x.arena.deinit();
        const a = x.arena.allocator();
        x.id = try a.dupe(u8, e.id);
        x.settings = try runtime.copy(a, e.settings);
        x.shared = try runtime.copy(a, e.shared);
        x.sha256 = if (e.sha256) |s| try a.dupe(u8, s) else null;
        x.version = if (e.version) |v| try v.dupe(a) else null;
        return x;
    }

    fn destroy(e: *Entry) void {
        const gpa = e.arena.child_allocator;
        e.arena.deinit();
        gpa.destroy(e);
    }
};

/// A part that runs.
pub const Part = struct {
    plugins: *WasmPlugins,
    refs: std.atomic.Value(u32) = .init(1),
    arena: std.heap.ArenaAllocator,
    id: []const u8,
    version: Version,
    data_dir: []const u8,
    revision: u32 = 1,
    /// Guards settings, shared and told.
    mutex: Io.Mutex = .init,
    /// What the part reads (host.settings, shared.get), in `values_arena`. Not those of `told`: what the part sets
    /// itself is there before the Gasho server gives it to every part, and it is told of that too.
    values_arena: std.heap.ArenaAllocator,
    settings: json.Value = json.empty_object,
    shared: json.Value = json.empty_object,
    /// The settings and the shared values of the entry it was last told of.
    told_arena: std.heap.ArenaAllocator,
    told_settings: json.Value = json.empty_object,
    told_shared: json.Value = json.empty_object,
    inst: ?*runtime.Instance = null,
    core: core_mod.Core,
    ui: views.Ui,
    redraws: screens.Redraws,
    later: screens.Later,
    resources: imports.Resources = .{},
    /// The answers it owes.
    owed: std.atomic.Value(u32) = .init(0),
    stopping: std.atomic.Value(bool) = .init(false),
    /// Why it ended, once `ended` is set.
    why: []const u8 = stopped,
    ended: Io.Event = .unset,

    pub fn io(p: *const Part) Io {
        return p.plugins.io;
    }

    pub fn gpa(p: *const Part) Allocator {
        return p.plugins.gpa;
    }

    pub fn create(plugins: *WasmPlugins, id: []const u8, version: Version, data_dir: []const u8, settings: json.Value, shared: json.Value) !*Part {
        const g = plugins.gpa;
        const p = try g.create(Part);
        errdefer g.destroy(p);
        var arena: std.heap.ArenaAllocator = .init(g);
        errdefer arena.deinit();
        const a = arena.allocator();
        const own_id = try a.dupe(u8, id);
        const own_version = try version.dupe(a);
        const own_dir = try a.dupe(u8, data_dir);
        var values_arena: std.heap.ArenaAllocator = .init(g);
        errdefer values_arena.deinit();
        var told_arena: std.heap.ArenaAllocator = .init(g);
        errdefer told_arena.deinit();
        const s = try runtime.copy(values_arena.allocator(), settings);
        const h = try runtime.copy(values_arena.allocator(), shared);
        const ts = try runtime.copy(told_arena.allocator(), settings);
        const th = try runtime.copy(told_arena.allocator(), shared);
        p.* = .{
            .plugins = plugins,
            .arena = arena,
            .id = own_id,
            .version = own_version,
            .data_dir = own_dir,
            .values_arena = values_arena,
            .settings = s,
            .shared = h,
            .told_arena = told_arena,
            .told_settings = ts,
            .told_shared = th,
            .core = .init(g),
            .ui = undefined,
            .redraws = .{ .gpa = g, .io = plugins.io, .ctx = p, .tell = tellRedraw },
            .later = .{ .gpa = g, .io = plugins.io, .ctx = p, .tell = tellScreen },
        };
        p.ui = .{ .gpa = g, .io = plugins.io, .inst = undefined, .core = &p.core, .revision = 1 };
        return p;
    }

    pub fn ref(p: *Part) *Part {
        _ = p.refs.fetchAdd(1, .monotonic);
        return p;
    }

    pub fn release(p: *Part) void {
        if (p.refs.fetchSub(1, .acq_rel) != 1) return;
        const g = p.gpa();
        // The instance first: no request comes of it any more.
        if (p.inst) |i| i.destroy();
        p.redraws.deinit();
        p.later.deinit();
        p.ui.deinit();
        p.core.deinit();
        p.resources.deinit(g, p.io());
        p.values_arena.deinit();
        p.told_arena.deinit();
        p.arena.deinit();
        g.destroy(p);
    }

    /// The plugin's shared value the Gasho server took.
    pub fn keepShared(p: *Part, key: []const u8, value: json.Value) !void {
        p.mutex.lockUncancelable(p.io());
        defer p.mutex.unlock(p.io());
        var next: std.heap.ArenaAllocator = .init(p.gpa());
        errdefer next.deinit();
        const a = next.allocator();
        const settings = try runtime.copy(a, p.settings);
        var shared = try runtime.copy(a, p.shared);
        try json.put(a, &shared, try a.dupe(u8, key), try runtime.copy(a, value));
        p.replaceValues(next, settings, shared);
    }

    /// What the part reads, made anew: what it held before is freed, so that it does not grow with each change. Under
    /// the mutex.
    fn replaceValues(p: *Part, arena: std.heap.ArenaAllocator, settings: json.Value, shared: json.Value) void {
        p.values_arena.deinit();
        p.values_arena = arena;
        p.settings = settings;
        p.shared = shared;
    }

    /// Issues lifecycle.changed.
    fn changed(p: *Part, what: []const u8, key: ?[]const u8) void {
        const inst = p.inst orelse return;
        const args = [_]json.Value{ .{ .string = what }, if (key) |k| .{ .string = k } else .null };
        const call = inst.call(lifecycle_iface, "changed", &args, runtime.render_limit_ms, null) catch return;
        // Its answer says nothing: a trap ends the instance.
        call.release();
    }

    /// Tells it what changed in its entry since it was last told: its settings, its shared values.
    fn tell(p: *Part, now: *const Entry) !void {
        var arena: std.heap.ArenaAllocator = .init(p.gpa());
        defer arena.deinit();
        const a = arena.allocator();
        var settings_changed = false;
        var keys: std.ArrayList([]const u8) = .empty;
        {
            p.mutex.lockUncancelable(p.io());
            defer p.mutex.unlock(p.io());
            settings_changed = !p.told_settings.eql(now.settings);
            const was = p.told_shared;
            if (!was.eql(now.shared)) {
                for (now.shared.object.keys(), now.shared.object.values()) |k, v| {
                    const old = was.get(k);
                    if (old == null or !old.?.eql(v)) try keys.append(a, try a.dupe(u8, k));
                }
                for (was.object.keys()) |k| if (now.shared.get(k) == null) try keys.append(a, try a.dupe(u8, k));
            }
            var next: std.heap.ArenaAllocator = .init(p.gpa());
            errdefer next.deinit();
            const s = try runtime.copy(next.allocator(), now.settings);
            const h = try runtime.copy(next.allocator(), now.shared);
            // What the part reads.
            if (settings_changed or keys.items.len > 0) {
                var values_next: std.heap.ArenaAllocator = .init(p.gpa());
                errdefer values_next.deinit();
                const va = values_next.allocator();
                const read_settings = try runtime.copy(va, if (settings_changed) now.settings else p.settings);
                const read_shared = try runtime.copy(va, if (keys.items.len > 0) now.shared else p.shared);
                p.replaceValues(values_next, read_settings, read_shared);
            }
            p.told_arena.deinit();
            p.told_arena = next;
            p.told_settings = s;
            p.told_shared = h;
        }
        if (settings_changed) p.changed("settings", null);
        for (keys.items) |k| p.changed("shared", k);
    }

    /// Why it no longer answers, once it has said.
    fn whyEnded(p: *Part, arena: Allocator) []const u8 {
        p.ended.waitTimeout(p.io(), timeout(2000)) catch return stopped;
        return arena.dupe(u8, p.why) catch stopped;
    }

    fn drained(p: *Part, ms: u64) Io.Cancelable!void {
        const from = Io.Clock.awake.now(p.io());
        while (p.owed.load(.seq_cst) > 0) {
            if (from.untilNow(p.io(), .awake).toMilliseconds() >= ms) return;
            try p.io().sleep(.fromMilliseconds(10), .awake);
        }
    }

    /// lifecycle.stop, then the instance is closed. `drain`: the calls it took go on first until they end.
    fn stop(p: *Part, drain: bool) Io.Cancelable!void {
        if (p.stopping.swap(true, .seq_cst)) return;
        const inst = p.inst orelse return;
        var cancel: ?error{Canceled} = null;
        if (!p.ended.isSet()) {
            if (inst.call(lifecycle_iface, "stop", &.{}, stop_ms, null)) |call| {
                const old = p.io().swapCancelProtection(.blocked);
                defer _ = p.io().swapCancelProtection(old);
                call.waitTimeout(p.io(), stop_ms) catch {};
                call.release();
            } else |_| {}
            if (drain) p.drained(drain_ms) catch |e| {
                cancel = e;
            };
        }
        inst.close();
        p.resources.stopAll(p.io());
        if (cancel) |e| return e;
    }
};

fn timeout(ms: u64) Io.Timeout {
    return .{ .duration = .{ .raw = .fromMilliseconds(@intCast(ms)), .clock = .awake } };
}

fn tellRedraw(ctx: *anyopaque, instance: ?[]const u8) void {
    const p: *Part = @ptrCast(@alignCast(ctx));
    p.plugins.send(if (instance) |i|
        .{ .@"plugin.view.invalidate" = .{ .instance = i, .plugin = p.id } }
    else
        .{ .@"plugin.view.refresh" = .{ .plugin = p.id } });
}

/// What a part asked of a screen, as the protocol has it; none (and a line of the log) when it is not that.
fn screenActions(arena: Allocator, texts: []const []const u8) ![]const protocol.PluginScreenAction {
    var list: json.Array = .empty;
    for (texts) |t| try list.append(arena, try json.parse(arena, try arena.dupe(u8, t)));
    return protocol.fromJson([]const protocol.PluginScreenAction, arena, .{ .array = list });
}

fn tellScreen(ctx: *anyopaque, instance: []const u8, actions: []const []const u8) void {
    const p: *Part = @ptrCast(@alignCast(ctx));
    var arena: std.heap.ArenaAllocator = .init(p.gpa());
    defer arena.deinit();
    const parsed = screenActions(arena.allocator(), actions) catch |e| {
        log("plugin: what it asks of a screen cannot be told: {t}", .{e});
        return;
    };
    p.plugins.send(.{ .@"plugin.view.screen" = .{ .actions = parsed, .instance = instance, .plugin = p.id } });
}

/// Who waits for a part being made ready, in order.
const Ticket = struct {
    given: Io.Event = .unset,
    /// A ref, or null with `why`.
    part: ?*Part = null,
    why: []const u8 = not_running,
    /// The waiter's, for a why that the slot may free before the waiter reads it.
    arena: ?Allocator = null,
    /// The one behind, given the part once this one has issued its call.
    next: ?*Ticket = null,
};

const Failure = struct {
    /// The version that failed (null: the plugin has no daemon component).
    sha: ?[]u8,
    version: ?[]u8,
    @"error": []u8,
    /// It will be started again.
    retry: bool,

    fn deinit(f: Failure, gpa: Allocator) void {
        if (f.sha) |s| gpa.free(s);
        if (f.version) |v| gpa.free(v);
        gpa.free(f.@"error");
    }
};

const Slot = struct {
    serial: u64,
    entry: *Entry,
    /// The part taking the calls (a ref).
    part: ?*Part = null,
    /// The start under way, told from another by its number; its version's key (owned).
    starting: u64 = 0,
    starting_key: ?[]u8 = null,
    waiting: std.ArrayList(*Ticket) = .empty,
    failed: ?Failure = null,
    crashes: std.ArrayList(Io.Timestamp) = .empty,
    backoff: u64 = backoff_ms,
    restart: u64 = 0,

    fn isStarting(s: *const Slot, start: u64) bool {
        return s.starting_key != null and s.starting == start;
    }

    /// Makes nothing ready any more, now or later.
    fn giveUpStart(s: *Slot, gpa: Allocator) void {
        if (s.starting_key) |k| gpa.free(k);
        s.starting_key = null;
        s.restart += 1;
    }

    fn setFailed(s: *Slot, gpa: Allocator, f: ?Failure) void {
        if (s.failed) |old| old.deinit(gpa);
        s.failed = f;
    }

    fn destroy(s: *Slot, gpa: Allocator) void {
        s.giveUpStart(gpa);
        s.setFailed(gpa, null);
        s.crashes.deinit(gpa);
        s.waiting.deinit(gpa);
        s.entry.destroy();
        if (s.part) |p| p.release();
        gpa.destroy(s);
    }
};

/// What tells versions apart, as text.
fn versionKey(arena: Allocator, v: ?Version) Allocator.Error![]const u8 {
    const x = v orelse return "";
    return std.fmt.allocPrint(arena, "{s}\n{s}\n{s}\n{s}\n{any}", .{
        x.sha256,
        x.api,
        try std.mem.join(arena, ",", x.permissions),
        try std.mem.join(arena, ",", x.commands),
        x.hears_stop,
    });
}

/// The sessions as the parts were told of them last, or will be.
const Told = struct {
    arena: ?std.heap.ArenaAllocator = null,
    /// The sessions as text, one each, sorted by id: whole, and without when they were last used.
    whole: []const []const u8 = &.{},
    but_activity: []const []const u8 = &.{},
    /// When they are told, and which telling that is: an earlier one takes its place.
    due: ?Io.Timestamp = null,
    serial: u64 = 0,
};

pub const Drawn = union(enum) {
    ok: views.Drawn,
    /// The message of the error, for the person.
    fail: []const u8,
};

pub const Screened = union(enum) { ok: []const protocol.PluginScreenAction, fail: []const u8 };

pub const HubAnswer = union(enum) { ok: ?json.Value, fail: []const u8 };

/// An answer to plugin.shared.set or plugin.hub.call, waited for by an import.
pub const Waiter = struct {
    arena: Allocator,
    done: Io.Event = .unset,
    result: ?json.Value = null,
    @"error": ?[]const u8 = null,

    pub fn wait(w: *Waiter, io: Io, ms: u64) Io.Cancelable!bool {
        w.done.waitTimeout(io, timeout(ms)) catch |e| switch (e) {
            error.Timeout => return false,
            error.Canceled => return error.Canceled,
        };
        return true;
    }
};

pub const WasmPlugins = struct {
    gpa: Allocator,
    io: Io,
    opts: Options,
    /// Guards rt and rt_error.
    engine_mutex: Io.Mutex = .init,
    rt: ?*runtime.Runtime = null,
    rt_error: ?[]const u8 = null,
    turns: cache.Turns = .{},
    mutex: Io.Mutex = .init,
    slots: std.StringArrayHashMapUnmanaged(*Slot) = .empty,
    serial: u64 = 0,
    closed: bool = false,
    shared_asks: std.StringHashMapUnmanaged(*Waiter) = .empty,
    hub_asks: std.StringHashMapUnmanaged(*Waiter) = .empty,
    next_ask: u64 = 0,
    /// The Gasho server relays hub.call to the hub parts (hub.features "plugin.hub").
    relays_hub: bool = false,
    /// view_wait_ms, but for the tests.
    view_wait_ms: u64 = view_wait_ms,
    told: Told = .{},
    /// What machine.name said (in `name_arena`).
    machine_name: ?[]const u8 = null,
    name_arena: std.heap.ArenaAllocator,
    /// The views the screens show, whether their parts run or not.
    asked: screens.AskedViews,
    /// The commands the parts run.
    commands: imports.Commands,
    group: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, opts: Options) Allocator.Error!*WasmPlugins {
        const w = try gpa.create(WasmPlugins);
        w.* = .{
            .gpa = gpa,
            .io = io,
            .opts = opts,
            .name_arena = .init(gpa),
            .asked = .{ .gpa = gpa, .io = io },
            .commands = imports.Commands.init(gpa, io),
        };
        return w;
    }

    /// Ends what runs and frees it.
    pub fn destroy(w: *WasmPlugins) void {
        const gpa = w.gpa;
        w.stopAll();
        w.group.cancel(w.io);
        for (w.slots.keys(), w.slots.values()) |k, s| {
            s.destroy(gpa);
            gpa.free(k);
        }
        w.slots.deinit(gpa);
        w.shared_asks.deinit(gpa);
        w.hub_asks.deinit(gpa);
        if (w.told.arena) |*a| a.deinit();
        w.name_arena.deinit();
        w.asked.deinit();
        w.turns.deinit(gpa);
        w.commands.deinit();
        if (w.rt) |rt| rt.destroy();
        if (w.rt_error) |e| gpa.free(e);
        gpa.destroy(w);
    }

    pub fn send(w: *WasmPlugins, m: protocol.DaemonToHub) void {
        w.opts.send(w.opts.send_ctx, m);
    }

    fn notify(w: *WasmPlugins) void {
        w.opts.changed(w.opts.changed_ctx);
    }

    fn spawn(w: *WasmPlugins, comptime func: anytype, args: std.meta.ArgsTuple(@TypeOf(func))) bool {
        w.group.concurrent(w.io, func, args) catch |e| {
            log("plugin: a task could not be started: {t}", .{e});
            return false;
        };
        return true;
    }

    fn engine(w: *WasmPlugins, arena: Allocator, why: *[]const u8) !*runtime.Runtime {
        w.engine_mutex.lockUncancelable(w.io);
        defer w.engine_mutex.unlock(w.io);
        if (w.rt) |rt| return rt;
        if (w.rt_error == null) {
            var said: []const u8 = "";
            if (runtime.Runtime.create(w.gpa, w.io, &said)) |rt| {
                w.rt = rt;
                return rt;
            } else |e| {
                if (e != error.Failed) said = @errorName(e);
                w.rt_error = try std.fmt.allocPrint(w.gpa, "wasmtime を用意できませんでした：{s}", .{said});
            }
        }
        why.* = try arena.dupe(u8, w.rt_error.?);
        return error.Failed;
    }

    /// The plugins whose components should run here (plugins.zig gives only those): the others stop.
    pub fn update(w: *WasmPlugins, entries: []const protocol.DaemonPluginEntry) !void {
        const gpa = w.gpa;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var starts: std.ArrayList(struct { []const u8, u64 }) = .empty;
        var stops: std.ArrayList(*Part) = .empty;
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const ids = try a.alloc([]const u8, entries.len);
            for (ids, entries) |*id, e| id.* = e.id;
            w.opts.services.assets_only(w.opts.services.ctx, ids);
            var i: usize = 0;
            while (i < w.slots.count()) {
                const id = w.slots.keys()[i];
                const wanted = for (ids) |x| {
                    if (std.mem.eql(u8, x, id)) break true;
                } else false;
                if (wanted) {
                    i += 1;
                    continue;
                }
                const s = w.slots.values()[i];
                if (w.halt(s)) |p| try stops.append(a, p);
                s.destroy(gpa);
                w.slots.orderedRemoveAt(i);
                gpa.free(id);
            }
            for (entries) |e| {
                var made = try Entry.create(gpa, e);
                var fresh = false;
                const slot = w.slots.get(e.id) orelse blk: {
                    errdefer made.destroy();
                    const s = try gpa.create(Slot);
                    errdefer gpa.destroy(s);
                    const key = try gpa.dupe(u8, e.id);
                    errdefer gpa.free(key);
                    w.serial += 1;
                    s.* = .{ .serial = w.serial, .entry = made };
                    try w.slots.put(gpa, key, s);
                    fresh = true;
                    break :blk s;
                };
                const was = if (fresh) null else slot.entry;
                slot.entry = made;
                defer if (was) |x| x.destroy();
                const version_changed = if (was) |x| !x.run or !Version.eql(x.version, made.version) else false;
                if (!made.run) {
                    slot.setFailed(gpa, null);
                    slot.crashes.clearRetainingCapacity();
                    if (w.halt(slot)) |p| try stops.append(a, p);
                    continue;
                }
                if (fresh or version_changed) {
                    slot.setFailed(gpa, null);
                    slot.crashes.clearRetainingCapacity();
                    slot.backoff = backoff_ms;
                }
                // Also when another version is wanted: until that one runs, this one goes on answering.
                if (slot.part) |p| p.tell(slot.entry) catch |err| log("plugin {s}: not told what changed: {t}", .{ slot.entry.id, err });
                const key = try versionKey(a, slot.entry.version);
                if (runsWanted(slot)) {
                    // Another version was asked for meanwhile, and is not any more.
                    slot.giveUpStart(gpa);
                    continue;
                }
                if (slot.starting_key) |k| if (std.mem.eql(u8, k, key)) continue;
                if (slot.failed) |f| if (std.mem.eql(u8, f.version orelse "", key)) continue;
                // What runs goes on until this version is ready.
                slot.giveUpStart(gpa);
                try starts.append(a, .{ try a.dupe(u8, slot.entry.id), slot.serial });
            }
        }
        for (stops.items) |p| w.stopLater(p, true);
        for (starts.items) |s| w.start(s[0], s[1]);
        w.notify();
    }

    fn runsWanted(s: *const Slot) bool {
        const p = s.part orelse return false;
        return Version.eql(p.version, s.entry.version);
    }

    /// Takes the part off its slot (to stop it): nothing is made ready any more, and what waits for it is refused. Under
    /// the lock.
    fn halt(w: *WasmPlugins, s: *Slot) ?*Part {
        s.giveUpStart(w.gpa);
        w.refuseWaiting(s, not_running);
        const p = s.part;
        s.part = null;
        return p;
    }

    /// Under the lock.
    fn refuseWaiting(w: *WasmPlugins, s: *Slot, why: []const u8) void {
        for (s.waiting.items) |t| {
            t.why = if (t.arena) |a| a.dupe(u8, why) catch stopped else stopped;
            t.given.set(w.io);
        }
        s.waiting.clearRetainingCapacity();
    }

    fn stopTask(p: *Part, drain: bool) Io.Cancelable!void {
        defer p.release();
        try p.stop(drain);
    }

    /// Stops it in a task; takes the ref.
    fn stopLater(w: *WasmPlugins, p: *Part, drain: bool) void {
        if (!w.spawn(stopTask, .{ p, drain })) stopTask(p, false) catch {};
    }

    fn start(w: *WasmPlugins, id: []const u8, serial: u64) void {
        const gpa = w.gpa;
        var number: u64 = 0;
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            if (w.closed) return;
            const slot = w.slotOf(id, serial) orelse return;
            var arena: std.heap.ArenaAllocator = .init(gpa);
            defer arena.deinit();
            const key = versionKey(arena.allocator(), slot.entry.version) catch return;
            if (slot.starting_key) |k| gpa.free(k);
            slot.starting_key = gpa.dupe(u8, key) catch null;
            if (slot.starting_key == null) return;
            w.serial += 1;
            number = w.serial;
            slot.starting = number;
        }
        const owned = gpa.dupe(u8, id) catch return;
        if (!w.spawn(runSlot, .{ w, owned, serial, number })) gpa.free(owned);
    }

    /// The slot of `id` and `serial`. Under the lock.
    fn slotOf(w: *WasmPlugins, id: []const u8, serial: u64) ?*Slot {
        const s = w.slots.get(id) orelse return null;
        return if (s.serial == serial) s else null;
    }

    fn entryOf(w: *WasmPlugins, id: []const u8, serial: u64, number: u64) !?*Entry {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        const s = w.slotOf(id, serial) orelse return null;
        if (!s.isStarting(number)) return null;
        return try s.entry.clone(w.gpa);
    }

    fn wantedStart(w: *WasmPlugins, id: []const u8, serial: u64, number: u64) bool {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        const s = w.slotOf(id, serial) orelse return false;
        return !w.closed and s.isStarting(number);
    }

    /// The component's bytes, checked: from the cache, or got from the Gasho server and kept. `retry`: to try again later
    /// (it could not be got).
    fn componentBytes(w: *WasmPlugins, arena: Allocator, id: []const u8, sha: []const u8, size: i64, why: *[]const u8, retry: *bool) ![]const u8 {
        if (!cache.isSha256(sha)) {
            why.* = cache.sha256_mismatch;
            return error.Failed;
        }
        const c: cache.Cache = .{ .dir = w.opts.cache_dir };
        if (try c.kept(arena, w.io, sha)) |b| return b;
        if (size < 0 or size > max_component) {
            why.* = try std.fmt.allocPrint(arena, "component が大きすぎます（{d} バイト）。", .{size});
            return error.Failed;
        }
        const bytes = w.opts.fetch.get(w.opts.fetch.ctx, arena, id, sha, why) catch |e| {
            if (e == error.Failed) retry.* = true;
            return e;
        };
        if (!cache.verify(bytes, sha)) {
            why.* = cache.sha256_mismatch;
            return error.Failed;
        }
        var said: []const u8 = "";
        c.keep(arena, w.io, sha, bytes, &said) catch |e| {
            if (e != error.Failed) return e;
            log("plugin {s}: could not keep its component: {s}", .{ id, said });
        };
        return bytes;
    }

    /// Gets the component (from the cache, or the Gasho server), checks it, and runs it until it ends.
    fn runSlot(w: *WasmPlugins, id: []u8, serial: u64, number: u64) Io.Cancelable!void {
        const gpa = w.gpa;
        defer gpa.free(id);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const entry = (w.entryOf(id, serial, number) catch return) orelse return;
        defer entry.destroy();
        const version = entry.version orelse return w.failText(id, serial, number, no_component, false);
        var said: []const u8 = "";
        var retry = false;
        const bytes = w.componentBytes(a, id, version.sha256, entry.size, &said, &retry) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            return w.failText(id, serial, number, if (e == error.Failed) said else @errorName(e), retry);
        };
        var why: ?Why = null;
        const part = w.instantiate(a, entry, version, bytes, serial, number, &why) catch |e| {
            if (e == error.Canceled) return error.Canceled;
            const x: Why = why orelse Why.print(a, "{t}", .{e}) catch return;
            w.fail(id, serial, number, x, false);
            if (why) |v| v.deinit(gpa);
            return;
        };
        defer part.release();
        const inst = part.inst.?;
        // lifecycle.run first, so that what changed while it was starting is told after it has begun.
        var run_task: ?Io.Future(Io.Cancelable!void) = null;
        if (inst.call(lifecycle_iface, "run", &.{}, runtime.render_limit_ms, null)) |call| {
            if (w.io.concurrent(watchRun, .{ w, call })) |f| {
                run_task = f;
            } else |_| call.release();
        } else |_| {}
        defer if (run_task) |*f| f.cancel(w.io) catch {};
        var before: ?*Part = null;
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const slot = w.slotOf(id, serial);
            if (slot == null or !slot.?.isStarting(number)) {
                w.stopLater(part.ref(), false);
                return;
            }
            const s = slot.?;
            if (s.starting_key) |k| gpa.free(k);
            s.starting_key = null;
            // What `update` changed while it was starting is only in the slot: told in the same lock.
            part.tell(s.entry) catch {};
            before = s.part;
            s.part = part.ref();
            s.setFailed(gpa, null);
            w.give(s, part);
        }
        log("plugin {s}: its component {s} runs", .{ id, version.sha256[0..@min(12, version.sha256.len)] });
        w.notify();
        if (before) |b| {
            if (std.mem.eql(u8, b.version.sha256, version.sha256)) {
                // plugin.status is the same: the Gasho server does not know that the views are gone.
                for (b.ui.instances(a) catch &.{}) |instance| {
                    w.send(.{ .@"plugin.view.invalidate" = .{ .instance = instance, .plugin = id } });
                }
            }
            w.stopLater(b, true);
        }
        try inst.ended.wait(w.io);
        var x: Why = if (!part.stopping.load(.seq_cst) and inst.why != null)
            inst.why.?.dupe(gpa) catch return
        else
            Why.of(gpa, stopped) catch return;
        defer x.deinit(gpa);
        part.why = part.arena.allocator().dupe(u8, x.said) catch stopped;
        part.ended.set(w.io);
        part.resources.stopAll(w.io);
        w.ended(id, serial, part, x);
    }

    fn watchRun(w: *WasmPlugins, call: *runtime.Call) Io.Cancelable!void {
        defer call.release();
        try call.wait(w.io);
        const ok = call.ok orelse return;
        const e = ok.get("err") orelse return;
        log("plugin: run failed: {s}", .{json.Value.asString(e.get("val")) orelse ""});
    }

    /// Gives the first of those that wait the part; each gives the next once it has issued its call. Under the lock.
    fn give(w: *WasmPlugins, s: *Slot, part: *Part) void {
        if (s.waiting.items.len == 0) return;
        for (s.waiting.items[0 .. s.waiting.items.len - 1], s.waiting.items[1..]) |t, n| t.next = n;
        const first = s.waiting.items[0];
        first.part = part.ref();
        s.waiting.clearRetainingCapacity();
        first.given.set(w.io);
    }

    /// Passes the part on to the next in line.
    fn passOn(w: *WasmPlugins, t: *Ticket) void {
        const n = t.next orelse return;
        t.next = null;
        n.part = t.part.?.ref();
        n.given.set(w.io);
    }

    /// The component compiled (or its compiled code), and started: the part once init answered. On error.Failed, `why`
    /// (of the gpa) says.
    fn instantiate(
        w: *WasmPlugins,
        a: Allocator,
        entry: *const Entry,
        version: Version,
        bytes: []const u8,
        serial: u64,
        number: u64,
        why: *?Why,
    ) !*Part {
        const gpa = w.gpa;
        var said: []const u8 = "";
        errdefer if (why.* == null and said.len > 0) {
            why.* = Why.of(gpa, said) catch null;
        };
        const rt = try w.engine(a, &said);
        const Asked = struct {
            w: *WasmPlugins,
            id: []const u8,
            serial: u64,
            number: u64,

            fn isWanted(x: @This()) bool {
                return x.w.wantedStart(x.id, x.serial, x.number);
            }
        };
        const asked: Asked = .{ .w = w, .id = entry.id, .serial = serial, .number = number };
        var compile_said: []const u8 = "";
        const loaded = (w.turns.load(gpa, w.io, .{ .dir = w.opts.cache_dir }, a, rt, version.sha256, bytes, asked, Asked.isWanted, &compile_said) catch |e| {
            said = try std.fmt.allocPrint(a, "component を読めませんでした：{s}", .{if (e == error.Failed) compile_said else @errorName(e)});
            return error.Failed;
        }) orelse {
            said = stopped;
            return error.Failed;
        };
        defer rt.freeComponent(loaded.component);
        if (loaded.compiled) log("plugin {s}: compiled its component", .{entry.id});
        const data_dir = try std.fmt.allocPrint(a, "{s}/{s}", .{ w.opts.data_dir, entry.id });
        fs.makeDirs(w.io, data_dir, 0o700) catch |e| {
            said = try std.fmt.allocPrint(a, "{s}: {s}", .{ data_dir, try @import("../../base/why.zig").osError(a, e) });
            return error.Failed;
        };
        const info = try rt.info(a, loaded.component);
        for ([_][]const u8{ lifecycle_iface, hooks_iface, methods_iface }) |iface| {
            if (!runtime.exports(info, iface)) {
                said = if (std.mem.eql(u8, iface, methods_iface))
                    "component に gasho:plugin/methods がありません。"
                else
                    try std.fmt.allocPrint(a, "no exported instance named `{s}@{s}`", .{ iface, api.wit });
                return error.Failed;
            }
        }
        const revision = views.Ui.revisionOf(info) orelse {
            said = try std.fmt.allocPrint(a, "no exported instance named `gasho:plugin/ui@{s}`", .{api.wit});
            return error.Failed;
        };
        const part = try Part.create(w, entry.id, version, data_dir, entry.settings, entry.shared);
        errdefer part.release();
        part.revision = revision;
        part.ui.revision = revision;
        var cannot: []const u8 = "";
        part.inst = rt.instantiate(a, loaded.component, data_dir, try runtime.importsOf(a, info, wit.daemon_world), .{
            .ctx = part,
            .request = imports.onRequest,
            .dropped = imports.onDropped,
            .log = imports.onLog,
            .stream = imports.onStream,
        }, &cannot) catch |e| {
            if (e != error.Failed) return e;
            said = try std.fmt.allocPrint(a, "component を始められませんでした：{s}", .{cannot});
            return error.Failed;
        };
        const inst = part.inst.?;
        part.ui.inst = inst;
        inst.ready() catch |e| {
            if (e != error.Failed) return e;
            why.* = try inst.start_error.?.dupe(gpa);
            return error.Failed;
        };
        // Running once init has answered.
        const call = try inst.call(lifecycle_iface, "init", &.{}, runtime.render_limit_ms, null);
        defer call.release();
        try call.wait(w.io);
        if (call.err) |e| {
            why.* = try Why.ended(gpa, e);
            return error.Failed;
        }
        if (call.ok) |ok| if (ok.get("err")) |e| {
            why.* = try Why.of(gpa, json.Value.asString(e.get("val")) orelse "");
            return error.Failed;
        };
        return part;
    }

    fn failText(w: *WasmPlugins, id: []const u8, serial: u64, number: u64, text: []const u8, retry: bool) void {
        const x = Why.of(w.gpa, text) catch return;
        defer x.deinit(w.gpa);
        w.fail(id, serial, number, x, retry);
    }

    fn fail(w: *WasmPlugins, id: []const u8, serial: u64, number: u64, x: Why, retry: bool) void {
        const gpa = w.gpa;
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const s = w.slotOf(id, serial) orelse return;
            // Replaced while it was starting: the one that took its place goes on.
            if (!s.isStarting(number)) return;
            const key = s.starting_key.?;
            s.starting_key = null;
            const text = why_mod.cut(x.said);
            const owned = gpa.dupe(u8, text) catch {
                gpa.free(key);
                return;
            };
            // A part that runs goes on, and nothing waits then.
            s.setFailed(gpa, .{ .sha = if (s.entry.sha256) |h| gpa.dupe(u8, h) catch null else null, .version = key, .@"error" = owned, .retry = retry });
            w.refuseWaiting(s, owned);
        }
        log("plugin {s}: its component does not run: {s}", .{ id, why_mod.cut(x.logged) });
        if (retry) w.restartLater(id, serial);
        w.notify();
    }

    /// The part ended: failed with why, and started again later, unless it was stopped.
    fn ended(w: *WasmPlugins, id: []const u8, serial: u64, part: *Part, x: Why) void {
        const gpa = w.gpa;
        const again = blk: {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const s = w.slotOf(id, serial) orelse return;
            // Stopped (or replaced): nothing failed.
            if (s.part != part) return;
            const wanted = runsWanted(s);
            s.part = null;
            part.release();
            if (!wanted) {
                // Another version is made ready, or could not be: that one is started, not this.
                log("plugin {s}: the component before stopped: {s}", .{ id, why_mod.cut(x.logged) });
                break :blk false;
            }
            const now = Io.Clock.awake.now(w.io);
            var i: usize = 0;
            while (i < s.crashes.items.len) {
                if (s.crashes.items[i].durationTo(now).toMilliseconds() < crash_window_ms) i += 1 else _ = s.crashes.orderedRemove(i);
            }
            s.crashes.append(gpa, now) catch {};
            log("plugin {s}: its component stopped: {s}", .{ id, why_mod.cut(x.logged) });
            const many = s.crashes.items.len >= max_crashes;
            const error_text = why_mod.cut(x.said);
            const text = if (many) std.fmt.allocPrint(gpa, "{s} {s}", .{ error_text, too_many_crashes }) catch return else gpa.dupe(u8, error_text) catch return;
            var arena: std.heap.ArenaAllocator = .init(gpa);
            defer arena.deinit();
            const key = versionKey(arena.allocator(), part.version) catch "";
            s.setFailed(gpa, .{
                .sha = gpa.dupe(u8, part.version.sha256) catch null,
                .version = gpa.dupe(u8, key) catch null,
                .@"error" = text,
                .retry = !many,
            });
            break :blk !many;
        };
        if (again) w.restartLater(id, serial);
        w.notify();
    }

    fn restartLater(w: *WasmPlugins, id: []const u8, serial: u64) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        const s = w.slotOf(id, serial) orelse return;
        const wait = s.backoff;
        s.backoff = @min(s.backoff * 2, max_backoff_ms);
        s.restart += 1;
        const owned = w.gpa.dupe(u8, id) catch return;
        if (!w.spawn(restartTask, .{ w, owned, serial, s.restart, wait })) w.gpa.free(owned);
    }

    fn restartTask(w: *WasmPlugins, id: []u8, serial: u64, restart: u64, wait: u64) Io.Cancelable!void {
        defer w.gpa.free(id);
        try w.io.sleep(.fromMilliseconds(@intCast(wait)), .awake);
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const s = w.slotOf(id, serial) orelse return;
            if (s.restart != restart or !s.entry.run or s.starting_key != null or runsWanted(s)) return;
            // While the version before runs, this one has failed until it runs.
            if (s.part == null) s.setFailed(w.gpa, null);
        }
        w.start(id, serial);
    }

    /// What runs, for plugin.status (in `arena`).
    pub fn status(w: *WasmPlugins, arena: Allocator) Allocator.Error![]const protocol.DaemonPluginStatus {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        const out = try arena.alloc(protocol.DaemonPluginStatus, w.slots.count());
        for (out, w.slots.values()) |*o, s| {
            var st: protocol.DaemonPluginStatus = .{
                .id = try arena.dupe(u8, s.entry.id),
                .sha256 = if (s.entry.sha256) |h| try arena.dupe(u8, h) else null,
                .state = .off,
            };
            if (s.entry.run) {
                if (s.part) |p| st.sha256 = try arena.dupe(u8, p.version.sha256);
                // A new version that failed is said also while the one before runs.
                if (s.failed) |f| {
                    st.state = .failed;
                    st.@"error" = try arena.dupe(u8, f.@"error");
                } else st.state = if (s.part != null) .running else .stopped;
            }
            o.* = st;
        }
        return out;
    }

    pub fn has(w: *WasmPlugins, plugin: []const u8) bool {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        return w.slots.contains(plugin);
    }

    /// The part taking `plugin`'s calls, waited for while it is made ready (in order), or why none does. Give the ticket
    /// back with `done` once the call is issued.
    fn partFor(w: *WasmPlugins, arena: Allocator, plugin: []const u8, t: *Ticket, ms: u64) Io.Cancelable!union(enum) { part: *Part, fail: []const u8 } {
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const s = w.slots.get(plugin) orelse return .{ .fail = not_running };
            if (!s.entry.run or w.closed) return .{ .fail = not_running };
            if (s.part) |p| {
                t.part = p.ref();
                return .{ .part = t.part.? };
            }
            if (s.starting_key == null) if (s.failed) |f| return .{ .fail = arena.dupe(u8, f.@"error") catch stopped };
            t.arena = arena;
            s.waiting.append(w.gpa, t) catch return .{ .fail = stopped };
        }
        const timed: ?anyerror = blk: {
            t.given.waitTimeout(w.io, timeout(ms)) catch |e| break :blk e;
            break :blk null;
        };
        if (timed) |e| {
            // Given up: it leaves the line, or, when the part is on its way to it, takes it and passes it on.
            w.mutex.lockUncancelable(w.io);
            var waiting = false;
            var slots = w.slots.iterator();
            while (slots.next()) |x| for (x.value_ptr.*.waiting.items, 0..) |q, i| if (q == t) {
                _ = x.value_ptr.*.waiting.orderedRemove(i);
                waiting = true;
                break;
            };
            w.mutex.unlock(w.io);
            if (!waiting) {
                t.given.waitUncancelable(w.io);
                if (t.part) |p| {
                    w.passOn(t);
                    p.release();
                    t.part = null;
                }
            }
            if (e == error.Canceled) return error.Canceled;
            return .{ .fail = no_answer };
        }
        if (t.part) |p| return .{ .part = p };
        return .{ .fail = t.why };
    }

    /// The call is issued: the next in line may issue its own.
    fn done(w: *WasmPlugins, t: *Ticket) void {
        w.passOn(t);
    }

    /// A session gasho-daemon hands over, with what plugin API 2.2 tells of one: it is taken from the list the screens are
    /// told, as a call's, a view's or a hook's session says less (SessionWire).
    fn whole(w: *WasmPlugins, arena: Allocator, session: values.Session) values.Session {
        const all = w.opts.host.vtable.sessions(w.opts.host.ctx, arena) catch return session;
        for (all) |l| if (std.mem.eql(u8, l.id, session.id)) {
            var s = session;
            s.status = l.status;
            s.title = l.title;
            s.started_at = l.started_at;
            s.last_activity_at = l.last_activity_at;
            s.pending_inputs = l.pending_inputs;
            s.background = l.background;
            s.awaiting = l.awaiting;
            s.previous_ids = l.previous_ids;
            s.model = l.model;
            return s;
        };
        return session;
    }

    /// Waits for a call of the part, within `ms` in all: the call's err mapped to what the person sees.
    fn answerOf(w: *WasmPlugins, arena: Allocator, p: *Part, call: *runtime.Call, ms: u64) Io.Cancelable!union(enum) { ok: json.Value, fail: Fail } {
        call.waitTimeout(w.io, ms) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => return .{ .fail = .{ .@"error" = why_mod.timed_out } },
        };
        if (call.err) |e| {
            if (json.Value.asBool(e.get("closed")) orelse false) return .{ .fail = .{ .@"error" = p.whyEnded(arena) } };
            if (call.harmless()) {
                const message = json.Value.asString(e.get("message")) orelse "";
                return .{ .fail = .{ .@"error" = arena.dupe(u8, message) catch stopped, .user = false } };
            }
            const x = Why.ended(w.gpa, e) catch return .{ .fail = .{ .@"error" = stopped } };
            defer x.deinit(w.gpa);
            return .{ .fail = .{ .@"error" = arena.dupe(u8, x.said) catch stopped } };
        }
        return .{ .ok = runtime.copy(arena, call.ok orelse .null) catch return .{ .fail = .{ .@"error" = stopped } } };
    }

    pub const Requested = union(enum) { ok: ?json.Value, fail: Fail };

    /// A call of a method (plugin.request: methods.call).
    pub fn request(
        w: *WasmPlugins,
        arena: Allocator,
        request_id: []const u8,
        plugin: []const u8,
        session: ?values.Session,
        method: []const u8,
        params: ?json.Value,
        ms: u64,
        may_write: bool,
        caller: []const u8,
    ) Io.Cancelable!Requested {
        const from = Io.Clock.awake.now(w.io);
        const context: values.CallContext = .{
            .kind = if (may_write) "write" else "read",
            .caller = caller,
            .session = if (session) |s| w.whole(arena, s) else null,
        };
        const text = json.stringifyAlloc(arena, params orelse .null) catch return .{ .fail = .{ .@"error" = stopped } };
        var t: Ticket = .{};
        const part = switch (try w.partFor(arena, plugin, &t, ms)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = .{ .@"error" = f } },
        };
        defer part.release();
        _ = part.owed.fetchAdd(1, .seq_cst);
        defer _ = part.owed.fetchSub(1, .seq_cst);
        const issued: ?*runtime.Call = blk: {
            const ctx = values.callContext(arena, context) catch break :blk null;
            const args = [_]json.Value{ .{ .string = method }, .{ .string = text }, ctx };
            // As long as its answer is waited for: past it, the person was told that it failed.
            const write: ?runtime.Write = if (may_write) .{
                .screen = false,
                .request = request_id,
                .until = from.addDuration(.fromMilliseconds(@intCast(ms))),
            } else null;
            break :blk part.inst.?.call(methods_iface, "call", &args, ms, write) catch null;
        };
        w.done(&t);
        const call = issued orelse return .{ .fail = .{ .@"error" = stopped } };
        defer call.release();
        const left = ms -| @as(u64, @intCast(@max(0, from.untilNow(w.io, .awake).toMilliseconds())));
        const r = try w.answerOf(arena, part, call, left);
        if (may_write) part.inst.?.endWrite(call.number);
        switch (r) {
            .fail => |f| return .{ .fail = f },
            .ok => |out| {
                if (out.get("err")) |e| return .{ .fail = Fail.of(arena, e) catch .{ .@"error" = stopped } };
                const got = json.Value.asString(out.get("ok")) orelse return .{ .ok = null };
                return .{ .ok = json.parse(arena, got) catch null };
            },
        }
    }

    /// Whether a part running here may have something to say when a session stops.
    pub fn hearsSessionStop(w: *WasmPlugins) bool {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        for (w.slots.values()) |s| if (s.part) |p| if (p.version.hears_stop) return true;
        return false;
    }

    /// What the parts say of a session that ended a turn: the first answer, in the order of the plugins.
    pub fn sessionStop(w: *WasmPlugins, arena: Allocator, session: values.Session) Io.Cancelable!?protocol.PluginStopNotification {
        const full = w.whole(arena, session);
        const from = Io.Clock.awake.now(w.io);
        const Asked = struct { part: *Part, call: *runtime.Call };
        var asked: std.ArrayList(Asked) = .empty;
        defer for (asked.items) |x| {
            x.call.release();
            // A retired part's drain waits for this call too.
            _ = x.part.owed.fetchSub(1, .seq_cst);
            x.part.release();
        };
        {
            const arg = values.session(arena, full) catch return null;
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            // One being made ready is not waited for, as with daemon.js.
            for (w.slots.values()) |s| {
                const p = s.part orelse continue;
                if (!p.version.hears_stop) continue;
                const inst = p.inst orelse continue;
                const args = [_]json.Value{arg};
                const call = inst.call(hooks_iface, "session-stopped", &args, session_stop_ms, null) catch continue;
                asked.append(arena, .{ .part = p, .call = call }) catch {
                    call.release();
                    continue;
                };
                _ = p.ref();
                _ = p.owed.fetchAdd(1, .seq_cst);
            }
        }
        var first: ?protocol.PluginStopNotification = null;
        for (asked.items) |x| {
            const left = session_stop_ms -| @as(u64, @intCast(@max(0, from.untilNow(w.io, .awake).toMilliseconds())));
            const r = try w.answerOf(arena, x.part, x.call, left);
            const got = switch (r) {
                .ok => |v| v,
                .fail => |f| {
                    log("plugin {s}: session-stopped failed: {s}", .{ x.part.id, f.@"error" });
                    continue;
                },
            };
            if (first != null or got == .null) continue;
            const title = trimmed(json.Value.asString(got.get("title")) orelse "");
            if (title.len == 0) continue;
            var body: ?[]const u8 = null;
            if (json.Value.asString(got.get("body"))) |b| {
                const cut_body = jsSlice(arena, trimmed(b), stop_body_max) catch return null;
                if (cut_body.len > 0) body = cut_body;
            }
            first = .{
                .body = body,
                .plugin = arena.dupe(u8, x.part.id) catch return null,
                .title = jsSlice(arena, title, stop_title_max) catch return null,
            };
        }
        return first;
    }

    /// The folders Gasho offers changed.
    pub fn foldersChanged(w: *WasmPlugins) void {
        w.changedSince("folders", "2.0");
    }

    /// machine.name: the name this working server is registered by.
    pub fn machineNamed(w: *WasmPlugins, name: []const u8) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        w.machine_name = w.name_arena.allocator().dupe(u8, name) catch return;
    }

    pub fn machine(w: *WasmPlugins, arena: Allocator) Allocator.Error!struct { id: []const u8, name: []const u8 } {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        return .{ .id = w.opts.machine_id, .name = try arena.dupe(u8, w.machine_name orelse w.opts.machine_name) };
    }

    /// Tells the parts built for the plugin API `since` or later.
    fn changedSince(w: *WasmPlugins, what: []const u8, since: []const u8) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        for (w.slots.values()) |s| if (s.part) |p| if (api.since(p.version.api, since)) p.changed(what, null);
    }

    /// How long after sessions that were told as `was` and are now as `now` the parts are told (their texts whole, and
    /// without when they were last used); null when nothing changed.
    pub fn toldAfter(was: []const []const u8, was_but_activity: []const []const u8, now: []const []const u8, now_but_activity: []const []const u8) ?u64 {
        if (listEql(was, now)) return null;
        return if (listEql(was_but_activity, now_but_activity)) activity_wait_ms else sessions_wait_ms;
    }

    pub fn sessionTexts(arena: Allocator, list: []const values.Session, activity: bool) ![]const []const u8 {
        const out = try arena.alloc([]const u8, list.len);
        for (out, list) |*o, s| {
            var x = s;
            if (!activity) x.last_activity_at = null;
            o.* = try json.stringifyAlloc(arena, try values.session(arena, x));
        }
        return out;
    }

    /// The sessions may have changed: the parts that know plugin API 2.2 are told, a while after the first change.
    /// `now` is in any arena; sorted here.
    pub fn sessionsNow(w: *WasmPlugins, sessions: []const values.Session) !void {
        const heard = blk: {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            for (w.slots.values()) |s| if (s.part) |p| if (api.since(p.version.api, sessions_since)) break :blk true;
            break :blk false;
        };
        if (!heard) return;
        var next: std.heap.ArenaAllocator = .init(w.gpa);
        errdefer next.deinit();
        const a = next.allocator();
        const sorted = try a.dupe(values.Session, sessions);
        std.mem.sort(values.Session, sorted, {}, struct {
            fn less(_: void, x: values.Session, y: values.Session) bool {
                return std.mem.lessThan(u8, x.id, y.id);
            }
        }.less);
        const whole_ = try sessionTexts(a, sorted, true);
        const but = try sessionTexts(a, sorted, false);
        var serial: u64 = 0;
        var wait: u64 = 0;
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            wait = toldAfter(w.told.whole, w.told.but_activity, whole_, but) orelse {
                next.deinit();
                return;
            };
            if (w.told.arena) |*old| old.deinit();
            w.told.arena = next;
            w.told.whole = whole_;
            w.told.but_activity = but;
            const due = Io.Clock.awake.now(w.io).addDuration(.fromMilliseconds(@intCast(wait)));
            if (w.told.due) |d| if (d.nanoseconds <= due.nanoseconds) return;
            w.told.due = due;
            w.told.serial += 1;
            serial = w.told.serial;
        }
        _ = w.spawn(tellSessions, .{ w, serial, wait });
    }

    fn tellSessions(w: *WasmPlugins, serial: u64, wait: u64) Io.Cancelable!void {
        try w.io.sleep(.fromMilliseconds(@intCast(wait)), .awake);
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            if (w.told.serial != serial) return;
            w.told.due = null;
        }
        w.changedSince("sessions", sessions_since);
    }

    /// plugin.view.render came: to be called at once, before anything is waited for, so that a plugin.view.close that
    /// comes after it holds. `draw` draws it.
    pub fn askedView(w: *WasmPlugins, plugin: []const u8, instance: []const u8) Allocator.Error!screens.AskedView {
        return w.asked.ask(plugin, instance);
    }

    /// The tree of a view that was asked for, checked (in `arena`). Takes `asked`.
    pub fn draw(w: *WasmPlugins, arena: Allocator, asked_: screens.AskedView, view: values.ViewContext) Io.Cancelable!Drawn {
        defer asked_.deinit(w.gpa);
        var v = view;
        if (v.session) |s| v.session = w.whole(arena, s);
        const from = Io.Clock.awake.now(w.io);
        var t: Ticket = .{};
        const part = switch (try w.partFor(arena, asked_.plugin, &t, render_wait_ms)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f },
        };
        defer part.release();
        if (asked_.closed()) {
            w.done(&t);
            return .{ .fail = screens.view_closed };
        }
        if (views.drawnBy(v.app, part.revision)) |e| {
            w.done(&t);
            return .{ .fail = e };
        }
        return w.drawWith(arena, part, &t, .{ .view = .{ .asked = asked_, .context = v } }, from);
    }

    /// plugin.view.contributions, for `app`.
    pub fn contributions(
        w: *WasmPlugins,
        arena: Allocator,
        plugin: []const u8,
        place: []const u8,
        session: ?values.Session,
        worktree: ?values.Worktree,
        app: values.AppInfo,
    ) Io.Cancelable!Drawn {
        const s: ?values.Session = if (session) |x| w.whole(arena, x) else null;
        const from = Io.Clock.awake.now(w.io);
        var t: Ticket = .{};
        const part = switch (try w.partFor(arena, plugin, &t, render_wait_ms)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f },
        };
        defer part.release();
        if (views.drawnBy(app, part.revision)) |e| {
            w.done(&t);
            return .{ .fail = e };
        }
        return w.drawWith(arena, part, &t, .{ .contributions = .{ .place = place, .session = s, .worktree = worktree } }, from);
    }

    const DrawWhat = union(enum) {
        view: struct { asked: screens.AskedView, context: values.ViewContext },
        contributions: struct { place: []const u8, session: ?values.Session, worktree: ?values.Worktree },
    };

    /// What is asked of a part's views, waited for by the asker and done by a task.
    const Job = struct {
        gpa: Allocator,
        refs: std.atomic.Value(u32) = .init(2),
        arena: std.heap.ArenaAllocator,
        done: Io.Event = .unset,
        part: *Part,
        ok: json.Value = .null,
        fail: ?Fail = null,
        flag: ?*screens.Flag = null,
        ticket: ?*Ticket = null,
        issued: Io.Event = .unset,

        fn create(part: *Part) Allocator.Error!*Job {
            const j = try part.gpa().create(Job);
            j.* = .{ .gpa = part.gpa(), .arena = .init(part.gpa()), .part = part.ref() };
            return j;
        }

        fn release(j: *Job) void {
            if (j.refs.fetchSub(1, .acq_rel) != 1) return;
            const gpa = j.gpa;
            if (j.flag) |f| f.release(gpa);
            j.arena.deinit();
            gpa.destroy(j);
        }

        fn failOf(j: *Job, e: views.Error, why: BaseWhy) Fail {
            const a = j.arena.allocator();
            return switch (e) {
                error.Failed, error.Trapped => .{ .@"error" = a.dupe(u8, why.text) catch stopped },
                error.Closed => .{ .@"error" = j.part.whyEnded(a) },
                error.OutOfMemory => .{ .@"error" = "OutOfMemory", .user = false },
                error.Canceled => .{ .@"error" = stopped },
            };
        }

        /// The task's end.
        fn finish(j: *Job) void {
            const io = j.part.io();
            const p = j.part;
            j.done.set(io);
            j.release();
            p.release();
        }
    };

    fn drawJob(job: *Job, what: DrawWhat) Io.Cancelable!void {
        defer job.finish();
        const a = job.arena.allocator();
        var why: BaseWhy = .{};
        const part = job.part;
        const raw = switch (what) {
            .view => |v| part.ui.render(a, v.asked.instance, v.context, &v.asked, &why),
            .contributions => |c| part.ui.contributions(a, c.place, c.session, c.worktree, &why),
        } catch |e| {
            job.fail = job.failOf(e, why);
            return;
        };
        const drawn = part.ui.check(a, raw, what == .contributions, &why) catch |e| {
            job.fail = .{ .@"error" = if (e == error.OutOfMemory) "OutOfMemory" else a.dupe(u8, why.text) catch stopped };
            return;
        };
        job.ok = drawn.tree;
    }

    fn drawWith(w: *WasmPlugins, arena: Allocator, part: *Part, t: *Ticket, what: DrawWhat, from: Io.Timestamp) Io.Cancelable!Drawn {
        _ = part.owed.fetchAdd(1, .seq_cst);
        defer _ = part.owed.fetchSub(1, .seq_cst);
        var passed = false;
        defer if (!passed) w.done(t);
        if (part.ended.isSet()) return .{ .fail = part.whyEnded(arena) };
        const job = Job.create(part) catch return .{ .fail = stopped };
        if (what == .view) {
            _ = what.view.asked.flag.refs.fetchAdd(1, .monotonic);
            job.flag = what.view.asked.flag;
        }
        const owned = copyWhat(job.arena.allocator(), what) catch {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        };
        if (!w.spawn(drawJob, .{ job, owned })) {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        }
        passed = true;
        w.done(t);
        defer job.release();
        const left = render_wait_ms -| @as(u64, @intCast(@max(0, from.untilNow(w.io, .awake).toMilliseconds())));
        job.done.waitTimeout(w.io, timeout(left)) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => return .{ .fail = why_mod.timed_out },
        };
        if (job.fail) |f| return .{ .fail = arena.dupe(u8, f.visible()) catch stopped };
        const copied = runtime.copy(arena, job.ok) catch return .{ .fail = stopped };
        return .{ .ok = .{ .revision = part.revision, .tree = copied } };
    }

    fn copyWhat(a: Allocator, what: DrawWhat) Allocator.Error!DrawWhat {
        return switch (what) {
            .view => |v| .{ .view = .{ .asked = .{
                .plugin = try a.dupe(u8, v.asked.plugin),
                .instance = try a.dupe(u8, v.asked.instance),
                .flag = v.asked.flag,
            }, .context = try values.copyContext(a, v.context) } },
            .contributions => |c| .{ .contributions = .{
                .place = try a.dupe(u8, c.place),
                .session = if (c.session) |s| try values.copyDeep(a, s) else null,
                .worktree = if (c.worktree) |x| try values.copyDeep(a, x) else null,
            } },
        };
    }

    fn eventJob(job: *Job, instance: ?[]const u8, place: []const u8, value: json.Value, request_id: []const u8) Io.Cancelable!void {
        defer job.finish();
        const a = job.arena.allocator();
        const part = job.part;
        var why: BaseWhy = .{};
        const answer = screens.Answer.create(part.gpa()) catch return;
        defer answer.release();
        const screen = screens.Screen.ofEvent(part.gpa(), part.version.permissions, answer) catch return;
        const write: ?runtime.Write = if (api.since(part.version.api, screens_write_since)) .{
            .screen = true,
            .request = request_id,
            .until = Io.Clock.awake.now(part.io()).addDuration(.fromMilliseconds(@intCast(runtime.handle_limit_ms + 1000))),
        } else null;
        const handled: views.Ui.Handled = if (instance) |i| blk: {
            const r = part.ui.handle(a, i, value, screen, write, &why) catch |e| {
                job.fail = job.failOf(e, why);
                return;
            };
            switch (r) {
                .no_view => {
                    job.fail = .{ .@"error" = no_view };
                    return;
                },
                .done => |d| break :blk d,
            }
        } else part.ui.contributionEvent(a, place, value, screen, write, &why) catch |e| {
            job.fail = job.failOf(e, why);
            return;
        };
        if (handled) |e| {
            job.fail = Fail.of(a, e) catch .{ .@"error" = stopped };
            return;
        }
        var list: json.Array = .empty;
        const taken = answer.taken(a) catch return;
        for (taken) |x| list.append(a, json.parse(a, a.dupe(u8, x) catch return) catch return) catch return;
        job.ok = .{ .array = list };
    }

    /// plugin.view.event: what the handler asked of the screen.
    pub fn event(
        w: *WasmPlugins,
        arena: Allocator,
        request_id: []const u8,
        plugin: []const u8,
        instance: ?[]const u8,
        place: ?[]const u8,
        value: json.Value,
    ) Io.Cancelable!Screened {
        const from = Io.Clock.awake.now(w.io);
        var t: Ticket = .{};
        const part = switch (try w.partFor(arena, plugin, &t, event_wait_ms)) {
            .part => |p| p,
            .fail => |f| return .{ .fail = f },
        };
        defer part.release();
        var passed = false;
        defer if (!passed) w.done(&t);
        var why: BaseWhy = .{};
        const read = tree.event(arena, part.revision, value, &why) catch |e| {
            return .{ .fail = if (e == error.OutOfMemory) "OutOfMemory" else why.text };
        };
        _ = part.owed.fetchAdd(1, .seq_cst);
        defer _ = part.owed.fetchSub(1, .seq_cst);
        if (part.ended.isSet()) return .{ .fail = part.whyEnded(arena) };
        const job = Job.create(part) catch return .{ .fail = stopped };
        const a = job.arena.allocator();
        const args = blk: {
            const i = if (instance) |x| a.dupe(u8, x) catch break :blk null else null;
            const p = a.dupe(u8, place orelse "") catch break :blk null;
            const v = runtime.copy(a, read) catch break :blk null;
            const r = a.dupe(u8, request_id) catch break :blk null;
            break :blk .{ job, i, p, v, r };
        };
        if (args == null or !w.spawn(eventJob, args.?)) {
            job.release();
            job.finish();
            return .{ .fail = stopped };
        }
        passed = true;
        w.done(&t);
        defer job.release();
        const left = event_wait_ms -| @as(u64, @intCast(@max(0, from.untilNow(w.io, .awake).toMilliseconds())));
        job.done.waitTimeout(w.io, timeout(left)) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.Timeout => return .{ .fail = why_mod.timed_out },
        };
        if (job.fail) |f| return .{ .fail = arena.dupe(u8, f.visible()) catch stopped };
        const copied = runtime.copy(arena, job.ok) catch return .{ .fail = stopped };
        const actions = protocol.fromJson([]const protocol.PluginScreenAction, arena, copied) catch |e| {
            return .{ .fail = @errorName(e) };
        };
        return .{ .ok = actions };
    }

    fn dropView(p: *Part, view: *views.View) Io.Cancelable!void {
        defer p.release();
        p.ui.release(view);
    }

    /// plugin.view.close.
    pub fn close(w: *WasmPlugins, plugin: []const u8, instance: []const u8) void {
        w.asked.close(plugin, instance);
        const p = blk: {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            const s = w.slots.get(plugin) orelse return;
            break :blk if (s.part) |x| x.ref() else return;
        };
        const view = p.ui.take(instance) orelse return p.release();
        if (!w.spawn(dropView, .{ p, view })) dropView(p, view) catch {};
    }

    /// Connected to the Gasho server (again): the views it does not ask for again within view_wait are closed. `still`:
    /// whether the connection lasted until now.
    pub fn connected(w: *WasmPlugins, ctx: *anyopaque, still: *const fn (ctx: *anyopaque, connection: u64) bool, hub_connection: u64) void {
        const connection = w.asked.connected();
        var arena: std.heap.ArenaAllocator = .init(w.gpa);
        defer arena.deinit();
        const left = w.asked.left(arena.allocator(), connection) catch return;
        if (left.len == 0) return;
        _ = w.spawn(closeLeft, .{ w, connection, ctx, still, hub_connection });
    }

    fn closeLeft(w: *WasmPlugins, connection: u64, ctx: *anyopaque, still: *const fn (*anyopaque, u64) bool, hub_connection: u64) Io.Cancelable!void {
        try w.io.sleep(.fromMilliseconds(@intCast(w.view_wait_ms)), .awake);
        if (!still(ctx, hub_connection)) return;
        var arena: std.heap.ArenaAllocator = .init(w.gpa);
        defer arena.deinit();
        const left = w.asked.left(arena.allocator(), connection) catch return;
        for (left) |x| w.close(x.plugin, x.instance);
    }

    /// A plugin.shared.set to send: its requestId.
    pub fn askShared(w: *WasmPlugins, arena: Allocator, waiter: *Waiter) Allocator.Error![]const u8 {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        w.next_ask += 1;
        const id = try std.fmt.allocPrint(arena, "wasm-shared-{d}", .{w.next_ask});
        try w.shared_asks.put(w.gpa, id, waiter);
        return id;
    }

    pub fn forgetShared(w: *WasmPlugins, id: []const u8) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        _ = w.shared_asks.remove(id);
    }

    /// plugin.shared.result.
    pub fn sharedResult(w: *WasmPlugins, id: []const u8, err: ?[]const u8) void {
        w.answered(&w.shared_asks, id, null, err);
    }

    fn answered(w: *WasmPlugins, asks: *std.StringHashMapUnmanaged(*Waiter), id: []const u8, result: ?json.Value, err: ?[]const u8) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        const e = asks.fetchRemove(id) orelse return;
        const waiter = e.value;
        if (result) |r| waiter.result = runtime.copy(waiter.arena, r) catch null;
        if (err) |x| waiter.@"error" = waiter.arena.dupe(u8, x) catch "";
        waiter.done.set(w.io);
    }

    /// Whether the Gasho server relays hub.call to the plugins' hub parts (hub.features "plugin.hub").
    pub fn relaysHubCalls(w: *WasmPlugins, on: bool) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        w.relays_hub = on;
    }

    /// A plugin.hub.call to send: its requestId; null when the Gasho server relays none.
    pub fn askHub(w: *WasmPlugins, arena: Allocator, waiter: *Waiter) Allocator.Error!?[]const u8 {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        if (!w.relays_hub) return null;
        w.next_ask += 1;
        const id = try std.fmt.allocPrint(arena, "wasm-hub-{d}", .{w.next_ask});
        try w.hub_asks.put(w.gpa, id, waiter);
        return id;
    }

    pub fn forgetHub(w: *WasmPlugins, id: []const u8) void {
        w.mutex.lockUncancelable(w.io);
        defer w.mutex.unlock(w.io);
        _ = w.hub_asks.remove(id);
    }

    /// plugin.hub.result: what the hub part's method returned, or why it failed (for the person).
    pub fn hubResult(w: *WasmPlugins, id: []const u8, result: ?json.Value, err: ?[]const u8) void {
        w.answered(&w.hub_asks, id, result orelse .null, err);
    }

    /// Stops every part, as gasho-daemon is stopping, and the commands they ran; none starts again.
    pub fn stopAll(w: *WasmPlugins) void {
        const by = Io.Clock.awake.now(w.io).addDuration(.fromMilliseconds(stop_ms + 1000));
        var stopping: std.ArrayList(*Part) = .empty;
        defer stopping.deinit(w.gpa);
        {
            w.mutex.lockUncancelable(w.io);
            defer w.mutex.unlock(w.io);
            if (w.closed) return;
            w.closed = true;
            for (w.slots.values()) |s| if (w.halt(s)) |p| stopping.append(w.gpa, p) catch p.release();
        }
        var group: Io.Group = .init;
        for (stopping.items) |p| group.concurrent(w.io, stopTask, .{ p, false }) catch stopTask(p, false) catch {};
        group.await(w.io) catch group.cancel(w.io);
        w.commands.endAll(Io.Clock.awake.now(w.io).durationTo(by).toMilliseconds());
    }
};

test {
    std.testing.refAllDecls(WasmPlugins);
}

/// The component of the Gasho server: GET <origin>/plugins/<id>/components/<sha256>, with this machine's credentials.
pub const HttpFetch = struct {
    /// The http(s) origin, or why there is none.
    origin: []const u8,
    origin_error: ?[]const u8 = null,
    auth: []const u8,
    user_agent: []const u8,
    io: Io,
    ca: *const std.crypto.Certificate.Bundle,

    pub fn fetch(h: *HttpFetch) Fetch {
        return .{ .ctx = h, .get = get };
    }

    fn get(ctx: *anyopaque, arena: Allocator, id: []const u8, sha: []const u8, why: *[]const u8) anyerror![]const u8 {
        const h: *HttpFetch = @ptrCast(@alignCast(ctx));
        if (h.origin_error) |e| {
            why.* = try std.fmt.allocPrint(arena, "component を受け取れませんでした：{s}", .{e});
            return error.Failed;
        }
        const url = try std.fmt.allocPrint(arena, "{s}/plugins/{s}/components/{s}", .{ h.origin, id, sha });
        const res = http.send(arena, h.io, .{
            .url = url,
            .ca = h.ca,
            .headers = &.{.{ .name = "Authorization", .value = h.auth }},
            .timeout = .fromSeconds(120),
            .user_agent = h.user_agent,
            .max_body = max_component,
        }) catch |e| {
            why.* = try std.fmt.allocPrint(arena, "component を受け取れませんでした：{s}", .{try http.errorText(arena, e)});
            return error.Failed;
        };
        if (res.status != 200) {
            why.* = try std.fmt.allocPrint(arena, "component を受け取れませんでした：HTTP {d}", .{res.status});
            return error.Failed;
        }
        return res.body;
    }
};
