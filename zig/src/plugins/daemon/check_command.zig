// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon wasm-check <component.wasm> [count]` (wasm_plugins.rs's check_main): runs a component as a daemon
//! part, in a folder of its own that is removed after, calls its method "echo" and draws its view "ok", and says what
//! it answered and how much memory it took (the most this process had, before and after `count` parts, 1 when absent).
//! For CI and a Mac with System Integrity Protection on.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;
const osError = @import("../../base/why.zig").osError;
const protocol = @import("../../proto/protocol.zig");
const repo_github = @import("../../repo/github.zig");
const api = @import("../wasm/api.zig");
const values = @import("../wasm/values.zig");
const wp = @import("wasm_plugins.zig");
const imports = @import("imports.zig");
const ask_mod = @import("ask.zig");
const attachments_mod = @import("attachments.zig");
const assets_mod = @import("assets.zig");
const NO_SESSION = @import("../../system/orchestration.zig").no_session;

const usage = "gasho-daemon wasm-check <component.wasm> [count]";

/// A host with nothing in it.
const host_vtable: wp.PartHost.VTable = .{
    .sessions = sessions,
    .activity = activity,
    .worktrees = worktrees,
    .folders = folders,
    .program = program,
    .command = command,
    .launch = launch,
    .remove_unused = removeUnused,
    .messages = messages,
    .can_ask_copy = canAskCopy,
    .ask_copy = askCopy,
};

fn sessions(_: *anyopaque, _: Allocator) anyerror![]const values.Session {
    return &.{};
}
fn activity(_: *anyopaque, _: Allocator, _: []const u8) anyerror!wp.Activity {
    return .{};
}
fn worktrees(_: *anyopaque, _: Allocator) anyerror![]const values.Worktree {
    return &.{};
}
fn folders(_: *anyopaque, _: Allocator) anyerror![]const []const u8 {
    return &.{};
}
fn program(_: *anyopaque, arena: Allocator, name: []const u8) anyerror![]const u8 {
    return arena.dupe(u8, name);
}
fn refusal(arena: Allocator) !json.Value {
    return protocol.toJson(arena, protocol.CommandResult{ .ok = false, .@"error" = "wasm-check" });
}
fn command(_: *anyopaque, arena: Allocator, _: json.Value) anyerror!json.Value {
    return refusal(arena);
}
fn launch(_: *anyopaque, arena: Allocator, _: imports.LaunchOptions) anyerror!json.Value {
    return refusal(arena);
}
fn removeUnused(_: *anyopaque, arena: Allocator, _: imports.RemoveUnused) anyerror!imports.RemoveOutcome {
    return .{ .result = try refusal(arena) };
}
fn messages(_: *anyopaque, _: Allocator, _: []const u8, _: usize) anyerror!imports.MessagesOutcome {
    return .{ .fail = NO_SESSION };
}
fn canAskCopy(_: *anyopaque, _: Allocator, _: []const u8) anyerror!?[]const u8 {
    return NO_SESSION;
}
fn askCopy(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8, _: imports.AskOptions, _: *const ask_mod.Stop) anyerror!imports.AskOutcome {
    return .{ .user = NO_SESSION };
}

/// The component's bytes, whatever is asked for.
const Bytes = struct {
    data: []const u8,

    fn get(ctx: *anyopaque, arena: Allocator, _: []const u8, _: []const u8, _: *[]const u8) anyerror![]const u8 {
        const b: *Bytes = @ptrCast(@alignCast(ctx));
        return arena.dupe(u8, b.data);
    }
};

fn drop(_: *anyopaque, _: protocol.DaemonToHub) void {}
fn unchanged(_: *anyopaque) void {}
fn keepAssets(_: *anyopaque, _: []const []const u8) void {}

/// The most memory this process has had, in bytes.
fn maxRss() u64 {
    const usage_of = std.posix.getrusage(std.posix.rusage.SELF);
    const rss: u64 = @intCast(@max(0, usage_of.maxrss));
    // Bytes on macOS, KiB on Linux.
    return if (builtin.os.tag.isDarwin()) rss else rss * 1024;
}

