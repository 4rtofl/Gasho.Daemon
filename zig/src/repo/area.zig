// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! git・GitHub・ファイル。手本の Rust: git*.rs, github*.rs, files.rs, media.rs, folders.rs, repos.rs, worktrees.rs、
//! daemon.rs・daemon/reads.rs・asleep.rs・launch.rs のこれらに関わる所。
//!
//! core はこのファイルだけを呼ぶ。この作業のセッションは、このフォルダーの中だけを書く（ARCHITECTURE.md）。
//!
//! What needs the sessions goes through `State.sessions` (sessions.zig), which session.init sets before repo.init.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const logmod = @import("../base/log.zig");
const task = @import("../base/task.zig");
const util = @import("../base/util.zig");
const control = @import("../core/control.zig");
const Daemon = @import("../core/daemon.zig").Daemon;
const hub = @import("../core/hub.zig");
const protocol = @import("../proto/protocol.zig");
const common = @import("common.zig");
const files = @import("files.zig");
const folders = @import("folders.zig");
const gitmod = @import("git.zig");
const git_graph = @import("git_graph.zig");
const github = @import("github.zig");
const github_refs = @import("github_refs.zig");
const media = @import("media.zig");
const remove = @import("remove.zig");
const repos = @import("repos.zig");
const sessions_mod = @import("sessions.zig");
const Sessions = sessions_mod.Sessions;
const log = logmod.log;
const p = protocol;

pub const github_cache: Io.Duration = .fromSeconds(5 * 60);
pub const repos_cache: Io.Duration = .fromSeconds(60);
const folders_refresh: Io.Duration = .fromSeconds(5 * 60);
const registered_refresh: Io.Duration = .fromSeconds(10);

const no_session = "このセッションは見つかりません。";
const not_shown = "この会話で Claude が送ったファイルでも、添付したファイルでも、セッションのフォルダーの中のファイルでもありません。";

/// This area's state, a field of Daemon.
pub const State = struct {
    /// Set by session.init.
    sessions: ?Sessions = null,
    /// Made by init.
    service: ?*Service = null,
};

/// What a folder had when it was last asked, kept a while.
fn Cache(comptime T: type) type {
    return struct {
        const Entry = struct { arena: std.heap.ArenaAllocator, at: Io.Timestamp, value: T };
        entries: std.StringHashMapUnmanaged(Entry) = .empty,

        const Self = @This();

        fn deinit(c: *Self, gpa: Allocator) void {
            var it = c.entries.iterator();
            while (it.next()) |e| {
                e.value_ptr.arena.deinit();
                gpa.free(e.key_ptr.*);
            }
            c.entries.deinit(gpa);
        }

        /// A copy in `arena` of what was put under `key` less than `max` ago.
        fn get(c: *Self, arena: Allocator, io: Io, key: []const u8, max: Io.Duration) Allocator.Error!?T {
            const e = c.entries.getPtr(key) orelse return null;
            if (e.at.durationTo(Io.Clock.awake.now(io)).nanoseconds >= max.nanoseconds) return null;
            return try common.dupe(arena, e.value);
        }

        fn put(c: *Self, gpa: Allocator, io: Io, key: []const u8, value: T) Allocator.Error!void {
            var arena: std.heap.ArenaAllocator = .init(gpa);
            errdefer arena.deinit();
            const copy = try common.dupe(arena.allocator(), value);
            try c.entries.ensureUnusedCapacity(gpa, 1);
            const got = c.entries.getOrPutAssumeCapacity(key);
            if (got.found_existing) {
                got.value_ptr.arena.deinit();
            } else {
                got.key_ptr.* = gpa.dupe(u8, key) catch |e| {
                    c.entries.removeByPtr(got.key_ptr);
                    return e;
                };
            }
            got.value_ptr.* = .{ .arena = arena, .at = Io.Clock.awake.now(io), .value = copy };
        }

        fn remove(c: *Self, gpa: Allocator, key: []const u8) void {
            var kv = c.entries.fetchRemove(key) orelse return;
            kv.value.arena.deinit();
            gpa.free(kv.key);
        }
    };
}

