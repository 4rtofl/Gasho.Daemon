// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a host gives a part as resources of interfaces types and ui-types (wasm-host/src/core.rs), as the shim takes
//! them: {"rep":n,"$obj":{getter: value}}, whose getters the shim answers itself. Every getter is given (a null is an
//! absent option).

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");

pub const Error = Allocator.Error;

pub const Repo = struct { owner: []const u8, name: []const u8 };

/// A repository inside a session's folder.
pub const RepoOf = struct {
    path: []const u8,
    dir: []const u8,
    github: ?Repo = null,
    branch: ?[]const u8 = null,
};

pub const Session = struct {
    id: []const u8,
    machine: []const u8,
    agent: []const u8,
    cwd: []const u8,
    name: ?[]const u8 = null,
    managed: bool = false,
    profile: ?[]const u8 = null,
    status: []const u8 = "unknown",
    github: ?Repo = null,
    branch: ?[]const u8 = null,
    repos: []const RepoOf = &.{},
    title: ?[]const u8 = null,
    started_at: ?u64 = null,
    last_activity_at: ?u64 = null,
    pending_inputs: u32 = 0,
    background: u32 = 0,
    awaiting: ?[]const u8 = null,
    previous_ids: []const []const u8 = &.{},
    model: ?[]const u8 = null,
};

pub const Worktree = struct {
    machine: []const u8,
    path: []const u8,
    branch: ?[]const u8 = null,
    repo: ?[]const u8 = null,
    github: ?Repo = null,
    sessions: []const []const u8 = &.{},
};

pub const CallContext = struct {
    kind: []const u8,
    caller: []const u8,
    machine: ?[]const u8 = null,
    session: ?Session = null,
};

pub const AppInfo = struct {
    kind: []const u8 = "",
    revision: u32 = 0,
    narrow: bool = false,
    /// As JSON text.
    settings: []const u8 = "{}",
    utc_offset: i32 = 0,
    hidden: bool = false,
    kept: []const [2][]const u8 = &.{},
};

pub const Attachment = struct { name: []const u8, url: []const u8, media_type: ?[]const u8 = null };

pub const ViewContext = struct {
    slot: []const u8 = "",
    id: []const u8 = "",
    params: []const [2][]const u8 = &.{},
    session: ?Session = null,
    worktree: ?Worktree = null,
    selected_text: ?[]const u8 = null,
    reply_text: ?[]const u8 = null,
    text_before: ?[]const u8 = null,
    text_after: ?[]const u8 = null,
    file_path: ?[]const u8 = null,
    attachment: ?Attachment = null,
    drafts: []const []const u8 = &.{},
    app: AppInfo = .{},

    /// What tells two contexts apart, for view.update: as JSON text.
    pub fn key(v: ViewContext, arena: Allocator) Error![]const u8 {
        var settings: json.Value = json.parse(arena, v.app.settings) catch .{ .string = v.app.settings };
        // The order of an object's names is no change.
        sortNames(&settings);
        const attachment: json.Value = if (v.attachment) |a|
            try json.from(arena, .{ a.name, a.url, a.media_type })
        else
            .null;
        const out = try json.from(arena, .{
            .slot = v.slot,
            .id = v.id,
            .params = try named(arena, v.params),
            .session = if (v.session) |s| try json.from(arena, .{ s.machine, s.id }) else .null,
            .worktree = if (v.worktree) |w| try json.from(arena, .{ w.machine, w.path }) else .null,
            .selectedText = v.selected_text,
            .replyText = v.reply_text,
            .textBefore = v.text_before,
            .textAfter = v.text_after,
            .filePath = v.file_path,
            .attachment = attachment,
            .drafts = v.drafts,
            .app = .{
                .kind = v.app.kind,
                .revision = v.app.revision,
                .narrow = v.app.narrow,
                .settings = settings,
                .utcOffset = v.app.utc_offset,
                .hidden = v.app.hidden,
                .kept = try named(arena, v.app.kept),
            },
        });
        return json.stringifyAlloc(arena, out);
    }
};

