// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What codex-threads.json keeps and how it is read and written (in the same form as the TypeScript version), and the
//! parts of orchestration that only Codex's threads need (orchestration/access.rs's of_codex and codex_params,
//! orchestration/limits.rs's codex_spent).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const int = @import("../proto/int.zig");
const p = @import("../proto/protocol.zig");
const orchestration = @import("../system/orchestration.zig");
const chat = @import("../session/chat.zig");
const tokens = @import("tokens.zig");
const state = @import("sessions_thread.zig");

const Value = json.Value;
const oom = state.oom;

// ---- orchestration, of Codex's threads ------------------------------------------------------------------------------

/// How far a thread goes without asking the person, by its sandbox (`sandbox` of the answer to thread/start,
/// `sandboxPolicy` of its settings) and its `approvalPolicy`.
pub fn accessOfCodex(settings: Value) orchestration.Access {
    const sandbox = settings.get("sandbox") orelse settings.get("sandboxPolicy");
    var access: orchestration.Access = .read;
    if (sandbox) |s| {
        if (Value.asString(s.get("type"))) |t| {
            if (std.mem.eql(u8, t, "workspaceWrite")) access = .edit;
            if (std.mem.eql(u8, t, "dangerFullAccess")) access = .auto;
        }
    }
    // It asks about each command it does not know to be harmless.
    if (settings.get("approvalPolicy")) |policy| {
        if (policy == .string and std.mem.eql(u8, policy.string, "untrusted")) {
            if (@backingInt(access) > @backingInt(orchestration.Access.ask)) access = .ask;
        }
    }
    return access;
}

const SPENT = [_][]const u8{
    "usageLimitExceeded",
    "apiKeySpendLimitExceeded",
    "projectSpendLimitExceeded",
    "organizationSpendLimitExceeded",
};

/// Whether Codex ended `turn` (turn/completed's) at a limit of the plan, or at what the person or their organization
/// lets it spend.
pub fn codexSpent(turn: Value) bool {
    const err = turn.get("error") orelse return false;
    const info = Value.asString(err.get("codexErrorInfo")) orelse return false;
    for (SPENT) |s| if (std.mem.eql(u8, info, s)) return true;
    return false;
}

/// The parent of a path as Rust's Path::ancestors goes up; null at the top.
fn parentOf(path: []const u8) ?[]const u8 {
    var end = path.len;
    while (end > 1 and path[end - 1] == '/') end -= 1;
    if (end == 0 or (end == 1 and path[0] == '/')) return null;
    const slash = std.mem.findScalarLast(u8, path[0..end], '/') orelse return "";
    var cut = slash;
    while (cut > 0 and path[cut - 1] == '/') cut -= 1;
    return if (cut == 0) "/" else path[0..cut];
}

fn put(a: Allocator, o: *Value, key: []const u8, v: Value) void {
    json.put(a, o, key, v) catch oom();
}

/// `config` of the params of a thread, made when they have none.
fn configOf(a: Allocator, params: *Value) *Value {
    const config = params.object.get("config");
    if (config == null or config.? != .object) put(a, params, "config", json.empty_object);
    return params.object.getPtr("config").?;
}

/// Gives the params of thread/start, thread/resume or thread/fork the sandbox and approvals of a subtask. `cwd`: the
/// folder of the thread. `config`: the answer to config/read, which names the MCP servers a confined one goes without.
pub fn codexParams(a: Allocator, sub: orchestration.Subtask, cwd: []const u8, config: Value, params: *Value) void {
    const reads_only = sub.isolation == .read;
    const writes = !reads_only and @backingInt(sub.access) >= @backingInt(orchestration.Access.edit);
    put(a, params, "sandbox", .{ .string = if (writes) "workspace-write" else "read-only" });
    put(a, params, "approvalPolicy", .{ .string = if (reads_only) "never" else "on-request" });
    if (sub.elsewhere) {
        // Codex (0.180.0) saves a folder it is to write in as trusted, unless it is told of its trust. It looks at
        // each folder up to the top of the repository by itself. What is told here is not saved.
        var projects = json.empty_object;
        var at: ?[]const u8 = cwd;
        while (at) |folder| : (at = parentOf(folder)) {
            var trust = json.empty_object;
            put(a, &trust, "trust_level", .{ .string = "untrusted" });
            put(a, &projects, a.dupe(u8, folder) catch oom(), trust);
        }
        put(a, configOf(a, params), "projects", projects);
    }
    if (sub.access == .auto) return;
    // The person answers, not a model in their place.
    put(a, params, "approvalsReviewer", .{ .string = "user" });
    const set = configOf(a, params);
    put(a, set, "sandbox_workspace_write.network_access", .{ .bool = false });
    put(a, set, "sandbox_workspace_write.writable_roots", .{ .array = .empty });
    if (sub.foreign) {
        // Connectors, and what plugins bring: MCP servers too.
        put(a, set, "features.apps", .{ .bool = false });
        put(a, set, "features.plugins", .{ .bool = false });
        const servers = if (config.get("config")) |c| Value.asObject(c.get("mcp_servers")) else null;
        if (servers) |s| {
            for (s.keys()) |name| {
                const key = std.fmt.allocPrint(a, "mcp_servers.{s}.enabled", .{name}) catch oom();
                put(a, set, key, .{ .bool = false });
            }
        }
    }
}

