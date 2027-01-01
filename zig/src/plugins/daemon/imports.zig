// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a daemon part of plugin API 2 imports from gasho-daemon (world gasho:plugin/daemon-plugin;
//! daemon/src/wasm_plugins/imports.rs, and the imports of its files.rs, ask.rs, messages.rs): its own state (host), gh
//! (github: a write only in a method of kind "write", or, since plugin API 2.2, as the person does something in a view),
//! the commands gasho-plugin.json `commands` names (process, with the permission "process"), the sessions and worktrees
//! of this working server, the values the Gasho server keeps for it (shared), its hub part (hub: through the Gasho
//! server), and the apps' redraws (ui-host).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const proc = @import("../../base/proc.zig");
const log = @import("../../base/log.zig").log;
const why_zig = @import("../../base/why.zig");
const BaseWhy = why_zig.Why;
const protocol = @import("../../proto/protocol.zig");
const github = @import("../../repo/github.zig");
const api = @import("../wasm/api.zig");
const cache = @import("../wasm/cache.zig");
const runtime = @import("../wasm/runtime.zig");
const screens = @import("../wasm/screens.zig");
const shim = @import("../wasm/shim.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const Part = wp.Part;
const Assets = @import("assets.zig").Assets;
const Attachments = @import("attachments.zig").Attachments;
const Image = @import("attachments.zig").Image;
const commands_mod = @import("commands.zig");
pub const Commands = commands_mod.Commands;
const operations = @import("operations.zig");
const Origin = operations.Origin;
const ask_mod = @import("ask.zig");
const messages_mod = @import("messages.zig");
const files_mod = @import("files.zig");
const run_rules = @import("run_rules.zig");
const data_files = @import("data_files.zig");
const gh_args = @import("gh_args.zig");

pub const Message = messages_mod.Message;
pub const AskOptions = ask_mod.Options;

pub const read_only = "GitHub を変える操作（github.write）は、gasho-plugin.json の kind が write のメソッドの中でだけできます。";
/// The same for a part of plugin API 2.2, whose screens may.
pub const read_only_2 = "GitHub を変える操作（github.write）は、gasho-plugin.json の kind が write のメソッドの中と、利用者が画面で操作したとき（view の handle と contribution-event）にだけできます。";
pub const no_process = "コマンドを動かすには、gasho-plugin.json の wasm.permissions に process が要ります。";
pub const not_a_command = "gasho-plugin.json の wasm.commands に無いコマンドは動かせません。";
pub const bad_cwd = "コマンドを動かせるのは、プラグインの data-dir、セッションのフォルダー、Gasho が示すフォルダーの中だけです。";
const bad_env = "コマンドに渡せる環境変数は、GIT_OPTIONAL_LOCKS・LC_ALL・LANG・NO_COLOR だけです。渡せない環境変数：";
pub const no_hub = "このプラグインには、Gasho サーバーで動く部分（hub part）がありません。";
/// hub.call while the Gasho server has not said it relays it (hub.features "plugin.hub"): an older one, say.
pub const not_relayed = "この Gasho サーバーは、hub part への呼び出し（hub.call）を中継できません。gasho-hub を更新すると使えます。";
pub const github_read = "github.read";
pub const github_write = "github.write";
pub const files_read = "files.read";
pub const session_read = "session.read";
pub const session_ask = "session.ask";
/// The permissions plugin API 2.1 added: what a part misses without each is said in words (no_permission otherwise).
const permission_words = [_][2][]const u8{
    .{ github_read, "GitHub を読む権限" },
    .{ github_write, "GitHub を変える権限" },
    .{ files_read, "リポジトリのファイルを読む権限" },
    .{ session_read, "セッションの会話を読む権限" },
    .{ session_ask, "セッションの写しに聞く権限" },
};
/// What a part may give an import in one call (its arguments together, a command's stdin among them), in bytes.
pub const given_limit = 4 << 20;
pub const given_too_much = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
/// A shared value, as JSON, in bytes: the Gasho server's limit (maxSharedBytes), and its words.
const shared_limit = 64 << 10;
const shared_too_large = "値が大きすぎます（64KB まで）。";
const bad_json = "値が JSON ではありません。";
/// The most the operations log is told of each argument of a write's command, in characters.
const arg_max = 60;
const shared_wait_ms = 10_000;
const no_shared_answer = "Gasho サーバーから答えがありません。";
/// How long hub.call is waited for: longer than the longest method of the hub part (120 s), and gasho-hub's own wait.
const hub_wait_ms = 130_000;
const no_hub_answer = "Gasho サーバーから、hub part の答えがありません。";
/// process.run: when not given.
const run_timeout_ms: u64 = 30_000;
const run_max_output: usize = 8 << 20;
/// The most a part may ask to have kept of each stream of process.run (max-output), in bytes.
const run_max_output_limit: usize = 64 << 20;
const stream_chunk = 8192;

/// How to start a session (sessions.launch-options).
pub const LaunchOptions = struct {
    cwd: []const u8 = "",
    name: ?[]const u8 = null,
    trust: bool = false,
    agent: ?[]const u8 = null,
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    profile: ?[]const u8 = null,
    /// The agent is told that Gasho draws tables and charts in its answers.
    tables: bool = false,
};

const InputOptions = struct {
    model: ?[]const u8 = null,
    effort: ?[]const u8 = null,
    ultracode: ?bool = null,
    agent_model: ?[]const u8 = null,
    agent_effort: ?[]const u8 = null,
};

/// worktrees.remove-unused (daemon/src/daemon/plugin_work.rs).
pub const RemoveUnused = struct {
    path: []const u8,
    branch: ?[]const u8 = null,
    force: bool = false,
    pushed: []const []const u8 = &.{},
    unused_for_ms: u64,
};

pub const RemoveOutcome = union(enum) {
    /// The command.result, as JSON.
    result: json.Value,
    /// By what it is used.
    in_use: []const u8,
};

pub const MessagesOutcome = union(enum) { ok: []const Message, fail: []const u8 };

pub const AskOutcome = ask_mod.Result;

/// What the imports of all the parts work with.
pub const Services = struct {
    github: *github.Proxy,
    attachments: *Attachments,
    assets: *Assets,
    /// gasho-daemon's home (the files a part reads are of repositories outside it).
    home: []const u8,
    ctx: *anyopaque,
    /// The plugins that are there now: the images of any other one go.
    assets_only: *const fn (ctx: *anyopaque, ids: []const []const u8) void,
};

/// A command the part talks with (process.child).
const Child = struct {
    part: *Part,
    /// Of the part's plugins: `watch` may let go of it last, once the part is gone.
    io: Io,
    gpa: Allocator,
    refs: std.atomic.Value(u32) = .init(1),
    arena: std.heap.ArenaAllocator,
    child: proc.Child,
    group: commands_mod.Group,
    stdin: ?Io.File,
    stdout: ?Io.File,
    stderr: ?Io.File,
    exited: Io.Event = .unset,
    code: ?i32 = null,
    signal: ?i32 = null,

    fn ref(c: *Child) *Child {
        _ = c.refs.fetchAdd(1, .monotonic);
        return c;
    }

    fn release(c: *Child) void {
        if (c.refs.fetchSub(1, .acq_rel) != 1) return;
        const io = c.io;
        const gpa = c.gpa;
        for ([_]?Io.File{ c.stdin, c.stdout, c.stderr }) |f| if (f) |x| x.close(io);
        c.arena.deinit();
        gpa.destroy(c);
    }

    /// Waits for it to end; the only one that reaps it.
    fn watch(c: *Child) Io.Cancelable!void {
        defer c.release();
        const io = c.io;
        const term = c.child.wait(io) catch |e| switch (e) {
            error.Canceled => {
                c.group.stop();
                return error.Canceled;
            },
            else => null,
        };
        if (term) |t| switch (t) {
            .exited => |n| c.code = n,
            .signal => |s| c.signal = @intCast(@backingInt(s)),
            else => {},
        };
        c.group.ended();
        c.exited.set(io);
    }
};

/// A stream between the part and a command.
const Stream = struct {
    part: *Part,
    inst: *runtime.Instance,
    id: u64,
    refs: std.atomic.Value(u32) = .init(2),
    /// The part took the chunk, or reads no more.
    taken: Io.Event = .unset,
    closed: std.atomic.Value(bool) = .init(false),
    /// What the part wrote, to be written (in the gpa); with `end`, none any more.
    data: ?[]u8 = null,
    end: bool = false,
    given: Io.Event = .unset,

    fn release(s: *Stream) void {
        if (s.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = s.part.gpa();
        if (s.data) |d| gpa.free(d);
        gpa.destroy(s);
    }
};

/// What the part holds of gasho-daemon's (the store's table).
pub const Resources = struct {
    mutex: Io.Mutex = .init,
    next: u64 = 1,
    inputs: std.AutoHashMapUnmanaged(u64, *Owned(InputOptions)) = .empty,
    launches: std.AutoHashMapUnmanaged(u64, *Owned(LaunchOptions)) = .empty,
    asks: std.AutoHashMapUnmanaged(u64, *Owned(AskOptions)) = .empty,
    asked: std.AutoHashMapUnmanaged(u64, *ask_mod.Asked) = .empty,
    images: std.AutoHashMapUnmanaged(u64, *Image) = .empty,
    children: std.AutoHashMapUnmanaged(u64, *Child) = .empty,
    streams: std.AutoHashMapUnmanaged(u64, *Stream) = .empty,

    fn Owned(comptime T: type) type {
        return struct { arena: std.heap.ArenaAllocator, value: T };
    }

    fn add(r: *Resources, io: Io, gpa: Allocator, map: anytype, value: anytype) Allocator.Error!u64 {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        const rep = r.next;
        try map.put(gpa, rep, value);
        r.next += 1;
        return rep;
    }

    fn get(r: *Resources, io: Io, map: anytype, rep: u64) ?@TypeOf(map.get(0).?) {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        return map.get(rep);
    }

    fn take(r: *Resources, io: Io, map: anytype, rep: u64) ?@TypeOf(map.get(0).?) {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        return if (map.fetchRemove(rep)) |e| e.value else null;
    }

    fn newOwned(gpa: Allocator, comptime T: type) Allocator.Error!*Owned(T) {
        const o = try gpa.create(Owned(T));
        o.* = .{ .arena = .init(gpa), .value = .{} };
        return o;
    }

    fn freeOwned(gpa: Allocator, o: anytype) void {
        o.arena.deinit();
        gpa.destroy(o);
    }

    /// The commands the part runs are stopped, and the copies it asked.
    pub fn stopAll(r: *Resources, io: Io) void {
        r.mutex.lockUncancelable(io);
        defer r.mutex.unlock(io);
        var c = r.children.valueIterator();
        while (c.next()) |v| {
            if (!v.*.exited.isSet()) v.*.group.stop();
            v.*.release();
        }
        r.children.clearRetainingCapacity();
        var a = r.asked.valueIterator();
        while (a.next()) |v| v.*.drop();
        r.asked.clearRetainingCapacity();
        var s = r.streams.valueIterator();
        while (s.next()) |v| {
            v.*.closed.store(true, .seq_cst);
            v.*.end = true;
            v.*.taken.set(io);
            v.*.given.set(io);
            v.*.release();
        }
        r.streams.clearRetainingCapacity();
    }

    pub fn deinit(r: *Resources, gpa: Allocator, io: Io) void {
        r.stopAll(io);
        var i = r.inputs.valueIterator();
        while (i.next()) |v| freeOwned(gpa, v.*);
        var l = r.launches.valueIterator();
        while (l.next()) |v| freeOwned(gpa, v.*);
        var o = r.asks.valueIterator();
        while (o.next()) |v| freeOwned(gpa, v.*);
        var m = r.images.valueIterator();
        while (m.next()) |v| v.*.release();
        r.inputs.deinit(gpa);
        r.launches.deinit(gpa);
        r.asks.deinit(gpa);
        r.asked.deinit(gpa);
        r.images.deinit(gpa);
        r.children.deinit(gpa);
        r.streams.deinit(gpa);
    }
};

/// The imports that are answered from a task of the instance: they wait, or look at files.
fn waits(iface: []const u8, func: []const u8) bool {
    const eql = std.mem.eql;
    const rest = iface["gasho:plugin/".len..];
    if (eql(u8, rest, "github")) return std.mem.indexOf(u8, func, "attachment.") == null;
    if (eql(u8, rest, "process")) return eql(u8, func, "run") or eql(u8, func, "spawn") or eql(u8, func, "[method]child.wait");
    if (eql(u8, rest, "files") or eql(u8, rest, "hub") or eql(u8, rest, "worktrees")) return true;
    if (eql(u8, rest, "shared")) return true;
    if (eql(u8, rest, "sessions")) {
        inline for (.{
            "all",        "get",    "activity", "messages", "can-ask-copy", "ask-copy", "[method]asked.answer",
            "send-input", "launch", "start",    "resume",   "wake",         "remove",
        }) |f| if (eql(u8, func, f)) return true;
    }
    return false;
}

pub fn onRequest(ctx: *anyopaque, r: *runtime.Request) void {
    const part: *Part = @ptrCast(@alignCast(ctx));
    if (part.core.handle(r)) return;
    if (!std.mem.startsWith(u8, r.iface, "gasho:plugin/")) {
        defer r.deinit();
        return r.trap("unknown import");
    }
    // The permission to write is asked as the import is called, before anything waits: the call it comes from runs now.
    const write = part.inst.?.mayWrite(r.arena.allocator(), r.call) catch null;
    if (waits(r.iface, r.func)) {
        r.inst.group.concurrent(part.io(), waiting, .{ part, r, write }) catch {
            r.trap("no task for the import");
            r.deinit();
        };
        return;
    }
    defer r.deinit();
    answer(part, r) catch |e| r.trap(@errorName(e));
}

fn waiting(part: *Part, r: *runtime.Request, write: ?runtime.Write) Io.Cancelable!void {
    defer r.deinit();
    wait(part, r, write) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => r.trap(@errorName(e)),
    };
}

// ---- values ----

fn userError(a: Allocator, text_of: []const u8) !json.Value {
    return pluginError(a, "user", text_of);
}

fn pluginError(a: Allocator, tag: []const u8, text_of: []const u8) !json.Value {
    return json.from(a, .{ .err = .{ .tag = tag, .val = text_of } });
}

fn okValue(a: Allocator, v: json.Value) !json.Value {
    var out = json.empty_object;
    try json.put(a, &out, "ok", v);
    return out;
}

fn errValue(a: Allocator, v: json.Value) !json.Value {
    var out = json.empty_object;
    try json.put(a, &out, "err", v);
    return out;
}

fn variant(a: Allocator, tag: []const u8, val: json.Value) !json.Value {
    var out = json.empty_object;
    try json.put(a, &out, "tag", .{ .string = tag });
    try json.put(a, &out, "val", val);
    return out;
}

fn optString(s: ?[]const u8) json.Value {
    return if (s) |x| .{ .string = x } else .null;
}

fn repOf(a: Allocator, rep: u64) !json.Value {
    return json.from(a, .{ .rep = rep });
}

fn stringsArg(a: Allocator, v: json.Value) ![]const []const u8 {
    const list = json.Value.asArray(v) orelse return &.{};
    const out = try a.alloc([]const u8, list.len);
    for (out, list) |*o, x| o.* = json.Value.asString(x) orelse "";
    return out;
}

/// The strings of a JSON array (those that are).
fn texts(a: Allocator, v: ?json.Value) !json.Value {
    var out: json.Array = .empty;
    if (v) |x| if (json.Value.asArray(x)) |list| for (list) |s| {
        if (json.Value.asString(s) != null) try out.append(a, s);
    };
    return .{ .array = out };
}

fn optField(v: json.Value, key: []const u8) ?[]const u8 {
    const x = v.get(key) orelse return null;
    return json.Value.asString(x);
}

fn optU32(v: json.Value, key: []const u8) ?u64 {
    const x = v.get(key) orelse return null;
    return json.Value.asU64(x);
}

fn totalLen(list: []const []const u8) usize {
    var n: usize = 0;
    for (list) |s| n += s.len;
    return n;
}

fn optLen(s: ?[]const u8) usize {
    return if (s) |x| x.len else 0;
}

// ---- permissions ----

fn has(part: *const Part, permission: []const u8) bool {
    for (part.version.permissions) |p| if (std.mem.eql(u8, p, permission)) return true;
    return false;
}

/// Why the part may not (in `a`), or null.
pub fn denied(part: *const Part, a: Allocator, permission: []const u8) Allocator.Error!?[]const u8 {
    if (has(part, permission)) return null;
    for (permission_words) |w| if (std.mem.eql(u8, w[0], permission)) {
        return try std.fmt.allocPrint(a, "このプラグインには、{s}（{s}）がありません。", .{ w[1], w[0] });
    };
    return try std.fmt.allocPrint(a, "{s}{s}", .{ screens.no_permission, permission });
}

// ---- answered at once ----

fn answer(part: *Part, r: *runtime.Request) !void {
    const a = r.arena.allocator();
    const eql = std.mem.eql;
    const io = part.io();
    const gpa = part.gpa();
    const f = r.func;
    const res = &part.resources;
    const iface = r.iface["gasho:plugin/".len..];
    const w = part.plugins;
    if (eql(u8, iface, "host")) {
        if (eql(u8, f, "id")) return r.reply(.{ .string = part.id });
        if (eql(u8, f, "version")) return r.reply(.{ .string = part.version.sha256 });
        if (eql(u8, f, "api")) return r.reply(.{ .string = api.version });
        if (eql(u8, f, "machine")) {
            const m = try w.machine(a);
            return r.reply(try json.from(a, .{ .id = m.id, .name = m.name }));
        }
        if (eql(u8, f, "settings")) {
            part.mutex.lockUncancelable(io);
            defer part.mutex.unlock(io);
            return r.reply(.{ .string = try json.stringifyAlloc(a, part.settings) });
        }
        if (eql(u8, f, "folders")) {
            const list = try w.opts.host.vtable.folders(w.opts.host.ctx, a);
            return r.reply(try json.from(a, list));
        }
        if (eql(u8, f, "data-dir")) return r.reply(.{ .string = part.data_dir });
        if (eql(u8, f, "log")) {
            var text_of = r.str(1);
            var chars: usize = 0;
            var i: usize = 0;
            while (i < text_of.len and chars < 4000) : (chars += 1) {
                i += std.unicode.utf8ByteSequenceLength(text_of[i]) catch 1;
            }
            text_of = text_of[0..@min(i, text_of.len)];
            log("plugin {s} ({s}): {s}", .{ part.id, r.str(0), text_of });
            return r.reply(null);
        }
        return error.UnknownImport;
    }
    if (eql(u8, iface, "github")) {
        const image = res.get(io, &res.images, r.rep(0)) orelse return error.UnknownResource;
        if (eql(u8, f, "[method]attachment.media-type")) return r.reply(.{ .string = image.media_type });
        if (eql(u8, f, "[method]attachment.data")) {
            const enc = std.base64.standard.Encoder;
            const out = try a.alloc(u8, enc.calcSize(image.data.len));
            var o = json.empty_object;
            try json.put(a, &o, "$b", .{ .string = enc.encode(out, image.data) });
            return r.reply(o);
        }
        if (eql(u8, f, "[method]attachment.src")) {
            const name = try a.dupe(u8, &cache.sha256Hex(image.data));
            w.opts.services.assets.keep(part.id, name, image.data);
            const m = try w.machine(a);
            return r.reply(.{ .string = try std.fmt.allocPrint(a, "gasho-asset:{s}/{s}", .{ m.id, name }) });
        }
        return error.UnknownImport;
    }
    if (eql(u8, iface, "process")) {
        const child = res.get(io, &res.children, r.rep(0)) orelse return error.UnknownResource;
        if (eql(u8, f, "[method]child.kill")) {
            if (!child.exited.isSet()) child.group.stop();
            return r.reply(null);
        }
        if (eql(u8, f, "[method]child.read-stdout") or eql(u8, f, "[method]child.read-stderr")) {
            const which = if (eql(u8, f, "[method]child.read-stdout")) &child.stdout else &child.stderr;
            const file = which.*;
            which.* = null;
            return readStream(part, r, child, file);
        }
        if (eql(u8, f, "[method]child.write-stdin")) {
            const file = child.stdin;
            child.stdin = null;
            return writeStream(part, r, child, file);
        }
        return error.UnknownImport;
    }
    if (eql(u8, iface, "sessions")) {
        if (eql(u8, f, "conversation")) {
            return r.reply(try pluginError(a, "internal", "sessions.conversation はまだありません。"));
        }
        if (eql(u8, f, "[constructor]input-options")) {
            const o = try Resources.newOwned(gpa, InputOptions);
            return r.reply(try repOf(a, try res.add(io, gpa, &res.inputs, o)));
        }
        if (eql(u8, f, "[constructor]launch-options")) {
            const o = try Resources.newOwned(gpa, LaunchOptions);
            o.value.cwd = try o.arena.allocator().dupe(u8, r.str(0));
            return r.reply(try repOf(a, try res.add(io, gpa, &res.launches, o)));
        }
        if (eql(u8, f, "[constructor]ask-options")) {
            const o = try Resources.newOwned(gpa, AskOptions);
            return r.reply(try repOf(a, try res.add(io, gpa, &res.asks, o)));
        }
        if (std.mem.startsWith(u8, f, "[method]input-options.")) {
            const o = res.get(io, &res.inputs, r.rep(0)) orelse return error.UnknownResource;
            const oa = o.arena.allocator();
            const name = f["[method]input-options.".len..];
            if (eql(u8, name, "set-ultracode")) {
                o.value.ultracode = json.Value.asBool(r.arg(1)) orelse false;
                return r.reply(null);
            }
            const v = try oa.dupe(u8, r.str(1));
            if (eql(u8, name, "set-model")) {
                o.value.model = v;
            } else if (eql(u8, name, "set-effort")) {
                o.value.effort = v;
            } else if (eql(u8, name, "set-agent-model")) {
                o.value.agent_model = v;
            } else if (eql(u8, name, "set-agent-effort")) {
                o.value.agent_effort = v;
            } else return error.UnknownImport;
            return r.reply(null);
        }
        if (std.mem.startsWith(u8, f, "[method]launch-options.")) {
            const o = res.get(io, &res.launches, r.rep(0)) orelse return error.UnknownResource;
            const oa = o.arena.allocator();
            const name = f["[method]launch-options.".len..];
            if (eql(u8, name, "set-trust")) {
                o.value.trust = json.Value.asBool(r.arg(1)) orelse false;
                return r.reply(null);
            }
            if (eql(u8, name, "set-tables")) {
                o.value.tables = json.Value.asBool(r.arg(1)) orelse false;
                return r.reply(null);
            }
            const v = try oa.dupe(u8, r.str(1));
            if (eql(u8, name, "set-name")) {
                o.value.name = v;
            } else if (eql(u8, name, "set-agent")) {
                o.value.agent = v;
            } else if (eql(u8, name, "set-model")) {
                o.value.model = v;
            } else if (eql(u8, name, "set-effort")) {
                o.value.effort = v;
            } else if (eql(u8, name, "set-profile")) {
                o.value.profile = v;
            } else return error.UnknownImport;
            return r.reply(null);
        }
        if (std.mem.startsWith(u8, f, "[method]ask-options.")) {
            const o = res.get(io, &res.asks, r.rep(0)) orelse return error.UnknownResource;
            const oa = o.arena.allocator();
            const name = f["[method]ask-options.".len..];
            if (eql(u8, name, "set-timeout-ms")) {
                o.value.timeout_ms = json.Value.asU64(r.arg(1)) orelse 0;
                return r.reply(null);
            }
            const v = try oa.dupe(u8, r.str(1));
            if (eql(u8, name, "set-model")) {
                o.value.model = v;
            } else if (eql(u8, name, "set-effort")) {
                o.value.effort = v;
            } else return error.UnknownImport;
            return r.reply(null);
        }
        return error.UnknownImport;
    }
    if (eql(u8, iface, "ui-host")) {
        // Only a view it has: a name of its own making is of no page.
        if (eql(u8, f, "invalidate")) {
            if (part.ui.has(r.str(0))) try part.redraws.view(r.str(0));
            return r.reply(null);
        }
        if (eql(u8, f, "refresh")) {
            part.redraws.contributionsChanged();
            return r.reply(null);
        }
        if (eql(u8, f, "screen-of")) {
            if (!part.ui.has(r.str(0))) return r.reply(null);
            const screen = try screens.Screen.ofView(gpa, r.str(0), &part.later, part.version.permissions);
            return r.reply(try repOf(a, try part.core.addScreen(screen)));
        }
    }
    return error.UnknownImport;
}

// ---- answered from a task ----

fn wait(part: *Part, r: *runtime.Request, write: ?runtime.Write) !void {
    const a = r.arena.allocator();
    const eql = std.mem.eql;
    const iface = r.iface["gasho:plugin/".len..];
    const f = r.func;
    if (eql(u8, iface, "github")) {
        if (eql(u8, f, "read")) return r.reply(try ghRead(part, a, try stringsArg(a, r.arg(0)), r.arg(1)));
        if (eql(u8, f, "write")) {
            return r.reply(try ghWrite(part, a, write, null, try stringsArg(a, r.arg(0)), r.arg(1)));
        }
        if (eql(u8, f, "write-noted")) {
            return r.reply(try ghWrite(part, a, write, r.str(0), try stringsArg(a, r.arg(1)), r.arg(2)));
        }
        if (eql(u8, f, "read-attachment")) return r.reply(try readAttachment(part, a, r.str(0)));
        return error.UnknownImport;
    }
    if (eql(u8, iface, "process")) {
        if (eql(u8, f, "run")) {
            return r.reply(try run(part, a, r.str(0), try stringsArg(a, r.arg(1)), r.arg(2)));
        }
        if (eql(u8, f, "spawn")) {
            return r.reply(try spawnChild(part, a, r.str(0), try stringsArg(a, r.arg(1)), r.arg(2)));
        }
        const child = (part.resources.get(part.io(), &part.resources.children, r.rep(0)) orelse return error.UnknownResource).ref();
        defer child.release();
        try child.exited.wait(part.io());
        return r.reply(try json.from(a, .{ .code = child.code, .signal = child.signal }));
    }
    if (eql(u8, iface, "files")) return r.reply(try files(part, a, f, r.str(0)));
    if (eql(u8, iface, "shared")) {
        if (eql(u8, f, "get")) {
            part.mutex.lockUncancelable(part.io());
            defer part.mutex.unlock(part.io());
            const found: json.Value = if (part.shared.get(r.str(0))) |v|
                .{ .string = try json.stringifyAlloc(a, v) }
            else
                .null;
            return r.reply(try okValue(a, found));
        }
        return r.reply(try sharedSet(part, a, r.str(0), r.str(1)));
    }
    if (eql(u8, iface, "hub")) return r.reply(try hubCall(part, a, r.str(0), r.str(1)));
    if (eql(u8, iface, "worktrees")) {
        const origin = Origin.now(write, part.version.api);
        if (eql(u8, f, "all")) {
            const all = try part.plugins.opts.host.vtable.worktrees(part.plugins.opts.host.ctx, a);
            var out: json.Array = .empty;
            for (all) |x| try out.append(a, try values.worktree(a, x));
            return r.reply(.{ .array = out });
        }
        if (eql(u8, f, "remove")) return r.reply(try removeWorktree(part, a, origin, r.str(0), r.arg(1)));
        const unused = json.Value.asU64(r.arg(2)) orelse 0;
        return r.reply(try removeUnused(part, a, origin, r.str(0), r.arg(1), unused));
    }
    if (eql(u8, iface, "sessions")) return sessions(part, r, Origin.now(write, part.version.api));
    return error.UnknownImport;
}

// ---- files ----

fn files(part: *Part, a: Allocator, func: []const u8, path: []const u8) !json.Value {
    const eql = std.mem.eql;
    if (try denied(part, a, files_read)) |why| return userError(a, why);
    if (path.len > given_limit) return userError(a, given_too_much);
    const io = part.io();
    const reader = try files_mod.Files.init(a, io, part.plugins.opts.services.home);
    var why: BaseWhy = .{};
    if (eql(u8, func, "stat")) {
        const info = reader.stat(a, io, path, &why) catch |e| return filesError(a, e, why);
        return okValue(a, if (info) |i| try json.from(a, i) else .null);
    }
    if (eql(u8, func, "read-folder")) {
        const list = reader.readFolder(a, io, path, &why) catch |e| return filesError(a, e, why);
        return okValue(a, try json.from(a, list));
    }
    if (eql(u8, func, "read-text")) {
        const text = reader.readText(a, io, path, &why) catch |e| return filesError(a, e, why);
        return okValue(a, .{ .string = text });
    }
    const real = reader.realPath(a, io, path, &why) catch |e| return filesError(a, e, why);
    return okValue(a, .{ .string = real });
}

fn filesError(a: Allocator, e: files_mod.Error, why: BaseWhy) !json.Value {
    if (e == error.OutOfMemory) return error.OutOfMemory;
    return userError(a, why.text);
}

// ---- github ----

const ExecError = struct {
    message: []const u8,
    exit_code: ?i32 = null,
    not_found: bool = false,
    killed: bool = false,
    stdout: []const u8 = "",
    stderr: []const u8 = "",
    for_person: bool = false,

    fn value(e: ExecError, a: Allocator) !json.Value {
        var o = json.empty_object;
        try json.put(a, &o, "message", .{ .string = e.message });
        try json.put(a, &o, "exit-code", if (e.exit_code) |n| .{ .int = n } else .null);
        try json.put(a, &o, "not-found", .{ .bool = e.not_found });
        try json.put(a, &o, "killed", .{ .bool = e.killed });
        try json.put(a, &o, "stdout", .{ .string = e.stdout });
        try json.put(a, &o, "stderr", .{ .string = e.stderr });
        try json.put(a, &o, "for-person", .{ .bool = e.for_person });
        return o;
    }

    fn result(e: ExecError, a: Allocator) !json.Value {
        return errValue(a, try e.value(a));
    }
};

fn refused(a: Allocator, text_of: []const u8) !json.Value {
    return (ExecError{ .message = text_of, .for_person = true }).result(a);
}

fn ghAnswer(a: Allocator, answered: github.Answer) !json.Value {
    switch (answered) {
        .ok => |o| return okValue(a, try json.from(a, .{ .stdout = o.stdout, .stderr = o.stderr })),
        .err => |e| {
            var out: ExecError = .{ .message = e.message, .stdout = e.stdout, .stderr = e.stderr, .killed = e.killed == true };
            if (e.code) |c| switch (c) {
                .number => |n| out.exit_code = std.math.cast(i32, n),
                .name => |n| out.not_found = std.mem.eql(u8, n, "ENOENT"),
            };
            return out.result(a);
        },
    }
}

fn ghLimits(options: json.Value) struct { timeout: ?protocol.Int, buffer: ?protocol.Int } {
    return .{ .timeout = github.askLimit(options.get("timeout-ms")), .buffer = github.askLimit(options.get("max-output")) };
}

/// github.read.
fn ghRead(part: *Part, a: Allocator, args: []const []const u8, options: json.Value) !json.Value {
    // A part built for plugin API 2.0, which knew no such permission, uses gh without it.
    if (api.since(part.version.api, "2.1")) if (try denied(part, a, github_read)) |why| return refused(a, why);
    const repo = optField(options, "repo");
    if (totalLen(args) + optLen(repo) > given_limit) return refused(a, given_too_much);
    var said: []const u8 = "";
    _ = gh_args.check(a, .read, args, &said) catch |e| switch (e) {
        error.Refused => return refused(a, said),
        error.OutOfMemory => return error.OutOfMemory,
    };
    const limits = ghLimits(options);
    const proxy = part.plugins.opts.services.github;
    const flight = try proxy.read(.{
        .args = args,
        .repo = repo,
        .max_age_seconds = github.askLimit(options.get("max-age-seconds")),
        .timeout_ms = limits.timeout,
        .max_buffer = limits.buffer,
    });
    return ghAnswer(a, try proxy.take(a, flight));
}

/// What the operations log says of a write: `summary`, or the command where the plugin says nothing. A long argument (the
/// text of a comment) is cut.
fn saidOf(a: Allocator, summary: ?[]const u8, args: []const []const u8) ![]const u8 {
    if (summary) |s| {
        const short = try operations.inShort(a, s, operations.SUMMARY_MAX);
        if (short.len > 0) return short;
    }
    var line: std.ArrayList(u8) = .empty;
    try line.appendSlice(a, "gh");
    for (args) |x| try line.print(a, " {s}", .{try operations.inShort(a, x, arg_max)});
    if (args.len == 0) try line.append(a, ' ');
    return operations.inShort(a, line.items, operations.SUMMARY_MAX);
}

/// What gasho-daemon's own log says of a write that `said` is told of: the same, or, where the plugin says nothing, only
/// which command it is and of which repository. The texts it writes (a title, a comment) are not in the log.
fn loggedOf(a: Allocator, summary: ?[]const u8, said: []const u8, args: []const []const u8, repo: []const u8) ![]const u8 {
    if (summary) |s| if ((try operations.inShort(a, s, operations.SUMMARY_MAX)).len > 0) return said;
    // What follows `api` is a path or a flag.
    const words: usize = if (args.len > 0 and std.mem.eql(u8, args[0], "api")) 1 else 2;
    const what_ran = try std.mem.join(a, " ", args[0..@min(words, args.len)]);
    return operations.inShort(a, try std.fmt.allocPrint(a, "gh {s}（{s}）", .{ what_ran, repo }), operations.SUMMARY_MAX);
}

/// github.write, and write-noted with its `summary`.
fn ghWrite(
    part: *Part,
    a: Allocator,
    write: ?runtime.Write,
    summary: ?[]const u8,
    args: []const []const u8,
    options: json.Value,
) !json.Value {
    if (api.since(part.version.api, "2.1")) if (try denied(part, a, github_write)) |why| return refused(a, why);
    const w = write orelse
        return refused(a, if (api.since(part.version.api, wp.screens_write_since)) read_only_2 else read_only);
    const repo = optField(options, "repo") orelse "";
    if (totalLen(args) + repo.len + optLen(summary) > given_limit) return refused(a, given_too_much);
    const said = try saidOf(a, summary, args);
    var not: []const u8 = "";
    const list = gh_args.check(a, .write, args, &not) catch |e| switch (e) {
        error.Refused => return refused(a, not),
        error.OutOfMemory => return error.OutOfMemory,
    };
    gh_args.sameRepository(a, args, repo, &not) catch |e| switch (e) {
        error.Refused => return refused(a, not),
        error.OutOfMemory => return error.OutOfMemory,
    };
    const io = part.io();
    var why: BaseWhy = .{};
    // The copies are there until gh has ended.
    const copied = data_files.copied(a, io, part.data_dir, args, list, &why) catch |e| switch (e) {
        error.Failed => return refused(a, why.text),
        error.OutOfMemory => return error.OutOfMemory,
    };
    defer copied.remove(io);
    // The call of a "write" method is in the log already. Told before gh runs: also what fails, or is cut, is there;
    // what is refused is not.
    if (w.screen or summary != null) {
        // Also here: what is written while the Gasho server cannot be reached is not told later.
        log("plugin {s}: {s}", .{ part.id, try loggedOf(a, summary, said, copied.args, repo) });
        part.plugins.send(.{ .@"plugin.operation" = .{ .plugin = part.id, .request_id = w.request, .summary = said } });
    }
    const limits = ghLimits(options);
    return ghAnswer(a, try part.plugins.opts.services.github.write(a, .{
        .args = copied.args,
        .repo = repo,
        .timeout_ms = limits.timeout,
        .max_buffer = limits.buffer,
    }));
}

fn readAttachment(part: *Part, a: Allocator, url: []const u8) !json.Value {
    // Whatever plugin API it says: 2.0 has no such import.
    if (try denied(part, a, github_read)) |why| return refused(a, why);
    switch (try part.plugins.opts.services.attachments.read(a, url)) {
        .image => |image| {
            const res = &part.resources;
            const rep = res.add(part.io(), part.gpa(), &res.images, image) catch |e| {
                image.release();
                return e;
            };
            var o = try repOf(a, rep);
            var getters = json.empty_object;
            try json.put(a, &getters, "media-type", .{ .string = image.media_type });
            try json.put(a, &o, "$obj", getters);
            return okValue(a, o);
        },
        .open => return okValue(a, .null),
        .fail => |e| return refused(a, e),
    }
}

// ---- process ----

fn givenToRun(name: []const u8, args: []const []const u8, options: json.Value) usize {
    var n = name.len + totalLen(args) + optLen(optField(options, "cwd"));
    if (options.get("env")) |env| if (json.Value.asArray(env)) |list| for (list) |pair| {
        if (json.Value.asArray(pair)) |p| for (p) |s| {
            n += optLen(json.Value.asString(s));
        };
    };
    return n;
}

const Command = union(enum) { run: proc.SpawnOptions, not: ExecError };

/// Why a command may not run here, or how it runs: its program, its folder, its arguments and variables.
fn command(part: *Part, a: Allocator, name: []const u8, args: []const []const u8, options: json.Value) !Command {
    if (!has(part, "process")) return .{ .not = .{ .message = no_process, .not_found = true, .for_person = true } };
    const allowed = blk: {
        if (name.len == 0 or std.mem.indexOfScalar(u8, name, '/') != null) break :blk false;
        for (part.version.commands) |c| if (std.mem.eql(u8, c, name)) break :blk true;
        break :blk false;
    };
    if (!allowed) return .{ .not = .{
        .message = try std.fmt.allocPrint(a, "{s}（{s}）", .{ not_a_command, name }),
        .not_found = true,
        .for_person = true,
    } };
    var env: std.ArrayList(proc.EnvVar) = .empty;
    if (options.get("env")) |list| if (json.Value.asArray(list)) |pairs| for (pairs) |pair| {
        const p = json.Value.asArray(pair) orelse continue;
        if (p.len != 2) continue;
        try env.append(a, .{ .name = json.Value.asString(p[0]) orelse "", .value = json.Value.asString(p[1]) orelse "" });
    };
    if (run_rules.refusedName(env.items)) |bad| {
        return .{ .not = .{ .message = try std.fmt.allocPrint(a, "{s}{s}", .{ bad_env, bad }), .for_person = true } };
    }
    const io = part.io();
    const host = part.plugins.opts.host;
    var roots: std.ArrayList([]const u8) = .empty;
    try roots.append(a, part.data_dir);
    try roots.appendSlice(a, try host.vtable.folders(host.ctx, a));
    var exact: std.ArrayList([]const u8) = .empty;
    for (try host.vtable.sessions(host.ctx, a)) |s| try exact.append(a, s.cwd);
    const cwd = try run_rules.folder(a, io, optField(options, "cwd") orelse part.data_dir, roots.items, exact.items) orelse
        return .{ .not = .{ .message = bad_cwd, .for_person = true } };
    const program_name = try host.vtable.program(host.ctx, a, name);
    const path = try run_rules.absolutePath(a, util.getenv("PATH"));
    const program = try run_rules.findProgram(a, io, program_name, path) orelse return .{ .not = .{
        .message = try std.fmt.allocPrint(a, "gasho-daemon の PATH に {s} がありません。", .{name}),
        .not_found = true,
    } };
    const argv = try a.alloc([]const u8, args.len + 1);
    argv[0] = program;
    @memcpy(argv[1..], args);
    var all: std.ArrayList(proc.EnvVar) = .empty;
    try all.append(a, .{ .name = "GH_PROMPT_DISABLED", .value = "1" });
    try all.append(a, .{ .name = "GIT_TERMINAL_PROMPT", .value = "0" });
    try all.appendSlice(a, env.items);
    if (path) |p| try all.append(a, .{ .name = "PATH", .value = p });
    return .{ .run = .{
        .argv = argv,
        .cwd = cwd,
        .env = all.items,
        .env_remove = if (path == null) &.{"PATH"} else &.{},
        .own_group = true,
        .stdin = .pipe,
        .stdout = .pipe,
        .stderr = .pipe,
    } };
}

fn spawnError(a: Allocator, name: []const u8, e: anyerror) !ExecError {
    const text = if (e == error.Stopped) commands_mod.STOPPED else try why_zig.osError(a, e);
    return .{
        .message = try std.fmt.allocPrint(a, "{s} を動かせませんでした：{s}", .{ name, text }),
        .not_found = e == error.FileNotFound,
    };
}

const Capped = struct {
    out: std.ArrayList(u8) = .empty,
    over: bool = false,
};

/// Reads a pipe until it ends, keeping at most `max`; over it, the group is stopped.
fn readCapped(gpa: Allocator, io: Io, file: Io.File, max: usize, into: *Capped, group: commands_mod.Group) Io.Cancelable!void {
    var buf: [stream_chunk]u8 = undefined;
    while (true) {
        const n = file.readStreaming(io, &.{&buf}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return,
        };
        if (n == 0) return;
        into.out.appendSlice(gpa, buf[0..n]) catch return;
        if (into.out.items.len > max) {
            into.out.items.len = max;
            into.over = true;
            group.stop();
            return;
        }
    }
}

fn writeAll(io: Io, file: Io.File, data: []const u8) Io.Cancelable!void {
    defer file.close(io);
    file.writeStreamingAll(io, data) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {},
    };
}

