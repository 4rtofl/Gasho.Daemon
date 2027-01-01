// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Logging in to an account that is listed already (accounts/again.rs, 4rtofl/Gasho.Epic#1446): no row is added. The
//! row added from Gasho gets the new login, under the id, the default and the settings it has; "home", the person's own
//! login, is left as it is, and the new login is not used.
//!
//! Whose login an account has is told by ids, never read from the files that hold the logins (docs/accounts.md):
//! - Claude Code: accountUuid and organizationUuid of the oauthAccount in its .claude.json.
//! - Codex: userId and workspaceRouting.chatgptAccountId of its app-server's account/read.
//! - Antigravity: the email address `agy login --status` tells.
//! They are kept in accounts.json when a login is saved. An account whose ids are not known is no other's.
//!
//! The new login was made in a folder of its own. Its file is moved over that of the row, unread. On macOS, Claude Code
//! keeps the login in the Keychain instead, in an item named after the text of CLAUDE_CONFIG_DIR: there, the new
//! login's folder is made a link to the row's, which is given to its sessions from then on (SavedAgent.names).

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const json = @import("../../base/json.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const clone = @import("../../base/clone.zig").clone;
const log = @import("../../base/log.zig").log;
const accounts = @import("../accounts.zig");
const Accounts = accounts.Accounts;
const Agent = accounts.Agent;
const Identity = accounts.Identity;
const Saved = accounts.Saved;
const Error = accounts.Error;
const HOME = accounts.HOME;
const StdioRpc = @import("stdio_rpc.zig").StdioRpc;

const NO_RENEWAL = "アカウントのログインを更新できませんでした。";

/// The ids that `values` hold; null when one is not there.
fn idsOf(a: Allocator, values: []const ?json.Value) Allocator.Error!?Identity {
    const out = try a.alloc([]const u8, values.len);
    for (values, out) |v, *o| {
        const s = json.Value.asString(v) orelse return null;
        if (s.len == 0) return null;
        o.* = try a.dupe(u8, s);
    }
    return out;
}

/// Gives the .claude.json `own` of a row the account that `new`, of a login of the same account, names, where it names
/// another or shows another plan. The rest of `own` stays.
fn takeAccount(a: Allocator, io: Io, new: []const u8, own: []const u8, why: *Why) Error!void {
    const theirs = try accounts.jsonObject(a, io, new, why) orelse return;
    const account = theirs.get("oauthAccount") orelse return;
    var all = try accounts.jsonObject(a, io, own, why) orelse json.empty_object;
    const had = all.get("oauthAccount");
    var same = true;
    for ([_][]const u8{ "accountUuid", "organizationUuid", "planDisplayName" }) |k| {
        const x = if (had) |h| h.get(k) else null;
        const y = account.get(k);
        if (x == null or y == null) {
            if (x != null or y != null) same = false;
        } else if (!std.mem.eql(u8, try json.stringifyAlloc(a, x.?), try json.stringifyAlloc(a, y.?))) same = false;
    }
    if (same) return;
    try json.put(a, &all, "oauthAccount", account);
    try accounts.writeJson(a, io, own, all, why);
}

/// Whose login the account `id` has now; null when that cannot be told.
pub fn identity(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Error!?Identity {
    var why: Why = .{};
    switch (agent) {
        .claude => {
            const own = accounts.jsonObject(a, me.io, try me.claudeJson(a, id), &why) catch |e| switch (e) {
                error.Failed => return null,
                else => return e,
            } orelse return null;
            const account = own.get("oauthAccount") orelse return null;
            return idsOf(a, &.{ account.get("accountUuid"), account.get("organizationUuid") });
        },
        .codex => {
            const env = try accounts.codexEnv(a, try me.env(a, agent, id));
            // The workspace is told to clients of the experimental API only.
            var caps = json.empty_object;
            try json.put(a, &caps, "experimentalApi", .{ .bool = true });
            const rpc = StdioRpc.spawnWith(me.gpa, me.io, a, me.o.codex_bin, env, caps, &why) catch |e| switch (e) {
                error.Failed => return null,
                else => return e,
            };
            defer rpc.close();
            const answer = rpc.request(a, "account/read", json.empty_object, accounts.COMMAND_TIMEOUT, &why) catch |e| switch (e) {
                error.Failed => return null,
                else => return e,
            };
            const workspace = if (answer.get("workspaceRouting")) |w| w.get("chatgptAccountId") else null;
            return idsOf(a, &.{ answer.get("userId"), workspace });
        },
        .antigravity => {
            const st = try me.readState(a, agent, id);
            const email = st.email orelse return null;
            const out = try a.alloc([]const u8, 1);
            out[0] = try std.ascii.allocLowerString(a, email);
            return out;
        },
    }
}

fn eql(x: ?Identity, y: Identity) bool {
    const i = x orelse return false;
    if (i.len != y.len) return false;
    for (i, y) |p, q| if (!std.mem.eql(u8, p, q)) return false;
    return true;
}

/// The account listed that has a login of `new`: one added from Gasho first (of several, saved by an older
/// gasho-daemon, one that is logged out, else the default), else "home" while it is logged in.
pub fn sameAccount(me: *Accounts, a: Allocator, agent: Agent, new: Identity) Error!?[]const u8 {
    var rows: std.ArrayList([]const u8) = .empty;
    var known: accounts.Map(Identity) = .empty;
    const default = try me.defaultId(a, agent);
    {
        me.mutex.lockUncancelable(me.io);
        defer me.mutex.unlock(me.io);
        const saved = me.saved.of(agent);
        for (saved.accounts) |id| if (!saved.api.contains(id)) try rows.append(a, try a.dupe(u8, id));
        for (saved.identities.keys(), saved.identities.values()) |k, v| try known.put(a, try a.dupe(u8, k), try clone(a, v));
    }
    var same: std.ArrayList([]const u8) = .empty;
    for (rows.items) |id| {
        const told = try identity(me, a, agent, id) orelse known.get(id);
        if (eql(told, new)) try same.append(a, id);
    }
    if (same.items.len > 1) {
        for (same.items) |id| if (!try me.loggedIn(a, agent, id)) return id;
        if (accounts.contains(same.items, default)) return default;
    }
    if (same.items.len > 0) return same.items[0];
    const home = eql(try identity(me, a, agent, HOME), new) and try me.loggedIn(a, agent, HOME);
    return if (home) HOME else null;
}

fn isFile(io: Io, path: []const u8) bool {
    const s = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return s.kind == .file;
}

/// Whether the login made in `dir` can be given to a row: it is in its file, or its CLI finds it by the folder's name.
pub fn canRenew(me: *Accounts, a: Allocator, agent: Agent, dir: []const u8) bool {
    if (agent == .claude) return true;
    const file = std.fs.path.join(a, &.{ dir, agent.loginFile() }) catch return false;
    return isFile(me.io, file);
}

/// Gives the account `id` the login of the same account made in `dir`, which is taken away (or made another name of the
/// account's folder). When it fails, the account keeps the login it had, or has the new one.
pub fn renew(me: *Accounts, a: Allocator, agent: Agent, id: []const u8, dir: []const u8, ids: Identity, why: *Why) Error!void {
    if (!me.has(agent, id)) return why.fail(a, accounts.NO_ACCOUNT, .{});
    const own = try me.dir(a, agent, id);
    const from = try std.fs.path.join(a, &.{ dir, agent.loginFile() });
    const to = try std.fs.path.join(a, &.{ own, agent.loginFile() });
    const in_file = isFile(me.io, from);
    if (in_file) {
        const moved = moved: {
            fs.makeDirs(me.io, std.fs.path.dirname(to) orelse own, 0o700) catch |e| break :moved e;
            fs.rename(me.io, from, to) catch |e| break :moved e;
            break :moved {};
        };
        moved catch |e| return renewalFailed(a, id, try why_mod.osError(a, e), why);
    }
    if (agent == .claude) {
        var inner: Why = .{};
        takeAccount(a, me.io, try std.fs.path.join(a, &.{ dir, ".claude.json" }), try std.fs.path.join(a, &.{ own, ".claude.json" }), &inner) catch |e| switch (e) {
            error.Failed => log("cannot copy the account of the login to {s} {s}", .{ id, inner.text }),
            else => return e,
        };
    }
    if (agent == .claude and (builtin.os.tag.isDarwin() or !in_file)) return nameFolder(me, a, id, dir, ids, why);
    Io.Dir.cwd().deleteTree(me.io, dir) catch |e| log("cannot remove {s} {s}", .{ dir, try why_mod.osError(a, e) });
    const known = known: {
        me.mutex.lockUncancelable(me.io);
        defer me.mutex.unlock(me.io);
        break :known eql(me.saved.of(agent).identities.get(id), ids);
    };
    if (!known) {
        const Ctx = struct {
            agent: Agent,
            id: []const u8,
            ids: Identity,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                try s.ofMut(c.agent).identities.put(na, try na.dupe(u8, c.id), try clone(na, c.ids));
            }
        };
        var inner: Why = .{};
        // It has its login all the same.
        me.save(Ctx{ .agent = agent, .id = id, .ids = ids }, Ctx.apply, &inner, a) catch |e| switch (e) {
            error.Failed => log("{s}", .{inner.text}),
            else => return e,
        };
    }
}

fn renewalFailed(a: Allocator, id: []const u8, text: []const u8, why: *Why) Error {
    log("cannot renew the login of {s} {s}", .{ id, text });
    return why.fail(a, "{s}", .{NO_RENEWAL});
}

/// Makes `dir`, the folder a login of Claude Code's account `id` was made in, a link to the account's folder, and the
/// name its sessions are given from now on.
fn nameFolder(me: *Accounts, a: Allocator, id: []const u8, dir: []const u8, ids: Identity, why: *Why) Error!void {
    const name = std.fs.path.basename(dir);
    const linked = linked: {
        Io.Dir.cwd().deleteTree(me.io, dir) catch |e| break :linked e;
        Io.Dir.cwd().symLink(me.io, id, dir, .{}) catch |e| break :linked e;
        break :linked {};
    };
    linked catch |e| return renewalFailed(a, id, try why_mod.osError(a, e), why);
    const Ctx = struct {
        id: []const u8,
        name: []const u8,
        ids: Identity,
        fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
            const had = s.claude.names.get(c.id) orelse &.{};
            const list = try na.alloc([]const u8, had.len + 1);
            @memcpy(list[0..had.len], had);
            list[had.len] = try na.dupe(u8, c.name);
            const key = try na.dupe(u8, c.id);
            try s.claude.names.put(na, key, list);
            try s.claude.identities.put(na, key, try clone(na, c.ids));
        }
    };
    var inner: Why = .{};
    me.save(Ctx{ .id = id, .name = name, .ids = ids }, Ctx.apply, &inner, a) catch |e| switch (e) {
        error.Failed => {
            // The account goes by the name it had, as accounts.json still says.
            {
                me.mutex.lockUncancelable(me.io);
                defer me.mutex.unlock(me.io);
                if (me.saved.claude.names.getPtr(id)) |list| {
                    var keep: std.ArrayList([]const u8) = .empty;
                    for (list.*) |n| if (!std.mem.eql(u8, n, name)) try keep.append(me.saved_arena.allocator(), n);
                    list.* = keep.items;
                    if (keep.items.len == 0) _ = me.saved.claude.names.swapRemove(id);
                }
            }
            fs.removeQuietly(me.io, dir);
            return renewalFailed(a, id, inner.text, why);
        },
        else => return e,
    };
}

/// The names the folder of the account `id` is or was given to its sessions by, the one given now last.
pub fn folderNames(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Allocator.Error![]const []const u8 {
    me.mutex.lockUncancelable(me.io);
    defer me.mutex.unlock(me.io);
    const others = me.saved.of(agent).names.get(id) orelse &.{};
    const out = try a.alloc([]const u8, others.len + 1);
    out[0] = try a.dupe(u8, id);
    for (others, out[1..]) |n, *o| o.* = try a.dupe(u8, n);
    return out;
}

/// Makes the links that give Claude Code's accounts' folders their other names, where they are gone.
pub fn linkNames(me: *Accounts, a: Allocator) Allocator.Error!void {
    for (me.saved.claude.names.keys(), me.saved.claude.names.values()) |id, names| {
        for (names) |name| {
            const link = try me.dir(a, .claude, name);
            _ = Io.Dir.cwd().statFile(me.io, link, .{ .follow_symlinks = false }) catch {
                Io.Dir.cwd().symLink(me.io, id, link, .{}) catch |e| log("cannot link {s} to {s} {s}", .{ link, id, try why_mod.osError(a, e) });
            };
        }
    }
}