// ---- codex-threads.json ---------------------------------------------------------------------------------------------

fn str(s: []const u8) Value {
    return .{ .string = s };
}

/// A saved input, in the order serde writes its fields.
pub fn inputToJson(a: Allocator, i: state.Input) Value {
    var o = json.empty_object;
    if (i.id) |x| put(a, &o, "id", str(x));
    put(a, &o, "text", str(i.text));
    if (i.images.len > 0) put(a, &o, "images", json.from(a, i.images) catch oom());
    if (i.model) |x| put(a, &o, "model", str(x));
    if (i.effort) |x| put(a, &o, "effort", str(x));
    if (i.typing_at) |x| put(a, &o, "typingAt", .{ .int = x });
    if (i.recheck) put(a, &o, "recheck", .{ .bool = true });
    if (i.shell) put(a, &o, "shell", .{ .bool = true });
    if (i.simplify) |x| put(a, &o, "simplify", .{ .bool = x });
    if (i.fast) |x| put(a, &o, "fast", .{ .bool = x });
    if (i.plan) |x| put(a, &o, "plan", .{ .bool = x });
    if (i.goal) put(a, &o, "goal", .{ .bool = true });
    if (i.orchestration) |x| put(a, &o, "orchestration", .{ .bool = x });
    return o;
}

const Bad = error{Invalid};

fn optStr(o: Value, key: []const u8) Bad!?[]const u8 {
    const v = o.get(key) orelse return null;
    return switch (v) {
        .null => null,
        .string => |s| s,
        else => error.Invalid,
    };
}

fn optBool(o: Value, key: []const u8) Bad!?bool {
    const v = o.get(key) orelse return null;
    return switch (v) {
        .null => null,
        .bool => |b| b,
        else => error.Invalid,
    };
}

/// A bool with `default`: absent is false, anything but a bool does not read.
fn defBool(o: Value, key: []const u8) Bad!bool {
    const v = o.get(key) orelse return false;
    return switch (v) {
        .bool => |b| b,
        else => error.Invalid,
    };
}

/// A saved input without some fields (an older version's) is read with them empty. In `a` (the strings point into
/// `v`).
pub fn inputFromJson(a: Allocator, v: Value) Bad!state.Input {
    if (v != .object) return error.Invalid;
    const text = v.get("text") orelse return error.Invalid;
    if (text != .string) return error.Invalid;
    var images: []const []const u8 = &.{};
    if (v.get("images")) |list| {
        if (list != .array) return error.Invalid;
        const out = a.alloc([]const u8, list.array.items.len) catch oom();
        for (list.array.items, out) |x, *o| o.* = if (x == .string) x.string else return error.Invalid;
        images = out;
    }
    var typing_at: ?i64 = null;
    if (v.get("typingAt")) |t| {
        if (t != .null) typing_at = int.fromJson(t) orelse return error.Invalid;
    }
    return .{
        .id = try optStr(v, "id"),
        .text = text.string,
        .images = images,
        .model = try optStr(v, "model"),
        .effort = try optStr(v, "effort"),
        .typing_at = typing_at,
        .recheck = try defBool(v, "recheck"),
        .shell = try defBool(v, "shell"),
        .simplify = try optBool(v, "simplify"),
        .fast = try optBool(v, "fast"),
        .plan = try optBool(v, "plan"),
        .goal = try defBool(v, "goal"),
        .orchestration = try optBool(v, "orchestration"),
    };
}

/// All or nothing, as a Vec does.
pub fn inputsFromJson(a: Allocator, v: Value) []const state.Input {
    if (v != .array) return &.{};
    const out = a.alloc(state.Input, v.array.items.len) catch oom();
    for (v.array.items, out) |x, *o| o.* = inputFromJson(a, x) catch return &.{};
    return out;
}

pub fn switchedToJson(a: Allocator, s: orchestration.Switched) Value {
    var o = json.empty_object;
    if (s.off) put(a, &o, "off", .{ .bool = true });
    if (s.tell) |t| put(a, &o, "tell", str(@tagName(t)));
    return o;
}

pub fn switchedFromJson(v: Value) orchestration.Switched {
    if (v != .object) return .{};
    var s: orchestration.Switched = .{};
    s.off = defBool(v, "off") catch return .{};
    const tell = optStr(v, "tell") catch return .{};
    if (tell) |t| s.tell = std.meta.stringToEnum(orchestration.Tell, t) orelse return .{};
    return s;
}