/// As std's ExitStatus says a signal.
fn signalName(n: u32) []const u8 {
    return switch (n) {
        1 => " (SIGHUP)",
        2 => " (SIGINT)",
        3 => " (SIGQUIT)",
        4 => " (SIGILL)",
        5 => " (SIGTRAP)",
        6 => " (SIGABRT)",
        7 => " (SIGBUS)",
        8 => " (SIGFPE)",
        9 => " (SIGKILL)",
        10 => " (SIGUSR1)",
        11 => " (SIGSEGV)",
        12 => " (SIGUSR2)",
        13 => " (SIGPIPE)",
        14 => " (SIGALRM)",
        15 => " (SIGTERM)",
        16 => " (SIGSTKFLT)",
        17 => " (SIGCHLD)",
        18 => " (SIGCONT)",
        19 => " (SIGSTOP)",
        20 => " (SIGTSTP)",
        21 => " (SIGTTIN)",
        22 => " (SIGTTOU)",
        23 => " (SIGURG)",
        24 => " (SIGXCPU)",
        25 => " (SIGXFSZ)",
        26 => " (SIGVTALRM)",
        27 => " (SIGPROF)",
        28 => " (SIGWINCH)",
        29 => " (SIGIO)",
        30 => " (SIGPWR)",
        31 => " (SIGSYS)",
        else => "",
    };
}