/// What the daemon keeps of this area: the folders sessions start in, the repositories, and what was read of GitHub.
pub const Service = struct {
    gpa: Allocator,
    io: Io,
    hub: *hub.Hub,
    /// Where `gh` is.
    gh: []const u8,
    home: []const u8,
    /// The tasks of the daemon (set by start).
    tasks: *Io.Group,
    /// Where session.init keeps the sessions' side.
    sessions_slot: *const ?Sessions,
    /// Told when what `contribute` gives changed.
    changed: struct { ctx: *anyopaque, call: *const fn (*anyopaque) void },

    /// For what follows, up to the registered repositories. Held only to read or change it.
    mutex: Io.Mutex = .init,
    folders_arena: std.heap.ArenaAllocator,
    folder_list: []const []const u8 = &.{},
    folder_repos_arena: std.heap.ArenaAllocator,
    folder_repos: []const p.FolderRepo = &.{},
    registered_arena: std.heap.ArenaAllocator,
    registered_now: []const p.RegisteredRepo = &.{},
    repos_sent: []const u8 = "",
    github_of: Cache(?p.GitHubRepo) = .{},
    repos_of: Cache(?[]const p.SessionRepo) = .{},

    /// Held while git reads them.
    registered_mutex: Io.Mutex = .init,
    registered: repos.Registered,

    gh_runner: github.GhRunner,
    github: github.Proxy,
    refs: github_refs.Reader,

    folder_repos_read: std.atomic.Value(u64) = .init(0),
    repos_read: std.atomic.Value(u64) = .init(0),
    /// A periodic read of the registered repositories is running (the next one is skipped until it ends).
    periodic: std.atomic.Value(bool) = .init(false),

    pub const Options = struct {
        gh: []const u8,
        home: []const u8,
        state_dir: []const u8,
        tasks: *Io.Group,
        sessions_slot: *const ?Sessions,
        changed: @FieldType(Service, "changed"),
    };

    pub fn create(gpa: Allocator, io: Io, h: *hub.Hub, o: Options) !*Service {
        const s = try gpa.create(Service);
        errdefer gpa.destroy(s);
        const file = try std.fs.path.join(gpa, &.{ o.state_dir, "repos.json" });
        defer gpa.free(file);
        var registered = try repos.Registered.init(gpa, io, file);
        errdefer registered.deinit();
        s.* = .{
            .gpa = gpa,
            .io = io,
            .hub = h,
            .gh = o.gh,
            .home = o.home,
            .tasks = o.tasks,
            .sessions_slot = o.sessions_slot,
            .changed = o.changed,
            .folders_arena = .init(gpa),
            .folder_repos_arena = .init(gpa),
            .registered_arena = .init(gpa),
            .registered = registered,
            .gh_runner = .{ .bin = o.gh },
            .github = undefined,
            .refs = github_refs.Reader.init(gpa, io, github.system_clock),
        };
        s.github = github.Proxy.init(gpa, io, s.gh_runner.runner(), github.system_clock);
        return s;
    }

    pub fn destroy(s: *Service) void {
        const gpa = s.gpa;
        s.github.deinit();
        s.refs.deinit();
        s.registered.deinit();
        s.github_of.deinit(gpa);
        s.repos_of.deinit(gpa);
        s.folders_arena.deinit();
        s.folder_repos_arena.deinit();
        s.gpa.free(s.repos_sent);
        s.registered_arena.deinit();
        gpa.destroy(s);
    }

    pub fn sessions(s: *Service) ?Sessions {
        return s.sessions_slot.*;
    }

    fn lock(s: *Service) void {
        s.mutex.lockUncancelable(s.io);
    }

    fn unlock(s: *Service) void {
        s.mutex.unlock(s.io);
    }

    // ---- the folders and the registered repositories ------------------------------------------------------------

    /// The folders sessions can start in, looked for again.
    pub fn refreshFolders(s: *Service) Io.Cancelable!void {
        s.refreshFoldersOr() catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => log("a task failed: {t}", .{e}),
        };
    }

    fn refreshFoldersOr(s: *Service) !void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var cwds: []const []const u8 = &.{};
        if (s.sessions()) |x| {
            cwds = try x.cwds(x.ctx, a);
        } else log("the folders of the sessions are not among those a session can start in", .{});
        const found = try repos.launchableFolders(a, s.io, s.home, cwds);
        // Not waited for (git runs in every folder), and read again also when the folders are the same: their
        // repositories gain and lose worktrees.
        s.startFolderRepos(found);
        var next: std.heap.ArenaAllocator = .init(s.gpa);
        errdefer next.deinit();
        const copy = try common.dupe(next.allocator(), found);
        {
            s.lock();
            defer s.unlock();
            if (sameStrings(s.folder_list, copy)) {
                next.deinit();
                return;
            }
            s.folders_arena.deinit();
            s.folders_arena = next;
            s.folder_list = copy;
        }
        s.changed.call(s.changed.ctx);
    }

    fn startFolderRepos(s: *Service, found: []const []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        const copy = common.dupe(arena.allocator(), found) catch return arena.deinit();
        s.tasks.concurrent(s.io, folderReposTask, .{ s, arena, copy }) catch arena.deinit();
    }

    fn folderReposTask(s: *Service, arena_in: std.heap.ArenaAllocator, found: []const []const u8) Io.Cancelable!void {
        var arena = arena_in;
        defer arena.deinit();
        s.refreshFolderRepos(found) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => log("a task failed: {t}", .{e}),
        };
    }

    pub fn refreshFolderRepos(s: *Service, found: []const []const u8) !void {
        const read = s.folder_repos_read.fetchAdd(1, .seq_cst) + 1;
        var next: std.heap.ArenaAllocator = .init(s.gpa);
        errdefer next.deinit();
        const got = try repos.foldersRepos(next.allocator(), s.io, found);
        {
            s.lock();
            defer s.unlock();
            var scratch: std.heap.ArenaAllocator = .init(s.gpa);
            defer scratch.deinit();
            const a = scratch.allocator();
            if (read != s.folder_repos_read.load(.seq_cst) or std.mem.eql(u8, try p.stringify(a, got), try p.stringify(a, s.folder_repos))) {
                next.deinit();
                return;
            }
            s.folder_repos_arena.deinit();
            s.folder_repos_arena = next;
            s.folder_repos = got;
        }
        s.changed.call(s.changed.ctx);
    }

    pub fn refreshFoldersSoon(s: *Service) void {
        s.tasks.concurrent(s.io, refreshFolders, .{s}) catch {};
    }

    /// The repositories inside `dir` are read again when next asked for (a worktree there was removed).
    pub fn forgetFolder(s: *Service, dir: []const u8) void {
        s.lock();
        defer s.unlock();
        s.repos_of.remove(s.gpa, dir);
    }

    /// Reads the registered repositories again, each with git (after repo.register, repo.unregister and the removal of
    /// a worktree).
    pub fn refreshRepos(s: *Service) sessions_mod.Error!void {
        try s.readRepos(true);
    }

    /// The read every ten seconds: git only for the repositories whose files changed (repos.zig), and none while the
    /// last one has not ended. False: it was skipped.
    pub fn refreshReposPeriodic(s: *Service) sessions_mod.Error!bool {
        if (s.periodic.swap(true, .seq_cst)) return false;
        defer s.periodic.store(false, .seq_cst);
        try s.readRepos(false);
        return true;
    }

    fn periodicTask(s: *Service) Io.Cancelable!void {
        _ = s.refreshReposPeriodic() catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => log("a task failed: {t}", .{e}),
        };
    }

    fn readRepos(s: *Service, fresh: bool) sessions_mod.Error!void {
        const read = s.repos_read.fetchAdd(1, .seq_cst) + 1;
        var next: std.heap.ArenaAllocator = .init(s.gpa);
        errdefer next.deinit();
        const got = blk: {
            try s.registered_mutex.lock(s.io);
            defer s.registered_mutex.unlock(s.io);
            break :blk try s.registered.read(next.allocator(), fresh);
        };
        {
            s.lock();
            defer s.unlock();
            if (read != s.repos_read.load(.seq_cst)) {
                next.deinit();
                return;
            }
            s.registered_arena.deinit();
            s.registered_arena = next;
            s.registered_now = got;
        }
        s.emitRepos();
    }

    pub fn emitRepos(s: *Service) void {
        s.lock();
        defer s.unlock();
        var scratch: std.heap.ArenaAllocator = .init(s.gpa);
        defer scratch.deinit();
        const text = p.stringify(scratch.allocator(), s.registered_now) catch return;
        if (std.mem.eql(u8, text, s.repos_sent) or !s.hub.connected()) return;
        // Kept beside what it is of; a copy that cannot be made is sent again next time.
        s.gpa.free(s.repos_sent);
        s.repos_sent = s.gpa.dupe(u8, text) catch "";
        // Sent under the lock: hub.send writes the JSON at once, so that a later list goes after this one.
        s.hub.send(.{ .repos = .{ .repos = s.registered_now } });
    }

    fn readRegistered(s: *Service) Io.Cancelable!void {
        {
            try s.registered_mutex.lock(s.io);
            defer s.registered_mutex.unlock(s.io);
            s.registered.load() catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => log("a task failed: {t}", .{e}),
            };
        }
        s.refreshRepos() catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => log("a task failed: {t}", .{e}),
        };
    }

    // ---- what is read of a session's repository ------------------------------------------------------------------

    /// The GitHub repository of the folder `cwd`, found again after a while.
    pub fn githubOf(s: *Service, arena: Allocator, cwd: []const u8) sessions_mod.Error!?p.GitHubRepo {
        {
            s.lock();
            defer s.unlock();
            if (try s.github_of.get(arena, s.io, cwd, github_cache)) |hit| return hit;
        }
        const found = try gitmod.githubRepoOf(arena, s.io, cwd, &.{});
        s.lock();
        defer s.unlock();
        try s.github_of.put(s.gpa, s.io, cwd, found);
        return found;
    }

    /// The repositories inside the folder `cwd`, found again after a while.
    pub fn reposOf(s: *Service, arena: Allocator, cwd: []const u8) sessions_mod.Error!?[]const p.SessionRepo {
        {
            s.lock();
            defer s.unlock();
            if (try s.repos_of.get(arena, s.io, cwd, repos_cache)) |hit| return hit;
        }
        const found = try gitmod.nestedRepos(arena, s.io, cwd);
        s.lock();
        defer s.unlock();
        try s.repos_of.put(s.gpa, s.io, cwd, found);
        return found;
    }

    // ---- the Gasho server's requests ------------------------------------------------------------------------------

    fn need(s: *Service, comptime what: []const u8) Sessions {
        // session/area.zig sets them before repo.init, so what the daemon runs has them.
        return s.sessions() orelse @panic("the sessions are not set, for " ++ what);
    }

    const Graph = struct { graph: ?p.GitGraph = null, @"error": ?[]const u8 = null };

    /// Branches and history of the repository the session works in.
    fn gitGraph(s: *Service, arena: Allocator, session_id: []const u8, repo: ?[]const u8) sessions_mod.Error!Graph {
        const x = s.need("git.graph.get");
        const cwd = try x.folder_of(x.ctx, arena, session_id) orelse return .{ .@"error" = no_session };
        // Its own folder, or `repo` inside it: only a repository found inside the folder, never a path the browser
        // made up.
        var dir = cwd;
        if (repo) |wanted| {
            const inside: []const p.SessionRepo = try s.reposOf(arena, cwd) orelse &.{};
            const found = for (inside) |r| {
                if (std.mem.eql(u8, r.path, wanted)) break r.path;
            } else return .{ .@"error" = "このリポジトリは見つかりません。" };
            dir = try std.fs.path.join(arena, &.{ cwd, found });
        }
        var failure: util.RunError = .{};
        var graph = git_graph.readGitGraph(arena, s.io, dir, &failure) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => {
                const text = failure.message;
                if (std.ascii.findIgnoreCase(text, "not a git repository") != null) return .{ .@"error" = "このフォルダーは Git のリポジトリではありません。" };
                var lines = std.mem.splitScalar(u8, text, '\n');
                return .{ .@"error" = try std.fmt.allocPrint(arena, "Git の情報を読めませんでした：{s}", .{lines.first()}) };
            },
        };
        graph.github = try s.githubOf(arena, dir);
        return .{ .graph = graph };
    }

    const Media = struct { media: ?p.MediaPart = null, @"error": ?[]const u8 = null, not_found: ?bool = null };

    /// The part of the file that media.get asks for, or why it is not read. Only one in the session's folder, whose
    /// files the screen reads by file.get too, one the user attached to it, in its attachment folders, or one that its
    /// conversation sent, wherever it is (Claude sends screenshots from its scratchpad, outside the session's folder).
    fn mediaGet(s: *Service, arena: Allocator, session_id: []const u8, path: []const u8, offset: i64, length: i64) sessions_mod.Error!Media {
        var failed: media.Failed = undefined;
        const file = s.mediaFile(arena, session_id, path, &failed) catch |e| switch (e) {
            error.Failed => return .{ .@"error" = failed.text, .not_found = if (failed.not_found) true else null },
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        // `file` is where a link leads, which can have any name.
        const part = media.readPartAs(arena, s.io, file, media.mimeOf(path), offset, length, &failed) catch |e| switch (e) {
            error.Failed => return .{ .@"error" = failed.text, .not_found = if (failed.not_found) true else null },
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        return .{ .media = part };
    }

    fn mediaFile(s: *Service, arena: Allocator, session_id: []const u8, path: []const u8, failed: *media.Failed) media.Error![]const u8 {
        const x = s.need("media.get");
        // First what is known without a wait: the Gasho server asks for a file part by part.
        if (try s.inFolders(arena, x, session_id, path, failed)) |file| return file;
        // What the conversation sent is known once it is followed.
        try x.until_followed(x.ctx, session_id);
        if (try s.inFolders(arena, x, session_id, path, failed)) |file| return file;
        const sent = try x.sent_file(x.ctx, arena, session_id, path);
        if (sent == true) return path;
        const known = sent != null or try x.media_folder(x.ctx, arena, session_id) != null;
        failed.* = .{ .text = if (known) not_shown else no_session, .not_found = !known };
        return error.Failed;
    }

    /// Of the attachment folders and the folder of the session, as far as they are known now.
    fn inFolders(s: *Service, arena: Allocator, x: Sessions, session_id: []const u8, path: []const u8, failed: *media.Failed) media.Error!?[]const u8 {
        var dirs: std.ArrayList([]const u8) = .empty;
        try dirs.appendSlice(arena, try x.attachment_dirs(x.ctx, arena, session_id));
        if (try x.media_folder(x.ctx, arena, session_id)) |d| try dirs.append(arena, d);
        return media.fileIn(arena, s.io, dirs.items, path, failed);
    }

    fn fileWrite(s: *Service, arena: Allocator, session_id: []const u8, path: []const u8, content: []const u8, base_hash: ?[]const u8, create_new: bool) sessions_mod.Error!p.CommandResult {
        const x = s.need("file.write");
        const root = try x.folder_of(x.ctx, arena, session_id) orelse return failed_(no_session);
        var why: files.Problem = undefined;
        const written = files.writeFileAt(arena, s.io, root, path, content, base_hash, create_new, &why) catch |e| switch (e) {
            error.Failed => return .{ .ok = false, .conflict = if (why.conflict) true else null, .@"error" = why.text },
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        log("{s} {s} ({d} bytes)", .{ if (create_new) "made" else "wrote", try std.fs.path.join(arena, &.{ root, path }), written.size });
        return .{ .ok = true, .written = written };
    }

    fn githubRefs(s: *Service, arena: Allocator, refs: []const p.GitHubRefKey) sessions_mod.Error!p.CommandResult {
        var why: github_refs.Failed = undefined;
        const read = s.refs.read(arena, s.gh, refs, &why) catch |e| switch (e) {
            error.Failed => {
                log("could not read GitHub's issues and pull requests: {s}", .{why.message});
                return .{ .ok = false, .github_error = why.kind, .@"error" = why.message };
            },
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
        };
        return .{ .ok = true, .github_refs = read };
    }

    /// What answers the request `m`, in `arena`.
    pub fn answer(s: *Service, arena: Allocator, m: p.HubToDaemon) sessions_mod.Error!p.DaemonToHub {
        switch (m) {
            .@"git.graph.get" => |g| {
                const got = try s.gitGraph(arena, g.session_id, g.repo);
                return .{ .@"git.graph" = .{ .request_id = g.request_id, .session_id = g.session_id, .repo = g.repo, .graph = got.graph, .@"error" = got.@"error" } };
            },
            .@"dir.get" => |g| {
                const x = s.need("dir.get");
                var dir: ?p.DirListing = null;
                var said: ?[]const u8 = null;
                if (try x.folder_of(x.ctx, arena, g.session_id)) |root| {
                    var why: files.Problem = undefined;
                    dir = files.listDir(arena, s.io, root, g.path, &why) catch |e| switch (e) {
                        error.Failed => blk: {
                            said = why.text;
                            break :blk null;
                        },
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Canceled => return error.Canceled,
                    };
                } else said = no_session;
                return .{ .dir = .{ .request_id = g.request_id, .session_id = g.session_id, .path = g.path, .dir = dir, .@"error" = said } };
            },
            .@"file.get" => |g| {
                const x = s.need("file.get");
                var file: ?p.FileContent = null;
                var said: ?[]const u8 = null;
                if (try x.folder_of(x.ctx, arena, g.session_id)) |root| {
                    var why: files.Problem = undefined;
                    file = files.readFileAt(arena, s.io, root, g.path, g.encoding, &why) catch |e| switch (e) {
                        error.Failed => blk: {
                            said = why.text;
                            break :blk null;
                        },
                        error.OutOfMemory => return error.OutOfMemory,
                        error.Canceled => return error.Canceled,
                    };
                } else said = no_session;
                return .{ .file = .{ .request_id = g.request_id, .session_id = g.session_id, .path = g.path, .file = file, .@"error" = said } };
            },
            .@"media.get" => |g| {
                const got = try s.mediaGet(arena, g.session_id, g.path, g.offset, g.length);
                return .{ .media = .{ .request_id = g.request_id, .media = got.media, .@"error" = got.@"error", .not_found = got.not_found } };
            },
            .@"github.refs" => |g| return result(g.request_id, try s.githubRefs(arena, g.refs)),
            .@"file.write" => |g| return result(g.request_id, try s.fileWrite(arena, g.session_id, g.path, g.content, g.base_hash, g.create == true)),
            .@"folder.create" => |g| {
                var why: []const u8 = "";
                const path = folders.createFolder(arena, s.io, g.parent, g.name, &why) catch |e| switch (e) {
                    error.Failed => return result(g.request_id, failed_(why)),
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                };
                log("made the folder {s}", .{path});
                return result(g.request_id, .{ .ok = true, .path = path });
            },
            .@"repo.clone" => |g| {
                log("cloning {s} into {s}", .{ g.repo, g.parent });
                var why: []const u8 = "";
                const path = folders.cloneRepo(arena, s.io, s.gh, g.parent, g.repo, g.name, folders.clone_timeout_ms, &why) catch |e| switch (e) {
                    error.Failed => {
                        log("could not clone {s}: {s}", .{ g.repo, why });
                        return result(g.request_id, failed_(why));
                    },
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                };
                log("cloned {s} into {s}", .{ g.repo, path });
                return result(g.request_id, .{ .ok = true, .path = path });
            },
            .@"repo.cloneable" => |g| {
                var why: []const u8 = "";
                const list = folders.cloneableRepos(arena, s.io, s.gh, folders.cloneable_timeout_ms, &why) catch |e| switch (e) {
                    error.Failed => {
                        log("could not list the repositories gh can clone: {s}", .{why});
                        return result(g.request_id, failed_(why));
                    },
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                };
                return result(g.request_id, .{ .ok = true, .cloneable = list });
            },
            .@"repo.register" => |g| {
                var why: []const u8 = "";
                const dir = try util.resolve(arena, g.path);
                const registered = blk: {
                    try s.registered_mutex.lock(s.io);
                    defer s.registered_mutex.unlock(s.io);
                    break :blk s.registered.register(arena, dir, &why);
                };
                const path = registered catch |e| switch (e) {
                    error.Failed => return result(g.request_id, failed_(why)),
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Canceled => return error.Canceled,
                };
                try s.refreshRepos();
                return result(g.request_id, .{ .ok = true, .path = path });
            },
            .@"repo.unregister" => |g| {
                {
                    try s.registered_mutex.lock(s.io);
                    defer s.registered_mutex.unlock(s.io);
                    s.registered.unregister(g.path);
                }
                try s.refreshRepos();
                return result(g.request_id, .{ .ok = true });
            },
            .@"worktree.remove" => |g| {
                const r = try remove.removeWorktree(s, arena, g.path, g.branch, g.force == true, g.pushed orelse &.{});
                return result(g.request_id, r);
            },
            else => unreachable,
        }
    }

    fn answerTask(s: *Service, in: *hub.Incoming) Io.Cancelable!void {
        defer in.deinit();
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const reply = s.answer(arena.allocator(), in.msg) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return log("a task failed: {t}", .{e}),
        };
        s.hub.send(reply);
    }
};

fn result(request_id: []const u8, r: p.CommandResult) p.DaemonToHub {
    return .{ .@"command.result" = .{ .request_id = request_id, .result = r } };
}

fn failed_(why: []const u8) p.CommandResult {
    return .{ .ok = false, .@"error" = why };
}

fn sameStrings(a: []const []const u8, b: []const []const u8) bool {
    if (a.len != b.len) return false;
    for (a, b) |x, y| if (!std.mem.eql(u8, x, y)) return false;
    return true;
}

fn capabilitiesChanged(ctx: *anyopaque) void {
    const d: *Daemon = @ptrCast(@alignCast(ctx));
    d.emitCapabilities();
    @import("../plugins/area.zig").foldersChanged(d);
}

pub fn init(d: *Daemon) !void {
    d.repo.service = try Service.create(d.gpa, d.io, d.hub, .{
        .gh = d.cfg.gh_bin,
        .home = util.homeDir(),
        .state_dir = d.cfg.state_dir,
        .tasks = &d.tasks,
        .sessions_slot = &d.repo.sessions,
        .changed = .{ .ctx = d, .call = capabilitiesChanged },
    });
}

/// Reads the folders and the registered repositories before the Hub connects, so that the first capabilities and
/// `repos` have them (as daemon.rs does), and starts its background tasks (into d.tasks).
pub fn start(d: *Daemon) !void {
    const s = d.repo.service.?;
    try s.refreshFolders();
    try task.every(d.io, &d.tasks, folders_refresh, Service.refreshFolders, .{s});
    try s.readRegistered();
    try task.every(d.io, &d.tasks, registered_refresh, Service.periodicTask, .{s});
}

/// Ends what it runs (daemon.rs's exit).
pub fn stop(d: *Daemon) void {
    _ = d;
}

pub fn deinit(d: *Daemon) void {
    if (d.repo.service) |s| s.destroy();
    d.repo.service = null;
}

/// Adds what this area can do to `capabilities` before they are sent (daemon.rs's emit_capabilities). What it points
/// to is in `arena`. Only what has been ported is claimed.
pub fn contribute(d: *Daemon, arena: Allocator, c: *@FieldType(protocol.DaemonToHub, "capabilities")) !void {
    const s = d.repo.service orelse return;
    c.can_read_git_hub_refs = true;
    c.can_read_file_encodings = true;
    c.can_list_cloneable = true;
    // It ends the sessions in the worktree.
    if (d.repo.sessions != null) c.can_remove_worktree = true;
    s.lock();
    defer s.unlock();
    c.folders = try common.dupe(arena, s.folder_list);
    c.folder_repos = try common.dupe(arena, s.folder_repos);
}

/// After `welcome`: what this area tells the Gasho server again (daemon.rs's on_ready).
pub fn onReady(d: *Daemon) void {
    const s = d.repo.service orelse return;
    {
        s.lock();
        defer s.unlock();
        s.gpa.free(s.repos_sent);
        s.repos_sent = "";
    }
    s.emitRepos();
}

/// A message of the Gasho server's. True: it is taken, and `in` is this area's to `deinit` (at once, or when the
/// task it starts ends). False: not this area's.
pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"git.graph.get",
        .@"dir.get",
        .@"file.get",
        .@"media.get",
        .@"github.refs",
        .@"file.write",
        .@"folder.create",
        .@"repo.clone",
        .@"repo.register",
        .@"repo.unregister",
        .@"repo.cloneable",
        .@"worktree.remove",
        => {},
        else => return false,
    }
    const s = d.repo.service.?;
    d.tasks.concurrent(d.io, Service.answerTask, .{ s, in }) catch |e| {
        log("a task failed: {t}", .{e});
        in.deinit();
    };
    return true;
}

/// A request of the control socket (`gasho-daemon <command>`), after control.zig has read it. Null: not this
/// area's op. The answer is in `arena`.
pub fn onControl(d: *Daemon, arena: Allocator, op: []const u8, req: json.Value) ?json.Value {
    if (!std.mem.eql(u8, op, "worktree.remove")) return null;
    const s = d.repo.service.?;
    const path = json.Value.asString(req.get("path")) orelse "";
    const force = json.Value.asBool(req.get("force")) == true;
    log("worktree.remove of {s}{s} from the control socket", .{ path, if (force) " (forced)" else "" });
    return remove.controlRemoveWorktree(s, arena, path, force) catch |e| {
        log("a task failed: {t}", .{e});
        return control.failure(arena, "could not answer") catch .null;
    };
}