pub fn subtaskToJson(a: Allocator, s: orchestration.Subtask) Value {
    var o = json.empty_object;
    put(a, &o, "access", str(@tagName(s.access)));
    put(a, &o, "isolation", str(@tagName(s.isolation)));
    if (s.foreign) put(a, &o, "foreign", .{ .bool = true });
    if (s.elsewhere) put(a, &o, "elsewhere", .{ .bool = true });
    if (s.base) |b| put(a, &o, "base", str(b));
    if (s.commander) put(a, &o, "commander", .{ .bool = true });
    return o;
}

pub fn subtaskFromJson(v: Value) ?orchestration.Subtask {
    if (v != .object) return null;
    const access = Value.asString(v.get("access")) orelse return null;
    const isolation = Value.asString(v.get("isolation")) orelse return null;
    return .{
        .access = std.meta.stringToEnum(orchestration.Access, access) orelse return null,
        .isolation = std.meta.stringToEnum(orchestration.Isolation, isolation) orelse return null,
        .foreign = defBool(v, "foreign") catch return null,
        .elsewhere = defBool(v, "elsewhere") catch return null,
        .base = optStr(v, "base") catch return null,
        .commander = defBool(v, "commander") catch return null,
    };
}

/// Strings of a list; null unless all are.
pub fn stringsFromJson(a: Allocator, v: Value) ?[]const []const u8 {
    if (v != .array) return null;
    const out = a.alloc([]const u8, v.array.items.len) catch oom();
    for (v.array.items, out) |x, *o| o.* = if (x == .string) x.string else return null;
    return out;
}

/// One thread, as codex-threads.json keeps it. In `a` (some strings point into the thread: write it at once).
pub fn threadToJson(a: Allocator, t: *const state.Thread) Value {
    var o = json.empty_object;
    const yes: Value = .{ .bool = true };
    put(a, &o, "threadId", str(a.dupe(u8, t.id) catch oom()));
    put(a, &o, "cwd", str(a.dupe(u8, t.cwd) catch oom()));
    if (t.name) |n| if (n.len > 0) put(a, &o, "name", str(a.dupe(u8, n) catch oom()));
    put(a, &o, "launchedAt", .{ .int = t.launched_at });
    put(a, &o, "account", str(a.dupe(u8, t.account) catch oom()));
    if (t.launched_by) |parent| {
        var x = json.empty_object;
        put(a, &x, "cwd", str(a.dupe(u8, parent.cwd) catch oom()));
        put(a, &x, "sessionId", str(a.dupe(u8, parent.session_id) catch oom()));
        put(a, &o, "launchedBy", x);
    }
    if (t.auto_name) put(a, &o, "autoName", yes);
    if (t.tools.visuals) put(a, &o, "visuals", yes);
    if (t.tools.steps) put(a, &o, "steps", yes);
    if (t.tools.no_screen) put(a, &o, "noScreen", yes);
    if (t.tools.table) put(a, &o, "tables", yes);
    if (t.tools.g2rusl) put(a, &o, "g2rusl", yes);
    if (t.simplify == true) put(a, &o, "simplify", yes);
    if (t.fast == true) put(a, &o, "fast", yes);
    if (t.plan == true) put(a, &o, "plan", yes);
    if (t.tools.orchestration) put(a, &o, "orchestration", yes);
    if (!t.orchestration.isDefault()) put(a, &o, "switched", switchedToJson(a, t.orchestration));
    if (t.subtask) |s| {
        var copy = s;
        if (s.base) |b| copy.base = a.dupe(u8, b) catch oom();
        put(a, &o, "subtask", subtaskToJson(a, copy));
    }
    if (t.profile) |profile| put(a, &o, "profile", str(chat.wordOf(profile)));
    if (t.hibernated) |at| {
        var x = json.empty_object;
        put(a, &x, "at", .{ .int = at });
        put(a, &o, "hibernated", x);
    }
    if (t.active() or t.was_active) {
        put(a, &o, "turn", yes);
        if (t.told.count() > 0) {
            var list: json.Array = .empty;
            for (t.told.keys()) |k| list.append(a, str(a.dupe(u8, k) catch oom())) catch oom();
            put(a, &o, "told", .{ .array = list });
        }
    }
    if (t.queue.items.len > 0) {
        var list: json.Array = .empty;
        for (t.queue.items) |q| {
            const copy = @import("../base/clone.zig").clone(a, q.v) catch oom();
            list.append(a, inputToJson(a, copy)) catch oom();
        }
        put(a, &o, "inputs", .{ .array = list });
    }
    if (t.usage) |u| put(a, &o, "usage", u.toJson(a) catch oom());
    return o;
}