/// Runs a command and waits for it, as process.run says.
fn run(part: *Part, a: Allocator, name: []const u8, args: []const []const u8, options: json.Value) !json.Value {
    const stdin: ?[]const u8 = blk: {
        const v = options.get("stdin") orelse break :blk null;
        if (v == .null) break :blk null;
        break :blk try bytesOf(a, v);
    };
    if (optLen(stdin) + givenToRun(name, args, options) > given_limit) return refused(a, given_too_much);
    var spawn_options = switch (try command(part, a, name, args, options)) {
        .run => |o| o,
        .not => |e| return e.result(a),
    };
    const timeout_ms = if (optU32(options, "timeout-ms")) |t| @max(t, 1) else run_timeout_ms;
    const max: usize = if (optU32(options, "max-output")) |m| @intCast(@min(m, run_max_output_limit)) else run_max_output;
    if (stdin == null) spawn_options.stdin = .ignore;
    const io = part.io();
    const gpa = part.gpa();
    var spawned = part.plugins.commands.spawn(a, spawn_options) catch |e| return (try spawnError(a, name, e)).result(a);
    // kill_on_drop: only the command itself. What it started is its group's (`Group.stop`), which may outlive it.
    defer {
        if (spawned.child.term == null) _ = std.c.kill(spawned.child.pid, .KILL);
        spawned.child.detach(io);
    }
    // Canceled with the part while the command runs, the group is stopped.
    defer spawned.group.deinit();
    var input: ?Io.Future(Io.Cancelable!void) = null;
    defer if (input) |*x| x.cancel(io) catch {};
    if (stdin) |data| if (spawned.child.stdin) |file| {
        spawned.child.stdin = null;
        input = io.concurrent(writeAll, .{ io, file, data }) catch blk: {
            file.close(io);
            break :blk null;
        };
    };
    var out: Capped = .{};
    defer out.out.deinit(gpa);
    var err: Capped = .{};
    defer err.out.deinit(gpa);
    const Race = union(enum) { done: Io.Cancelable!?proc.Term, late: Io.Cancelable!void };
    var buffer: [2]Race = undefined;
    var select: Io.Select(Race) = .init(io, &buffer);
    defer select.cancelDiscard();
    const Work = struct {
        fn work(
            g: Allocator,
            gio: Io,
            child: *proc.Child,
            group: commands_mod.Group,
            limit: usize,
            o: *Capped,
            e: *Capped,
        ) Io.Cancelable!?proc.Term {
            var other = gio.concurrent(readCapped, .{ g, gio, child.stderr.?, limit, e, group }) catch return null;
            defer other.cancel(gio) catch {};
            try readCapped(g, gio, child.stdout.?, limit, o, group);
            try other.await(gio);
            const term = child.wait(gio) catch |x| switch (x) {
                error.Canceled => return error.Canceled,
                else => return null,
            };
            group.ended();
            return term;
        }
        fn late(gio: Io, ms: u64) Io.Cancelable!void {
            try gio.sleep(.fromMilliseconds(@intCast(ms)), .awake);
        }
    };
    try select.concurrent(.done, Work.work, .{ gpa, io, &spawned.child, spawned.group, max, &out, &err });
    try select.concurrent(.late, Work.late, .{ io, timeout_ms });
    const term: ?proc.Term = switch (try select.await()) {
        .done => |t| try t,
        .late => {
            spawned.group.stop();
            return (ExecError{
                .message = try std.fmt.allocPrint(a, "{s} が {d} ms のうちに終わりませんでした。", .{ name, timeout_ms }),
                .killed = true,
            }).result(a);
        },
    };
    const stdout = try util.utf8Lossy(a, try a.dupe(u8, out.out.items));
    const stderr = try util.utf8Lossy(a, try a.dupe(u8, err.out.items));
    if (out.over or err.over) {
        return (ExecError{
            .message = try std.fmt.allocPrint(a, "{s} の出力が {d} バイトを超えました。", .{ name, max }),
            .killed = true,
            .stdout = stdout,
            .stderr = stderr,
        }).result(a);
    }
    const t = term orelse return (ExecError{ .message = try std.fmt.allocPrint(a, "{s}：wait failed", .{name}) }).result(a);
    var failed_: ExecError = .{ .message = "", .stdout = stdout, .stderr = stderr };
    switch (t) {
        .exited => |code| {
            if (code == 0) return okValue(a, try json.from(a, .{ .stdout = stdout, .stderr = stderr }));
            failed_.exit_code = code;
            failed_.message = try std.fmt.allocPrint(a, "{s} が失敗しました（exit status: {d}）。", .{ name, code });
        },
        .signal => |s| {
            const n: u32 = @intCast(@backingInt(s));
            failed_.killed = true;
            failed_.message = try std.fmt.allocPrint(a, "{s} が失敗しました（signal: {d}{s}）。", .{ name, n, signalName(n) });
        },
        else => {
            failed_.killed = true;
            failed_.message = try std.fmt.allocPrint(a, "{s} が失敗しました。", .{name});
        },
    }
    return failed_.result(a);
}

