// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The requests of the Gasho server and of the control socket, with the sessions stood in for.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const testing = std.testing;
const json = @import("../base/json.zig");
const hub = @import("../core/hub.zig");
const p = @import("../proto/protocol.zig");
const area = @import("area.zig");
const remove = @import("remove.zig");
const sessions_mod = @import("sessions.zig");
const t = @import("testing.zig");
const Service = area.Service;
const Sessions = sessions_mod.Sessions;
const Error = sessions_mod.Error;

/// One session of a stand-in: in `cwd`, started from Gasho or not.
const Session = struct { id: []const u8, cwd: []const u8, name: []const u8 = "", own: bool = false, alive: bool = true };

const Fake = struct {
    list: []Session = &.{},
    forgotten: usize = 0,

    fn of(ctx: *anyopaque) *Fake {
        return @ptrCast(@alignCast(ctx));
    }

    fn sessions(f: *Fake) Sessions {
        return .{
            .ctx = f,
            .folder_of = folderOf,
            .media_folder = folderOf,
            .attachment_dirs = attachmentDirs,
            .until_followed = untilFollowed,
            .sent_file = sentFile,
            .cwds = cwds,
            .refresh_wait = refreshWait,
            .in_use = inUse,
            .inside = inside,
            .end = end,
            .remove = removeOne,
            .starting_inside = startingInside,
            .names = names,
            .forget_name = forgetName,
        };
    }

    fn folderOf(ctx: *anyopaque, _: Allocator, id: []const u8) Error!?[]const u8 {
        for (of(ctx).list) |s| if (std.mem.eql(u8, s.id, id)) return s.cwd;
        return null;
    }

    fn attachmentDirs(_: *anyopaque, _: Allocator, _: []const u8) Error![]const []const u8 {
        return &.{};
    }

    fn untilFollowed(_: *anyopaque, _: []const u8) Error!void {}

    fn sentFile(_: *anyopaque, _: Allocator, _: []const u8, _: []const u8) Error!?bool {
        return null;
    }

    fn cwds(ctx: *anyopaque, arena: Allocator) Error![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (of(ctx).list) |s| try out.append(arena, s.cwd);
        return out.items;
    }

    fn refreshWait(_: *anyopaque) Error!void {}

    fn inUse(_: *anyopaque, _: Allocator, _: []const u8, _: i64) Error!?[]const u8 {
        return null;
    }

    fn inside(ctx: *anyopaque, arena: Allocator, top: []const u8) Error!sessions_mod.Inside {
        var own: std.ArrayList([]const u8) = .empty;
        var outside: std.ArrayList([]const u8) = .empty;
        for (of(ctx).list) |s| if (s.alive and std.mem.eql(u8, s.cwd, top)) {
            try (if (s.own) &own else &outside).append(arena, s.id);
        };
        return .{ .own = own.items, .outside = outside.items };
    }

    fn end(ctx: *anyopaque, arena: Allocator, ids: []const []const u8) Error!p.CommandResult {
        for (ids) |id| _ = try removeOne(ctx, arena, id);
        return .{ .ok = true, .ended = try arena.dupe([]const u8, ids) };
    }

    fn removeOne(ctx: *anyopaque, _: Allocator, id: []const u8) Error!p.CommandResult {
        for (of(ctx).list) |*s| if (std.mem.eql(u8, s.id, id)) {
            s.alive = false;
        };
        return .{ .ok = true };
    }

    fn startingInside(_: *anyopaque, _: []const u8) bool {
        return false;
    }

    fn names(ctx: *anyopaque, arena: Allocator) Error![]const sessions_mod.Named {
        var out: std.ArrayList(sessions_mod.Named) = .empty;
        for (of(ctx).list) |s| if (s.name.len != 0) try out.append(arena, .{ .id = s.id, .name = s.name });
        return out.items;
    }

    fn forgetName(ctx: *anyopaque, _: []const u8) void {
        of(ctx).forgotten += 1;
    }
};

const Setup = struct {
    env: *t.Env,
    hub: *hub.Hub,
    tasks: Io.Group = .init,
    slot: ?Sessions = null,
    service: *Service = undefined,

    fn changed(_: *anyopaque) void {}

    /// `s` must not move after this.
    fn init(s: *Setup, gh: []const u8) !void {
        s.service = try Service.create(testing.allocator, testing.io, s.hub, .{
            .gh = gh,
            .home = s.env.root,
            .state_dir = try s.env.path("state"),
            .tasks = &s.tasks,
            .sessions_slot = &s.slot,
            .changed = .{ .ctx = s, .call = changed },
        });
    }

    fn deinit(s: *Setup) void {
        s.tasks.cancel(testing.io);
        s.service.destroy();
        s.hub.deinit();
    }

    fn answer(s: *Setup, m: p.HubToDaemon) !p.DaemonToHub {
        return s.service.answer(s.env.arena.allocator(), m);
    }
};