fn sortNames(v: *json.Value) void {
    switch (v.*) {
        .object => |*o| {
            const Less = struct {
                names: []const []const u8,
                pub fn lessThan(c: @This(), a: usize, b: usize) bool {
                    return std.mem.lessThan(u8, c.names[a], c.names[b]);
                }
            };
            o.sort(Less{ .names = o.keys() });
            for (o.values()) |*x| sortNames(x);
        },
        .array => |a| for (a.items) |*x| sortNames(x),
        else => {},
    }
}

/// [(name, value)] as an object, its names in order.
fn named(arena: Allocator, list: []const [2][]const u8) Error!json.Value {
    const sorted = try arena.dupe([2][]const u8, list);
    std.mem.sort([2][]const u8, sorted, {}, struct {
        fn less(_: void, a: [2][]const u8, b: [2][]const u8) bool {
            return std.mem.lessThan(u8, a[0], b[0]);
        }
    }.less);
    var out = json.empty_object;
    for (sorted) |p| try json.put(arena, &out, p[0], .{ .string = p[1] });
    return out;
}

fn str(s: []const u8) json.Value {
    return .{ .string = s };
}

fn opt(s: ?[]const u8) json.Value {
    return if (s) |x| .{ .string = x } else .null;
}

fn optInt(n: ?u64) json.Value {
    return if (n) |x| .{ .uint = x } else .null;
}

pub fn strings(arena: Allocator, list: []const []const u8) Error!json.Value {
    var out: json.Array = .empty;
    try out.ensureTotalCapacity(arena, list.len);
    for (list) |s| out.appendAssumeCapacity(str(s));
    return .{ .array = out };
}

pub fn pairs(arena: Allocator, list: []const [2][]const u8) Error!json.Value {
    var out: json.Array = .empty;
    for (list) |p| try out.append(arena, try strings(arena, &.{ p[0], p[1] }));
    return .{ .array = out };
}

pub const Field = struct { []const u8, json.Value };

/// A resource of the host's with these getters.
pub fn resource(arena: Allocator, rep: u64, fields: []const Field) Error!json.Value {
    var o: json.Object = .empty;
    try o.ensureTotalCapacity(arena, fields.len);
    for (fields) |f| o.putAssumeCapacity(f[0], f[1]);
    var out = json.empty_object;
    try json.put(arena, &out, "rep", .{ .uint = rep });
    try json.put(arena, &out, "$obj", .{ .object = o });
    return out;
}

fn repo(arena: Allocator, r: ?Repo) Error!json.Value {
    const x = r orelse return .null;
    return json.from(arena, .{ .owner = x.owner, .name = x.name });
}

pub fn session(arena: Allocator, s: Session) Error!json.Value {
    var repos: json.Array = .empty;
    for (s.repos) |r| {
        try repos.append(arena, try json.from(arena, .{
            .path = r.path,
            .dir = r.dir,
            .github = try repo(arena, r.github),
            .branch = r.branch,
        }));
    }
    return resource(arena, 0, &.{
        .{ "id", str(s.id) },
        .{ "machine", str(s.machine) },
        .{ "agent", str(s.agent) },
        .{ "cwd", str(s.cwd) },
        .{ "name", opt(s.name) },
        .{ "managed", .{ .bool = s.managed } },
        .{ "profile", opt(s.profile) },
        .{ "status", str(s.status) },
        .{ "github", try repo(arena, s.github) },
        .{ "branch", opt(s.branch) },
        .{ "repos", .{ .array = repos } },
        .{ "title", opt(s.title) },
        .{ "started-at", optInt(s.started_at) },
        .{ "last-activity-at", optInt(s.last_activity_at) },
        .{ "pending-inputs", .{ .uint = s.pending_inputs } },
        .{ "background", .{ .uint = s.background } },
        .{ "awaiting", opt(s.awaiting) },
        .{ "previous-ids", try strings(arena, s.previous_ids) },
        .{ "model", opt(s.model) },
    });
}