/// A list<u8> of the shim: {"$b":base64}, or an array of numbers.
fn bytesOf(a: Allocator, v: json.Value) ![]const u8 {
    if (v.get("$b")) |b| {
        const text = json.Value.asString(b) orelse return "";
        const dec = std.base64.standard.Decoder;
        const out = try a.alloc(u8, try dec.calcSizeForSlice(text));
        try dec.decode(out, text);
        return out;
    }
    const list = json.Value.asArray(v) orelse return "";
    const out = try a.alloc(u8, list.len);
    for (out, list) |*o, x| o.* = @truncate(json.Value.asU64(x) orelse 0);
    return out;
}

/// process.spawn: the command is left running.
fn spawnChild(part: *Part, a: Allocator, name: []const u8, args: []const []const u8, options: json.Value) !json.Value {
    if (givenToRun(name, args, options) > given_limit) return refused(a, given_too_much);
    const spawn_options = switch (try command(part, a, name, args, options)) {
        .run => |o| o,
        .not => |e| return e.result(a),
    };
    const gpa = part.gpa();
    const io = part.io();
    const child = try gpa.create(Child);
    var arena: std.heap.ArenaAllocator = .init(gpa);
    const spawned = part.plugins.commands.spawn(arena.allocator(), spawn_options) catch |e| {
        arena.deinit();
        gpa.destroy(child);
        return (try spawnError(a, name, e)).result(a);
    };
    child.* = .{
        .part = part,
        .io = io,
        .gpa = gpa,
        .arena = arena,
        .child = spawned.child,
        .group = spawned.group,
        .stdin = spawned.child.stdin,
        .stdout = spawned.child.stdout,
        .stderr = spawned.child.stderr,
    };
    // The files are the Child's now; `watch` only reaps.
    child.child.stdin = null;
    child.child.stdout = null;
    child.child.stderr = null;
    _ = child.ref();
    // Not of the instance's group: it is reaped also after the part is gone (stopping it ends it).
    part.plugins.group.concurrent(io, Child.watch, .{child}) catch {
        child.group.stop();
        child.child.deinit(io);
        child.group.ended();
        child.exited.set(io);
        child.release();
    };
    const res = &part.resources;
    const rep = res.add(io, gpa, &res.children, child) catch |e| {
        child.group.stop();
        child.release();
        return e;
    };
    return okValue(a, try repOf(a, rep));
}