test "a periodic read of the repositories is skipped while the last one runs" {
    var env = try t.Env.init("gasho-area-");
    defer env.deinit();
    var s: Setup = .{ .env = &env, .hub = try hub.Hub.init(testing.allocator, testing.io) };
    try s.init("gh");
    defer s.deinit();
    const io = testing.io;
    try s.service.registered_mutex.lock(io);
    var first = try io.concurrent(Service.refreshReposPeriodic, .{s.service});
    while (!s.service.periodic.load(.seq_cst)) try io.sleep(.fromMilliseconds(1), .awake);
    for (0..3) |_| try testing.expect(!try s.service.refreshReposPeriodic());
    s.service.registered_mutex.unlock(io);
    try testing.expect(try first.await(io));
    try testing.expect(!s.service.periodic.load(.seq_cst));
    try testing.expect(try s.service.refreshReposPeriodic());
}

test "github s issues and pull requests are read and said" {
    var env = try t.Env.init("gasho-area-");
    defer env.deinit();
    const gh = try env.fakeGh("gh",
        \\echo '{"data":{"r0":{"n7":{"__typename":"Issue","title":"t","url":"https://github.com/o/r/issues/7","issueState":"OPEN","createdAt":"2026-12-20T00:00:00Z","author":null,"labels":{"nodes":[]},"comments":{"totalCount":0},"subIssuesSummary":{"total":0,"completed":0}}}}}'
    );
    var s: Setup = .{ .env = &env, .hub = try hub.Hub.init(testing.allocator, testing.io) };
    try s.init(gh[0]);
    defer s.deinit();
    const a = env.arena.allocator();
    const reply = try s.answer(.{ .@"github.refs" = .{ .request_id = "g", .refs = &.{.{ .owner = "o", .repo = "r", .number = 7 }} } });
    const text = try p.stringify(a, reply);
    try t.expectContains(text, "\"requestId\":\"g\"");
    try t.expectContains(text, "\"ok\":true");
    try t.expectContains(text, "\"number\":7");
    try t.expectContains(text, "\"kind\":\"issue\"");
    try t.expectContains(text, "\"state\":\"open\"");
    try t.expectContains(text, "\"author\":null");
    const got = reply.@"command.result".result.github_refs.?[0].item.?;
    try testing.expectEqual(@as(p.Int, 0), got.sub_issues.?.total);
}

test "the files of a sessions folder are read written and said" {
    var env = try t.Env.init("gasho-area-");
    defer env.deinit();
    try env.dir("work");
    try env.file("work/a.txt", "hello");
    var list = [_]Session{.{ .id = "s1", .cwd = try env.path("work") }};
    var fake: Fake = .{ .list = &list };
    var s: Setup = .{ .env = &env, .hub = try hub.Hub.init(testing.allocator, testing.io) };
    try s.init("gh");
    defer s.deinit();
    s.slot = fake.sessions();
    const dir = (try s.answer(.{ .@"dir.get" = .{ .request_id = "r", .session_id = "s1", .path = "" } })).dir;
    try testing.expectEqual(@as(?[]const u8, null), dir.@"error");
    try testing.expectEqualStrings("a.txt", dir.dir.?.entries[0].name);
    const file = (try s.answer(.{ .@"file.get" = .{ .request_id = "r", .session_id = "s1", .path = "a.txt" } })).file;
    try testing.expectEqual(@as(?[]const u8, null), file.@"error");
    const none = (try s.answer(.{ .@"file.get" = .{ .request_id = "r", .session_id = "s2", .path = "a.txt" } })).file;
    try testing.expectEqualStrings("このセッションは見つかりません。", none.@"error".?);
    const written = (try s.answer(.{ .@"file.write" = .{ .request_id = "r", .session_id = "s1", .path = "b.txt", .content = "x", .create = true } })).@"command.result".result;
    try testing.expect(written.ok);
    try testing.expectEqualStrings("x", try env.read("work/b.txt"));
    const image = (try s.answer(.{ .@"media.get" = .{ .request_id = "r", .session_id = "s1", .path = try env.path("work/a.txt"), .offset = 0, .length = 3 } })).media;
    try testing.expectEqual(@as(?[]const u8, null), image.@"error");
    try env.file("outside.txt", "secret");
    const outside = (try s.answer(.{ .@"media.get" = .{ .request_id = "r", .session_id = "s1", .path = try env.path("outside.txt"), .offset = 0, .length = 3 } })).media;
    try t.expectContains(outside.@"error".?, "この会話で Claude が送ったファイルでも");
    try testing.expectEqual(@as(?bool, null), outside.not_found);
    const unknown = (try s.answer(.{ .@"media.get" = .{ .request_id = "r", .session_id = "s2", .path = try env.path("outside.txt"), .offset = 0, .length = 3 } })).media;
    try testing.expectEqualStrings("このセッションは見つかりません。", unknown.@"error".?);
    try testing.expectEqual(@as(?bool, true), unknown.not_found);
    const graph = (try s.answer(.{ .@"git.graph.get" = .{ .request_id = "r", .session_id = "s1" } })).@"git.graph";
    try testing.expectEqualStrings("このフォルダーは Git のリポジトリではありません。", graph.@"error".?);
    const unfound = (try s.answer(.{ .@"git.graph.get" = .{ .request_id = "r", .session_id = "s1", .repo = "no" } })).@"git.graph";
    try testing.expectEqualStrings("このリポジトリは見つかりません。", unfound.@"error".?);
}