pub fn worktree(arena: Allocator, w: Worktree) Error!json.Value {
    return resource(arena, 0, &.{
        .{ "machine", str(w.machine) },
        .{ "path", str(w.path) },
        .{ "branch", opt(w.branch) },
        .{ "repo", opt(w.repo) },
        .{ "github", try repo(arena, w.github) },
        .{ "sessions", try strings(arena, w.sessions) },
    });
}

pub fn optSession(arena: Allocator, s: ?Session) Error!json.Value {
    return if (s) |x| session(arena, x) else .null;
}

pub fn optWorktree(arena: Allocator, w: ?Worktree) Error!json.Value {
    return if (w) |x| worktree(arena, x) else .null;
}

pub fn callContext(arena: Allocator, c: CallContext) Error!json.Value {
    return resource(arena, 0, &.{
        .{ "kind", str(c.kind) },
        .{ "caller", str(c.caller) },
        .{ "machine", opt(c.machine) },
        .{ "session", try optSession(arena, c.session) },
    });
}

/// `kept_rep`: of what app-info.kept answers from (0: nothing is kept).
pub fn appInfo(arena: Allocator, a: AppInfo, kept_rep: u64) Error!json.Value {
    return resource(arena, kept_rep, &.{
        .{ "kind", str(a.kind) },
        .{ "revision", .{ .uint = a.revision } },
        .{ "narrow", .{ .bool = a.narrow } },
        .{ "settings", str(a.settings) },
        .{ "utc-offset", .{ .int = a.utc_offset } },
        .{ "visible", .{ .bool = !a.hidden } },
    });
}

pub fn viewContext(arena: Allocator, v: ViewContext, kept_rep: u64) Error!json.Value {
    const attachment: json.Value = if (v.attachment) |a|
        try json.from(arena, .{ .name = a.name, .url = a.url, .@"media-type" = a.media_type })
    else
        .null;
    return resource(arena, 0, &.{
        .{ "slot", str(v.slot) },
        .{ "id", str(v.id) },
        .{ "params", try pairs(arena, v.params) },
        .{ "session", try optSession(arena, v.session) },
        .{ "worktree", try optWorktree(arena, v.worktree) },
        .{ "selected-text", opt(v.selected_text) },
        .{ "reply-text", opt(v.reply_text) },
        .{ "text-before", opt(v.text_before) },
        .{ "text-after", opt(v.text_after) },
        .{ "file-path", opt(v.file_path) },
        .{ "attachment", attachment },
        .{ "app", try appInfo(arena, v.app, kept_rep) },
        .{ "drafts", try strings(arena, v.drafts) },
    });
}

test "a context tells what changed" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var v: ViewContext = .{ .slot = "page", .id = "x", .params = &.{ .{ "b", "2" }, .{ "a", "1" } } };
    const one = try v.key(a);
    v.params = &.{ .{ "a", "1" }, .{ "b", "2" } };
    try std.testing.expectEqualStrings(one, try v.key(a));
    v.app.narrow = true;
    try std.testing.expect(!std.mem.eql(u8, one, try v.key(a)));
}

pub fn copyDeep(a: Allocator, value: anytype) Allocator.Error!@TypeOf(value) {
    const T = @TypeOf(value);
    switch (@typeInfo(T)) {
        .@"struct" => |s| {
            var out: T = value;
            inline for (s.field_names) |name| @field(out, name) = try copyDeep(a, @field(value, name));
            return out;
        },
        .optional => return if (value) |v| try copyDeep(a, v) else null,
        .pointer => |p| {
            if (p.size != .slice) return value;
            if (p.child == u8) return a.dupe(u8, value);
            const out = try a.alloc(p.child, value.len);
            for (out, value) |*to, from| to.* = try copyDeep(a, from);
            return out;
        },
        .array => {
            var out: T = value;
            for (&out) |*x| x.* = try copyDeep(a, x.*);
            return out;
        },
        else => return value,
    }
}

pub fn copyContext(a: Allocator, c: ViewContext) Allocator.Error!ViewContext {
    return copyDeep(a, c);
}