fn streamValue(a: Allocator, kind: []const u8, id: u64) !json.Value {
    var o = json.empty_object;
    try json.put(a, &o, kind, .{ .int = @intCast(id) });
    return o;
}

fn newStream(part: *Part, inst: *runtime.Instance, id: u64) !*Stream {
    const gpa = part.gpa();
    const s = try gpa.create(Stream);
    s.* = .{ .part = part, .inst = inst, .id = id };
    errdefer gpa.destroy(s);
    part.resources.mutex.lockUncancelable(part.io());
    defer part.resources.mutex.unlock(part.io());
    try part.resources.streams.put(gpa, id, s);
    return s;
}

fn forgetStream(s: *Stream) void {
    const part = s.part;
    const held = part.resources.take(part.io(), &part.resources.streams, s.id);
    if (held) |x| x.release();
}

/// read-stdout, read-stderr: what `file` gives, as a stream the part reads; a stream that has ended without one.
fn readStream(part: *Part, r: *runtime.Request, child: *Child, file: ?Io.File) !void {
    const a = r.arena.allocator();
    const host = r.inst.rt.host;
    const id = shim.gsw_stream_new(host, r.inst.id);
    if (id == 0) return error.NoStream;
    const value = try streamValue(a, "$stream", id);
    const f = file orelse {
        r.reply(value);
        _ = shim.gsw_stream_close(host, r.inst.id, id);
        return;
    };
    const s = try newStream(part, r.inst, id);
    r.reply(value);
    r.inst.group.concurrent(part.io(), pumpRead, .{ s, child.ref(), f }) catch {
        _ = shim.gsw_stream_close(host, r.inst.id, id);
        f.close(part.io());
        child.release();
        forgetStream(s);
        s.release();
    };
}