/// What it says, to print; why not, in `why`.
pub fn run(gpa: Allocator, io: Io, arena: Allocator, args: []const []const u8, why: *Why) ![]const u8 {
    if (args.len == 0) return why.fail(arena, "{s}", .{usage});
    const file = args[0];
    const count: usize = if (args.len > 1)
        std.fmt.parseInt(usize, args[1], 10) catch return why.fail(arena, "count は数です。", .{})
    else
        1;
    const bytes = Io.Dir.cwd().readFileAlloc(io, file, arena, .unlimited) catch |e| {
        return why.fail(arena, "{s}: {s}", .{ file, try osError(arena, e) });
    };
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    const sha = try arena.dupe(u8, &std.fmt.bytesToHex(digest, .lower));
    const dir = try std.fmt.allocPrint(arena, "{s}/gasho-wasm-check-{d}", .{ util.tmpDir(), std.c.getpid() });

    const before = maxRss();
    var out = result: {
        defer Io.Dir.cwd().deleteTree(io, dir) catch {};
        break :result try parts(gpa, io, arena, dir, bytes, sha, @max(count, 1), why);
    };
    const after = maxRss();
    try json.put(arena, &out, "parts", .{ .uint = @max(count, 1) });
    try json.put(arena, &out, "maxRssBefore", .{ .uint = before });
    try json.put(arena, &out, "maxRssAfter", .{ .uint = after });
    return json.stringifyAlloc(arena, out);
}

fn parts(gpa: Allocator, io: Io, arena: Allocator, dir: []const u8, bytes: []const u8, sha: []const u8, count: usize, why: *Why) !json.Value {
    var gh_runner: repo_github.GhRunner = .{ .bin = "gh" };
    var github = repo_github.Proxy.init(gpa, io, gh_runner.runner(), repo_github.system_clock);
    defer github.deinit();
    // Nothing is fetched: the component reaches no attachment from "echo" or its view "ok".
    var web: attachments_mod.Http = .{ .ca = null, .user_agent = "gasho-daemon" };
    var attachments: attachments_mod.Attachments = .init(gpa, io, attachments_mod.proxyTokens(&github), web.web());
    defer attachments.deinit();
    var assets: assets_mod.Assets = .init(gpa, io, try std.fs.path.join(arena, &.{ dir, "images" }), assets_mod.MAX_BYTES);
    defer assets.deinit();
    var fetch: Bytes = .{ .data = bytes };
    var nothing: u8 = 0;

    const plugins = try wp.WasmPlugins.create(gpa, io, .{
        .cache_dir = try std.fs.path.join(arena, &.{ dir, "cache" }),
        .data_dir = try std.fs.path.join(arena, &.{ dir, "data" }),
        .machine_id = "wasm-check",
        .machine_name = "wasm-check",
        .send_ctx = &nothing,
        .send = drop,
        .fetch = .{ .ctx = &fetch, .get = Bytes.get },
        .host = .{ .ctx = &nothing, .vtable = &host_vtable },
        .changed_ctx = &nothing,
        .changed = unchanged,
        .services = .{
            .github = &github,
            .attachments = &attachments,
            .assets = &assets,
            .home = util.homeDir(),
            .ctx = &nothing,
            .assets_only = keepAssets,
        },
    });
    defer plugins.destroy();

    const entries = try arena.alloc(protocol.DaemonPluginEntry, count);
    for (entries, 0..) |*e, n| e.* = .{
        .hash = "0000000000000000",
        .id = try std.fmt.allocPrint(arena, "check-{d}", .{n}),
        .run = true,
        .settings = .empty,
        .shared = .empty,
        .wasm = .{
            .api = api.version,
            .components = try arena.dupe(protocol.PluginComponent, &.{.{ .part = .daemon, .sha256 = sha, .size = 0 }}),
        },
    };
    try plugins.update(entries);

    const started = Io.Clock.awake.now(io);
    while (true) {
        const all = try plugins.status(arena);
        for (all) |s| if (s.state == .failed) return why.fail(arena, "{s}", .{s.@"error" orelse ""});
        const running = for (all) |s| {
            if (s.state != .running) break false;
        } else true;
        if (running) break;
        if (started.untilNow(io, .awake).toSeconds() > 120) return why.fail(arena, "component が動き出しませんでした。", .{});
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    const ran = started.untilNow(io, .awake).toMilliseconds();

    var check: json.Object = .empty;
    try check.put(arena, "check", .{ .bool = true });
    const echo = switch (try plugins.request(arena, "check", "check-0", null, "echo", .{ .object = check }, 30_000, false, "app")) {
        .ok => |v| v orelse json.Value{ .null = {} },
        .fail => |f| return why.fail(arena, "{s}", .{f.@"error"}),
    };
    const drawn = try plugins.draw(arena, try plugins.askedView("check-0", "check"), .{
        .slot = "session-panel",
        .id = "ok",
        .app = .{ .kind = "check", .revision = 2, .settings = "{}" },
    });
    const view = switch (drawn) {
        .ok => |d| d.tree,
        .fail => |e| return why.fail(arena, "{s}", .{e}),
    };

    var out: json.Object = .empty;
    try out.put(arena, "echo", echo);
    try out.put(arena, "tree", view);
    try out.put(arena, "startedInMs", .{ .uint = @intCast(ran) });
    return .{ .object = out };
}