test "a folder is made and a repository registered and taken off the list" {
    var env = try t.Env.init("gasho-area-");
    defer env.deinit();
    var s: Setup = .{ .env = &env, .hub = try hub.Hub.init(testing.allocator, testing.io) };
    try s.init("gh");
    defer s.deinit();
    const made = (try s.answer(.{ .@"folder.create" = .{ .request_id = "r", .parent = env.root, .name = "app" } })).@"command.result".result;
    try testing.expectEqualStrings(try env.path("app"), made.path.?);
    const plain = (try s.answer(.{ .@"repo.register" = .{ .request_id = "r", .path = made.path.? } })).@"command.result".result;
    try testing.expect(!plain.ok);
    _ = try env.git(made.path.?, &.{ "init", "-q" });
    const done = (try s.answer(.{ .@"repo.register" = .{ .request_id = "r", .path = made.path.? } })).@"command.result".result;
    try testing.expectEqualStrings(made.path.?, done.path.?);
    try testing.expectEqual(@as(usize, 1), s.service.registered_now.len);
    const off = (try s.answer(.{ .@"repo.unregister" = .{ .request_id = "r", .path = made.path.? } })).@"command.result".result;
    try testing.expect(off.ok);
    try testing.expectEqual(@as(usize, 0), s.service.registered_now.len);
}

test "the daemon ends the sessions in the worktree those outside gasho first then removes it and its branch" {
    var r = try t.Repo.init();
    defer r.deinit();
    var s: Setup = .{ .env = &r.env, .hub = try hub.Hub.init(testing.allocator, testing.io) };
    try s.init("gh");
    defer s.deinit();
    const a = r.env.arena.allocator();
    var list = [_]Session{
        .{ .id = "mine", .cwd = r.done, .name = "done-impl", .own = true },
        .{ .id = "orca", .cwd = r.done, .name = "orca-review" },
        .{ .id = "elsewhere", .cwd = r.wip, .own = true },
    };
    var fake: Fake = .{ .list = &list };
    s.slot = fake.sessions();
    // Changes are refused before anything ends.
    try r.env.file("repo-done/new.txt", "x");
    const refused = try remove.removeWorktree(s.service, a, r.done, null, false, &.{});
    try testing.expectEqual(@as(p.Int, 1), refused.changes.?.uncommitted);
    try testing.expect(list[0].alive and list[1].alive);
    try Io.Dir.cwd().deleteFile(testing.io, try r.env.path("repo-done/new.txt"));
    const other = try remove.removeWorktree(s.service, a, r.done, "main", false, &.{});
    try t.expectContains(other.@"error".?, "checkout しているブランチではありません");
    // Through the control socket: as from the screen, with the names of the sessions that ended.
    const got = try remove.controlRemoveWorktree(s.service, a, r.done, false);
    try testing.expectEqual(true, json.Value.asBool(got.get("ok")).?);
    const ended = json.Value.asArray(got.get("ended")).?;
    try testing.expectEqualStrings("orca", ended[0].string);
    try testing.expectEqualStrings("mine", ended[1].string);
    const named = json.Value.asArray(got.get("endedSessions")).?;
    try testing.expectEqualStrings("orca-review", json.Value.asString(named[0].get("name")).?);
    try testing.expectEqualStrings("done-impl", json.Value.asString(named[1].get("name")).?);
    try testing.expectEqualStrings("feat/done", json.Value.asString(got.get("branch")).?);
    try testing.expect(!try r.env.exists(r.done));
    try testing.expect(!list[0].alive and !list[1].alive and list[2].alive);
    // The branch stays, as from the screen; with `branch`, it goes too.
    try t.expectStrings(&.{ "feat/done", "feat/wip", "main" }, try r.branches());
    const wip = try remove.removeWorktree(s.service, a, r.wip, "feat/wip", false, &.{});
    try t.expectStrings(&.{"elsewhere"}, wip.ended.?);
    try t.expectStrings(&.{ "feat/done", "main" }, try r.branches());
    // Not connected to the Gasho server: the names of the worktrees are left to it.
    try testing.expectEqual(@as(usize, 0), fake.forgotten);
}