fn pumpRead(s: *Stream, child: *Child, file: Io.File) Io.Cancelable!void {
    const io = s.part.io();
    defer s.release();
    defer forgetStream(s);
    defer child.release();
    defer file.close(io);
    const host = s.inst.rt.host;
    var buf: [stream_chunk]u8 = undefined;
    while (!s.closed.load(.seq_cst)) {
        const n = file.readStreaming(io, &.{&buf}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => break,
        };
        if (n == 0) break;
        s.taken.reset();
        if (s.closed.load(.seq_cst)) break;
        if (shim.gsw_stream_write(host, s.inst.id, s.id, &buf, n) != 0) break;
        try s.taken.wait(io);
    }
    _ = shim.gsw_stream_close(host, s.inst.id, s.id);
}

/// write-stdin: what the part sends on its stream goes to `file` (closed at the stream's end); a future of how it went.
fn writeStream(part: *Part, r: *runtime.Request, child: *Child, file: ?Io.File) !void {
    const a = r.arena.allocator();
    const host = r.inst.rt.host;
    const data = json.Value.asU64(r.arg(1).get("$stream")) orelse return error.NoStream;
    const future = shim.gsw_future_new(host, r.inst.id);
    if (future == 0) return error.NoStream;
    const value = try streamValue(a, "$future", future);
    const f = file orelse {
        r.reply(value);
        _ = shim.gsw_stream_drop(host, r.inst.id, data);
        resolve(r.inst, future, "{\"err\":\"closed\"}");
        return;
    };
    const s = try newStream(part, r.inst, data);
    r.reply(value);
    r.inst.group.concurrent(part.io(), pumpWrite, .{ s, child.ref(), f, future }) catch {
        _ = shim.gsw_stream_drop(host, r.inst.id, data);
        resolve(r.inst, future, "{\"err\":\"failed\"}");
        f.close(part.io());
        child.release();
        forgetStream(s);
        s.release();
    };
}

fn resolve(inst: *runtime.Instance, future: u64, value: []const u8) void {
    _ = shim.gsw_future_resolve(inst.rt.host, inst.id, future, value.ptr, value.len);
}

fn pumpWrite(s: *Stream, child: *Child, file: Io.File, future: u64) Io.Cancelable!void {
    const io = s.part.io();
    const gpa = s.part.gpa();
    defer s.release();
    defer forgetStream(s);
    defer child.release();
    defer file.close(io);
    const host = s.inst.rt.host;
    while (true) {
        try s.given.wait(io);
        s.given.reset();
        const data = s.data;
        s.data = null;
        if (data) |bytes| {
            defer gpa.free(bytes);
            file.writeStreamingAll(io, bytes) catch |e| {
                if (e == error.Canceled) return error.Canceled;
                _ = shim.gsw_stream_drop(host, s.inst.id, s.id);
                return resolve(s.inst, future, if (e == error.BrokenPipe) "{\"err\":\"closed\"}" else "{\"err\":\"failed\"}");
            };
            _ = shim.gsw_stream_ack(host, s.inst.id, s.id);
            continue;
        }
        if (s.end) break;
    }
    resolve(s.inst, future, "{\"ok\":null}");
}

/// The "stream-*" events (on the event thread: nothing waits here).
pub fn onStream(ctx: *anyopaque, inst: *runtime.Instance, event: json.Value) void {
    const part: *Part = @ptrCast(@alignCast(ctx));
    const io = part.io();
    const ev = json.Value.asString(event.get("ev")) orelse return;
    const id = json.Value.asU64(event.get("stream")) orelse return;
    const res = &part.resources;
    res.mutex.lockUncancelable(io);
    defer res.mutex.unlock(io);
    const s = res.streams.get(id) orelse {
        if (std.mem.eql(u8, ev, "stream-data")) _ = shim.gsw_stream_drop(inst.rt.host, inst.id, id);
        return;
    };
    if (std.mem.eql(u8, ev, "stream-taken")) {
        s.taken.set(io);
    } else if (std.mem.eql(u8, ev, "stream-closed")) {
        s.closed.store(true, .seq_cst);
        s.taken.set(io);
    } else if (std.mem.eql(u8, ev, "stream-data")) {
        const text = json.Value.asString(event.get("data")) orelse "";
        const dec = std.base64.standard.Decoder;
        const len = dec.calcSizeForSlice(text) catch 0;
        const bytes = part.gpa().alloc(u8, len) catch {
            _ = shim.gsw_stream_drop(inst.rt.host, inst.id, id);
            return;
        };
        dec.decode(bytes, text) catch {};
        if (s.data) |old| part.gpa().free(old);
        s.data = bytes;
        s.given.set(io);
    } else if (std.mem.eql(u8, ev, "stream-end")) {
        s.end = true;
        s.given.set(io);
    }
}

// ---- sessions ----

fn failed(result: json.Value) ?[]const u8 {
    if (result.get("ok")) |ok| if (json.Value.asBool(ok) == true) return null;
    return optField(result, "error") orelse "失敗しました。";
}

