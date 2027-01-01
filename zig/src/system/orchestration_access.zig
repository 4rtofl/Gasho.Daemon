// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! How far a subtask may go without asking the person (orchestration/access.rs; 4rtofl/Gasho.Daemon#500): never further
//! than the session that gives it. The orchestration tools are called without asking, so a session with a read-only
//! sandbox, or one that asks before each change, must not write or run through a subtask what it could not itself. Each
//! agent has modes of its own: they are put on one scale here (Access), and a subtask's session is started, and started
//! again, with its agent's nearest mode that goes no further.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const osError = @import("../base/why.zig").osError;
const p = @import("../proto/protocol.zig");
const own = @import("orchestration.zig");

const AgentKind = p.AgentKind;
const Access = own.Access;
const Subtask = own.Subtask;

/// Of a session of Claude Code, by its permission mode (screen::mode_shown).
pub fn ofClaude(mode: ?[]const u8) Access {
    const m = mode orelse return .read;
    // The manual mode is "default" where Claude Code notes it itself.
    if (is(m, &.{ "manual", "default", "dontAsk" })) return .ask;
    if (is(m, &.{"acceptEdits"})) return .edit;
    if (is(m, &.{ "auto", "bypassPermissions" })) return .auto;
    return .read;
}

/// Of a session of Claude Code, by the mode it noted last in its `transcript`: in lines of their own and with each
/// message of the person's (2.1.337 to 2.1.354).
pub fn notedByClaude(arena: Allocator, transcript: []const u8) Allocator.Error!?Access {
    var rest = transcript;
    while (rest.len > 0) {
        var line = rest;
        if (std.mem.endsWith(u8, line, "\n")) line = line[0 .. line.len - 1];
        const at = std.mem.findScalarLast(u8, line, '\n');
        if (at) |i| line = line[i + 1 ..];
        rest = if (at) |i| rest[0 .. i + 1] else "";
        if (std.mem.find(u8, line, "\"permissionMode\"") == null) continue;
        const v = json.parse(arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const mode = util.strOf(v.get("permissionMode")) orelse continue;
        return ofClaude(mode);
    }
    return null;
}

/// Of a thread of Codex's app-server, by its sandbox (`sandbox` of the answer to thread/start, `sandboxPolicy` of its
/// settings) and its `approvalPolicy`.
pub fn ofCodex(settings: json.Value) Access {
    const sandbox = settings.get("sandbox") orelse settings.get("sandboxPolicy");
    const kind = if (sandbox) |s| util.strOf(s.get("type")) else null;
    var access: Access = .read;
    if (kind) |k| {
        if (std.mem.eql(u8, k, "workspaceWrite")) access = .edit;
        if (std.mem.eql(u8, k, "dangerFullAccess")) access = .auto;
    }
    // It asks about each command it does not know to be harmless.
    const policy = util.strOf(settings.get("approvalPolicy")) orelse return access;
    if (std.mem.eql(u8, policy, "untrusted") and @backingInt(access) > @backingInt(Access.ask)) return .ask;
    return access;
}

/// Of a session over ACP (Antigravity, Codex over codex-acp), by its mode (configOptions' category "mode").
pub fn ofAcp(mode: ?[]const u8) Access {
    const m = mode orelse return .read;
    if (is(m, &.{"default"})) return .ask;
    if (is(m, &.{ "accept-edits", "agent" })) return .edit;
    if (is(m, &.{ "auto", "agent-full-access" })) return .auto;
    return .read;
}

fn is(s: []const u8, any: []const []const u8) bool {
    for (any) |a| if (std.mem.eql(u8, s, a)) return true;
    return false;
}

/// Whether a session over ACP in `mode` asks about each change and each command: a subtask may be left in it.
pub fn asksAboutEach(mode: []const u8) bool {
    return is(mode, &.{ "default", "plan", "read-only" });
}

/// Gives the params of thread/start, thread/resume or thread/fork its sandbox and approvals. `cwd`: the folder of the
/// thread. `config`: the answer to config/read, which names the MCP servers a confined one goes without (Codex runs
/// them outside its sandbox). `params` is an object.
pub fn codexParams(s: Subtask, arena: Allocator, cwd: []const u8, config: json.Value, params: *json.Value) Allocator.Error!void {
    const reads_only = s.isolation == .read;
    const writes = !reads_only and @backingInt(s.access) >= @backingInt(Access.edit);
    try json.put(arena, params, "sandbox", .{ .string = if (writes) "workspace-write" else "read-only" });
    try json.put(arena, params, "approvalPolicy", .{ .string = if (reads_only) "never" else "on-request" });
    if (s.elsewhere) {
        // Codex (0.180.0) saves a folder it is to write in as trusted, unless it is told of its trust, and then goes by
        // the config, the hooks and the rules there. It looks at each folder up to the top of the repository by itself.
        // What is told here is not saved.
        var projects: json.Value = json.empty_object;
        var folder: ?[]const u8 = cwd;
        while (folder) |f| : (folder = parentOf(f)) {
            var trust: json.Value = json.empty_object;
            try json.put(arena, &trust, "trust_level", .{ .string = "untrusted" });
            try json.put(arena, &projects, f, trust);
        }
        try set(arena, params, "projects", projects);
    }
    if (s.access == .auto) return;
    // The person answers, not a model in their place.
    try json.put(arena, params, "approvalsReviewer", .{ .string = "user" });
    try set(arena, params, "sandbox_workspace_write.network_access", .{ .bool = false });
    try set(arena, params, "sandbox_workspace_write.writable_roots", .{ .array = .empty });
    if (s.foreign) {
        // Connectors, and what plugins bring: MCP servers too.
        try set(arena, params, "features.apps", .{ .bool = false });
        try set(arena, params, "features.plugins", .{ .bool = false });
        const servers = blk: {
            const c = config.get("config") orelse break :blk null;
            const m = c.get("mcp_servers") orelse break :blk null;
            break :blk if (m == .object) m.object else null;
        };
        if (servers) |map| for (map.keys()) |name| {
            try set(arena, params, try std.fmt.allocPrint(arena, "mcp_servers.{s}.enabled", .{name}), .{ .bool = false });
        };
    }
}

/// Sets `key` of `config` of the params of a thread, made when they have none.
fn set(arena: Allocator, params: *json.Value, key: []const u8, value: json.Value) Allocator.Error!void {
    var config = params.get("config") orelse json.empty_object;
    if (config != .object) config = json.empty_object;
    try json.put(arena, &config, key, value);
    try json.put(arena, params, "config", config);
}

/// As Rust's Path::ancestors: the folder above an absolute `f`.
fn parentOf(f: []const u8) ?[]const u8 {
    return std.fs.path.dirname(f);
}

/// The mode its session over ACP is put in (Antigravity, Qwen Code, Codex over codex-acp). None of them has one that
/// refuses each change and still works on: a subtask that is to change nothing asks about each.
pub fn acpMode(s: Subtask, agent: AgentKind) []const u8 {
    const access: Access = if (s.isolation == .read) .ask else s.access;
    if (agent == .codex) return if (access == .edit or access == .auto) "agent" else "read-only";
    return switch (access) {
        .edit => if (agent == .qwen) "auto-edit" else "accept-edits",
        .auto => "auto",
        else => "default",
    };
}

/// What the folders from `folder` up to `top` (its repository's) have `agent` allow or run. null for Claude Code, which
/// `--restricted` keeps from it.
pub fn setInFolder(arena: Allocator, io: Io, agent: AgentKind, home: []const u8, folder: []const u8, top: []const u8) Allocator.Error!?[]const u8 {
    const names: []const []const u8 = switch (agent) {
        .codex => &.{ ".codex/config.toml", ".codex/hooks.json", ".codex/rules" },
        .antigravity => &.{ ".agents/hooks.json", ".agents/mcp_config.json" },
        .qwen => &.{".qwen/settings.json"},
        else => &.{},
    };
    const real_home = real(arena, io, home);
    var at: ?[]const u8 = folder;
    while (at) |dir| : (at = parentOf(dir)) {
        if (!startsWith(dir, top)) break;
        for (names) |name| {
            const path = try std.fs.path.join(arena, &.{ dir, name });
            if (!fs.exists(io, path)) continue;
            // In the person's home folder, the agent's own is no folder's: alreadyAllowed looks at it.
            if (parentOf(path)) |parent| if (same(real(arena, io, parent), real_home)) continue;
            return try std.fmt.allocPrint(arena, "このフォルダーに {s} の設定があるため（{s}）", .{ nameOf(agent), path });
        }
    }
    return null;
}

fn real(arena: Allocator, io: Io, path: []const u8) ?[]const u8 {
    return fs.canonicalize(arena, io, path) catch null;
}

/// As `Option` compares in Rust: two that cannot be told are the same.
fn same(a: ?[]const u8, b: ?[]const u8) bool {
    if (a) |x| return if (b) |y| std.mem.eql(u8, x, y) else false;
    return b == null;
}

/// As Path::starts_with: by whole components.
fn startsWith(path: []const u8, top: []const u8) bool {
    var t = top;
    while (t.len > 1 and t[t.len - 1] == '/') t = t[0 .. t.len - 1];
    if (!std.mem.startsWith(u8, path, t)) return false;
    return path.len == t.len or path[t.len] == '/' or std.mem.eql(u8, t, "/") or t.len == 0;
}

/// What would let a confined subtask of `agent` go further than the session that gives it, whatever its mode: what the
/// person has allowed the agent for good, in the settings in `home`, and what the folder has it allow or run
/// (setInFolder). null for Claude Code, which `--restricted` keeps from both.
pub fn alreadyAllowed(arena: Allocator, io: Io, agent: AgentKind, home: []const u8, folder: []const u8, top: []const u8) Allocator.Error!?[]const u8 {
    const of_person: ?[]const u8 = switch (agent) {
        .codex => try allowedRules(arena, io, home),
        .antigravity => try allowedIn(arena, io, try std.fs.path.join(arena, &.{ home, "settings.json" }), antigravityAllows),
        .qwen => try allowedIn(arena, io, try std.fs.path.join(arena, &.{ home, "settings.json" }), qwenAllows),
        else => null,
    };
    return of_person orelse try setInFolder(arena, io, agent, home, folder, top);
}

fn allowedRules(arena: Allocator, io: Io, home: []const u8) Allocator.Error!?[]const u8 {
    const rules = try std.fs.path.join(arena, &.{ home, "rules" });
    var dir = Io.Dir.cwd().openDir(io, rules, .{ .iterate = true }) catch return null;
    defer dir.close(io);
    var it = dir.iterate();
    while (it.next(io) catch null) |entry| {
        const file = try std.fs.path.join(arena, &.{ rules, entry.name });
        const text = fs.readText(arena, io, file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => continue,
        };
        var lines = std.mem.splitScalar(u8, text, '\n');
        while (lines.next()) |line| {
            const l = std.mem.trim(u8, line, " \t\r\n\x0b\x0c");
            if (l.len > 0 and l[0] != '#') return try std.fmt.allocPrint(arena, "「今後も許可」したコマンドがあるため（{s}）", .{rules});
        }
    }
    return null;
}

fn antigravityAllows(s: json.Value) bool {
    const asks = asks: {
        const v = util.strOf(s.get("toolPermission")) orelse break :asks true;
        break :asks is(v, &.{ "", "request-review", "strict" });
    };
    const outside = if (s.get("allowNonWorkspaceAccess")) |v| v == .bool and v.bool else false;
    return !asks or lists(s, "permissions", "allow") or outside;
}

fn qwenAllows(s: json.Value) bool {
    const trusted = trusted: {
        const m = s.get("mcpServers") orelse break :trusted false;
        if (m != .object) break :trusted false;
        for (m.object.values()) |v| {
            const t = v.get("trust") orelse continue;
            if (t == .bool and t.bool) break :trusted true;
        }
        break :trusted false;
    };
    return trusted or lists(s, "permissions", "allow") or lists(s, "tools", "allowed");
}

/// The agent as the person knows it.
pub fn nameOf(agent: AgentKind) []const u8 {
    return switch (agent) {
        .codex => "Codex",
        .antigravity => "Antigravity",
        .qwen => "Qwen Code",
        else => "Claude Code",
    };
}

/// Whether `s` has a list with something in it at `outer`.`inner`.
fn lists(s: json.Value, outer: []const u8, inner: []const u8) bool {
    const o = s.get(outer) orelse return false;
    const v = o.get(inner) orelse return false;
    return v == .array and v.array.items.len > 0;
}

/// Why the settings in `file` allow something for good, if they do (`allows`). Those that cannot be read may.
fn allowedIn(arena: Allocator, io: Io, file: []const u8, allows: *const fn (json.Value) bool) Allocator.Error!?[]const u8 {
    const text = fs.readFile(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.FileNotFound => return null,
        else => return try std.fmt.allocPrint(arena, "設定を読めないため（{s}：{s}）", .{ file, try osError(arena, e) }),
    };
    var diag: json.Diagnostic = .{};
    const s = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return try std.fmt.allocPrint(arena, "設定を読めないため（{s}：{f}）", .{ file, diag }),
    };
    if (!allows(s)) return null;
    return try std.fmt.allocPrint(arena, "確認なしで使えるようにした道具があるため（{s}）", .{file});
}