/// A change of a session or a worktree, made in a task of its own (operations.rs `changed`): it goes on, and is told
/// of, also when the part stops waiting for it.
const Change = struct {
    gpa: Allocator,
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32) = .init(2),
    done: Io.Event = .unset,
    plugins: *wp.WasmPlugins,
    note: ?operations.Note = null,
    what: What = undefined,
    outcome: RemoveOutcome = .{ .result = .null },

    const What = union(enum) { command: json.Value, launch: LaunchOptions, remove_unused: RemoveUnused };

    fn release(c: *Change) void {
        if (c.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = c.gpa;
        c.arena.deinit();
        gpa.destroy(c);
    }

    fn run(c: *Change) Io.Cancelable!void {
        defer c.release();
        defer c.done.set(c.plugins.io);
        const a = c.arena.allocator();
        const host = c.plugins.opts.host;
        const got: anyerror!RemoveOutcome = switch (c.what) {
            .command => |m| if (host.vtable.command(host.ctx, a, m)) |r| .{ .result = r } else |e| e,
            .launch => |o| if (host.vtable.launch(host.ctx, a, o)) |r| .{ .result = r } else |e| e,
            .remove_unused => |o| host.vtable.remove_unused(host.ctx, a, o),
        };
        c.outcome = got catch |e| if (e == error.Canceled) return error.Canceled else .{ .result = json.from(a, .{
            .ok = false,
            .@"error" = @as([]const u8, operations.NO_ANSWER),
        }) catch .null };
        if (c.note) |note| if (c.outcome == .result and operations.done(c.outcome.result)) {
            log("{s}", .{note.line});
            c.plugins.send(note.message);
        };
    }
};

/// Makes the change and waits for it; what it gave is in `a`. The summary is made before, while what goes is still there.
fn changeOf(part: *Part, a: Allocator, origin: Origin, summary: []const u8, what: Change.What) !RemoveOutcome {
    const gpa = part.gpa();
    const io = part.io();
    const c = try gpa.create(Change);
    c.* = .{ .gpa = gpa, .arena = .init(gpa), .plugins = part.plugins };
    var started = false;
    defer {
        if (!started) c.release();
        c.release();
    }
    const ca = c.arena.allocator();
    var own_origin = origin;
    if (origin.request) |r| own_origin.request = try ca.dupe(u8, r);
    c.note = try operations.note(ca, own_origin, try ca.dupe(u8, part.id), try ca.dupe(u8, summary));
    c.what = switch (what) {
        .command => |m| .{ .command = try runtime.copy(ca, m) },
        .launch => |o| .{ .launch = try values.copyDeep(ca, o) },
        .remove_unused => |o| .{ .remove_unused = try values.copyDeep(ca, o) },
    };
    try part.plugins.group.concurrent(io, Change.run, .{c});
    started = true;
    try c.done.wait(io);
    return switch (c.outcome) {
        .result => |r| .{ .result = try runtime.copy(a, r) },
        .in_use => |why| .{ .in_use = try a.dupe(u8, why) },
    };
}

/// The summary is made before the change, while what goes is still there.
fn commandOf(part: *Part, a: Allocator, origin: Origin, summary: []const u8, m: json.Value) !json.Value {
    if ((try json.stringifyAlloc(a, m)).len > given_limit) {
        return json.from(a, .{ .ok = false, .@"error" = @as([]const u8, given_too_much) });
    }
    return (try changeOf(part, a, origin, summary, .{ .command = m })).result;
}

fn sessionSummary(part: *Part, a: Allocator, what: []const u8, id: []const u8) ![]const u8 {
    const host = part.plugins.opts.host;
    return operations.ofSession(a, try host.vtable.sessions(host.ctx, a), what, id);
}

fn message(a: Allocator, fields: []const struct { []const u8, json.Value }) !json.Value {
    var o = json.empty_object;
    for (fields) |f| if (f[1] != .null) try json.put(a, &o, f[0], f[1]);
    return o;
}

fn viaOf(part: *Part, a: Allocator) !json.Value {
    return .{ .string = try std.fmt.allocPrint(a, "plugin:{s}", .{part.id}) };
}

fn str(s: []const u8) json.Value {
    return .{ .string = s };
}

fn sessions(part: *Part, r: *runtime.Request, origin: Origin) !void {
    const a = r.arena.allocator();
    const eql = std.mem.eql;
    const io = part.io();
    const gpa = part.gpa();
    const f = r.func;
    const res = &part.resources;
    const host = part.plugins.opts.host;
    if (eql(u8, f, "all")) {
        var out: json.Array = .empty;
        for (try host.vtable.sessions(host.ctx, a)) |s| try out.append(a, try values.session(a, s));
        return r.reply(.{ .array = out });
    }
    if (eql(u8, f, "get")) {
        for (try host.vtable.sessions(host.ctx, a)) |s| {
            if (std.mem.eql(u8, s.id, r.str(0))) return r.reply(try values.session(a, s));
        }
        return r.reply(.null);
    }
    if (eql(u8, f, "activity")) {
        const activity = try host.vtable.activity(host.ctx, a, r.str(0));
        var o = json.empty_object;
        try json.put(a, &o, "turn-started-at", if (activity.turn_started_at) |t| .{ .int = @intCast(t) } else .null);
        var tool: json.Value = .null;
        if (activity.tool) |t| {
            tool = json.empty_object;
            try json.put(a, &tool, "name", str(t.name));
            try json.put(a, &tool, "summary", optString(t.summary));
            try json.put(a, &tool, "started-at", .{ .int = @intCast(t.started_at) });
        }
        try json.put(a, &o, "tool", tool);
        return r.reply(o);
    }
    if (eql(u8, f, "messages")) {
        if (try denied(part, a, session_read)) |why| return r.reply(try userError(a, why));
        const max = @min(json.Value.asU64(r.arg(1)) orelse 0, messages_mod.MAX_MESSAGES);
        var out: json.Array = .empty;
        if (max > 0) {
            const said = switch (try host.vtable.messages(host.ctx, a, r.str(0), @intCast(max))) {
                .ok => |s| s,
                .fail => |why| return r.reply(try userError(a, why)),
            };
            for (messages_mod.newest(said, @intCast(max))) |m| {
                var getters = json.empty_object;
                try json.put(a, &getters, "id", optString(m.id));
                try json.put(a, &getters, "role", str(m.role));
                try json.put(a, &getters, "text", str(m.text));
                try json.put(a, &getters, "at", if (m.at) |t| .{ .int = @intCast(t) } else .null);
                var o = json.empty_object;
                try json.put(a, &o, "$obj", getters);
                try out.append(a, o);
            }
        }
        return r.reply(try okValue(a, .{ .array = out }));
    }
    if (eql(u8, f, "can-ask-copy")) {
        const why = try denied(part, a, session_ask) orelse try host.vtable.can_ask_copy(host.ctx, a, r.str(0));
        return r.reply(if (why) |x| try errValue(a, str(x)) else try okValue(a, .null));
    }
    if (eql(u8, f, "ask-copy")) {
        const options = res.take(io, &res.asks, r.rep(2)) orelse return error.UnknownResource;
        defer Resources.freeOwned(gpa, options);
        const prompt = r.str(1);
        if (prompt.len > given_limit) return r.reply(try userError(a, given_too_much));
        if (try denied(part, a, session_ask) orelse try host.vtable.can_ask_copy(host.ctx, a, r.str(0))) |why| {
            return r.reply(try userError(a, why));
        }
        const asker: ask_mod.Asker = .{ .ctx = part.plugins, .run = askCopy };
        const asked = try ask_mod.ask(gpa, io, &part.plugins.group, asker, r.str(0), prompt, options.value);
        const rep = res.add(io, gpa, &res.asked, asked) catch |e| {
            asked.drop();
            return e;
        };
        return r.reply(try okValue(a, try repOf(a, rep)));
    }
    if (eql(u8, f, "[method]asked.answer")) {
        const asked = res.get(io, &res.asked, r.rep(0)) orelse return error.UnknownResource;
        asked.retain();
        defer asked.release();
        return r.reply(switch (try asked.answer(io)) {
            .ok => |t| try okValue(a, str(t)),
            .user => |t| try userError(a, t),
            .internal => |t| try pluginError(a, "internal", t),
        });
    }
    if (eql(u8, f, "send-input")) {
        const o = res.take(io, &res.inputs, r.rep(2)) orelse return error.UnknownResource;
        defer Resources.freeOwned(gpa, o);
        if (try denied(part, a, "session.input")) |why| return r.reply(try userError(a, why));
        const id = r.str(0);
        const v = o.value;
        const result = try commandOf(part, a, origin, try sessionSummary(part, a, "セッションに送信", id), try message(a, &.{
            .{ "type", str("session.input") },
            .{ "sessionId", str(id) },
            .{ "text", str(r.str(1)) },
            .{ "model", optString(v.model) },
            .{ "effort", optString(v.effort) },
            .{ "ultracode", if (v.ultracode) |u| .{ .bool = u } else .null },
            .{ "agentModel", optString(v.agent_model) },
            .{ "agentEffort", optString(v.agent_effort) },
            .{ "via", try viaOf(part, a) },
        }));
        if (failed(result)) |e| return r.reply(try userError(a, e));
        var out = json.empty_object;
        try json.put(a, &out, "queued", .{ .bool = json.Value.asBool(result.get("queued") orelse .null) == true });
        try json.put(a, &out, "warning", optString(optField(result, "warning")));
        try json.put(a, &out, "unapplied", try texts(a, result.get("unapplied")));
        return r.reply(try okValue(a, out));
    }
    if (eql(u8, f, "launch") or eql(u8, f, "start")) {
        const o = res.take(io, &res.launches, r.rep(0)) orelse return error.UnknownResource;
        defer Resources.freeOwned(gpa, o);
        if (try denied(part, a, "session.launch")) |why| {
            return r.reply(try errValue(a, try variant(a, "failed", str(why))));
        }
        const v = o.value;
        const size = v.cwd.len + optLen(v.name) + optLen(v.agent) + optLen(v.model) + optLen(v.effort) + optLen(v.profile);
        if (size > given_limit) return r.reply(try errValue(a, try variant(a, "failed", str(given_too_much))));
        const summary = try operations.launched(a, v.name, v.cwd);
        const result = (try changeOf(part, a, origin, summary, .{ .launch = v })).result;
        if (json.Value.asBool(result.get("needsTrust") orelse .null) == true) {
            return r.reply(try errValue(a, try variant(a, "needs-trust", try texts(a, result.get("trustWarnings")))));
        }
        if (failed(result)) |e| return r.reply(try errValue(a, try variant(a, "failed", str(e))));
        const id = str(optField(result, "sessionId") orelse "");
        if (eql(u8, f, "launch")) return r.reply(try okValue(a, id));
        var out = json.empty_object;
        try json.put(a, &out, "id", id);
        try json.put(a, &out, "warning", optString(optField(result, "warning")));
        return r.reply(try okValue(a, out));
    }
    const id = r.str(0);
    if (eql(u8, f, "resume")) {
        if (try denied(part, a, "session.launch")) |why| return r.reply(try userError(a, why));
        const result = try commandOf(part, a, origin, try sessionSummary(part, a, "セッションを開き直し", id), try message(a, &.{
            .{ "type", str("session.resume") },
            .{ "sessionId", str(id) },
        }));
        if (failed(result)) |e| return r.reply(try userError(a, e));
        var out = json.empty_object;
        try json.put(a, &out, "id", str(optField(result, "sessionId") orelse ""));
        try json.put(a, &out, "warning", optString(optField(result, "warning")));
        return r.reply(try okValue(a, out));
    }
    if (eql(u8, f, "wake")) {
        if (try denied(part, a, "session.launch")) |why| return r.reply(try userError(a, why));
        const result = try commandOf(part, a, origin, try sessionSummary(part, a, "セッションを休止から復帰", id), try message(a, &.{
            .{ "type", str("session.wake") },
            .{ "sessionId", str(id) },
        }));
        return r.reply(if (failed(result)) |e| try userError(a, e) else try okValue(a, .null));
    }
    if (eql(u8, f, "remove")) {
        if (try denied(part, a, "session.remove")) |why| return r.reply(try userError(a, why));
        const result = try commandOf(part, a, origin, try sessionSummary(part, a, "セッションを削除", id), try message(a, &.{
            .{ "type", str("session.remove") },
            .{ "sessionId", str(id) },
            .{ "via", try viaOf(part, a) },
        }));
        return r.reply(if (failed(result)) |e| try userError(a, e) else try okValue(a, .null));
    }
    return error.UnknownImport;
}

fn askCopy(ctx: *anyopaque, arena: Allocator, io: Io, id: []const u8, prompt: []const u8, options: AskOptions, stop: *const ask_mod.Stop) ask_mod.Result {
    _ = io;
    const w: *wp.WasmPlugins = @ptrCast(@alignCast(ctx));
    const host = w.opts.host;
    return host.vtable.ask_copy(host.ctx, arena, id, prompt, options, stop) catch |e| .{ .internal = @errorName(e) };
}

// ---- worktrees ----

/// command.result → removed, or why not.
fn removal(a: Allocator, result: json.Value) !json.Value {
    if (result.get("changes")) |c| if (c == .object) {
        const n = struct {
            fn of(v: json.Value, key: []const u8) i64 {
                const x = json.Value.asU64(v.get(key) orelse .null) orelse 0;
                return std.math.cast(u32, x) orelse 0;
            }
        };
        var o = json.empty_object;
        try json.put(a, &o, "uncommitted", .{ .int = n.of(c, "uncommitted") });
        try json.put(a, &o, "unpushed", .{ .int = n.of(c, "unpushed") });
        return errValue(a, try variant(a, "has-changes", o));
    };
    if (failed(result)) |e| return errValue(a, try variant(a, "failed", str(e)));
    var o = json.empty_object;
    try json.put(a, &o, "sessions", try texts(a, result.get("ended")));
    try json.put(a, &o, "warning", optString(optField(result, "warning")));
    return okValue(a, o);
}

fn worktreeSummary(part: *Part, a: Allocator, path: []const u8, branch: ?[]const u8) ![]const u8 {
    const host = part.plugins.opts.host;
    return operations.worktreeRemoved(a, try host.vtable.worktrees(host.ctx, a), path, branch);
}

fn removeWorktree(part: *Part, a: Allocator, origin: Origin, path: []const u8, options: json.Value) !json.Value {
    if (try denied(part, a, "worktree.remove")) |why| return errValue(a, try variant(a, "failed", str(why)));
    const branch = optField(options, "branch");
    const result = try commandOf(part, a, origin, try worktreeSummary(part, a, path, branch), try message(a, &.{
        .{ "type", str("worktree.remove") },
        .{ "path", str(path) },
        .{ "branch", optString(branch) },
        .{ "force", .{ .bool = json.Value.asBool(options.get("force") orelse .null) == true } },
        .{ "pushed", try texts(a, options.get("pushed")) },
        .{ "via", try viaOf(part, a) },
    }));
    return removal(a, result);
}

fn removeUnused(part: *Part, a: Allocator, origin: Origin, path: []const u8, options: json.Value, unused_ms: u64) !json.Value {
    if (try denied(part, a, "worktree.remove")) |why| return errValue(a, try variant(a, "failed", str(why)));
    const branch = optField(options, "branch");
    const pushed = try stringsArg(a, options.get("pushed") orelse .null);
    if (optLen(branch) + totalLen(pushed) + path.len > given_limit) {
        return errValue(a, try variant(a, "failed", str(given_too_much)));
    }
    const summary = try worktreeSummary(part, a, path, branch);
    const outcome = try changeOf(part, a, origin, summary, .{ .remove_unused = .{
        .path = path,
        .branch = branch,
        .force = json.Value.asBool(options.get("force") orelse .null) == true,
        .pushed = pushed,
        .unused_for_ms = unused_ms,
    } });
    switch (outcome) {
        .in_use => |why| return errValue(a, try variant(a, "in-use", str(why))),
        .result => |result| return removal(a, result),
    }
}

// ---- shared, hub ----

fn parseValue(a: Allocator, text: []const u8) !?json.Value {
    return json.parse(a, try a.dupe(u8, text)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
}

fn sharedSet(part: *Part, a: Allocator, key: []const u8, text: []const u8) !json.Value {
    if (key.len + text.len > given_limit) return userError(a, given_too_much);
    const value = try parseValue(a, text) orelse return userError(a, bad_json);
    if ((try json.stringifyAlloc(a, value)).len > shared_limit) return userError(a, shared_too_large);
    const w = part.plugins;
    var waiter: wp.Waiter = .{ .arena = a };
    const id = try w.askShared(a, &waiter);
    // The waiter is this task's: it leaves the table however this ends.
    defer w.forgetShared(id);
    w.send(.{ .@"plugin.shared.set" = .{ .key = key, .plugin = part.id, .request_id = id, .value = value } });
    if (!try waiter.wait(part.io(), shared_wait_ms)) return userError(a, no_shared_answer);
    if (waiter.@"error") |e| return userError(a, e);
    try part.keepShared(key, value);
    return okValue(a, .null);
}

/// hub.call: through the Gasho server, which passes it to the plugin's hub part.
fn hubCall(part: *Part, a: Allocator, method: []const u8, params_text: []const u8) !json.Value {
    if (method.len + params_text.len > given_limit) return userError(a, given_too_much);
    const params = try parseValue(a, params_text) orelse return userError(a, bad_json);
    const w = part.plugins;
    var waiter: wp.Waiter = .{ .arena = a };
    const id = try w.askHub(a, &waiter) orelse return userError(a, not_relayed);
    defer w.forgetHub(id);
    w.send(.{ .@"plugin.hub.call" = .{ .method = method, .params = params, .plugin = part.id, .request_id = id } });
    if (!try waiter.wait(part.io(), hub_wait_ms)) return userError(a, no_hub_answer);
    if (waiter.@"error") |e| return userError(a, e);
    return okValue(a, .{ .string = try json.stringifyAlloc(a, waiter.result orelse .null) });
}

// ---- dropped, log ----

/// The guest dropped a resource of the host's.
pub fn onDropped(ctx: *anyopaque, kind: []const u8, rep: u64) void {
    const part: *Part = @ptrCast(@alignCast(ctx));
    const io = part.io();
    const gpa = part.gpa();
    const res = &part.resources;
    const ends = std.mem.endsWith;
    if (ends(u8, kind, "#input-options")) {
        if (res.take(io, &res.inputs, rep)) |o| Resources.freeOwned(gpa, o);
    } else if (ends(u8, kind, "#launch-options")) {
        if (res.take(io, &res.launches, rep)) |o| Resources.freeOwned(gpa, o);
    } else if (ends(u8, kind, "#ask-options")) {
        if (res.take(io, &res.asks, rep)) |o| Resources.freeOwned(gpa, o);
    } else if (ends(u8, kind, "#asked")) {
        if (res.take(io, &res.asked, rep)) |x| x.drop();
    } else if (ends(u8, kind, "#attachment")) {
        if (res.take(io, &res.images, rep)) |x| x.release();
    } else if (ends(u8, kind, "#child")) {
        if (res.take(io, &res.children, rep)) |c| {
            // It stops when it still runs.
            if (!c.exited.isSet()) c.group.stop();
            c.release();
        }
    } else part.core.dropped(kind, rep);
}

pub fn onLog(ctx: *anyopaque, stream: []const u8, line: []const u8) void {
    const part: *Part = @ptrCast(@alignCast(ctx));
    log("plugin {s} ({s}): {s}", .{ part.id, stream, line });
}
