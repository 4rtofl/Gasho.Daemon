// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Folders made from the Gasho screen before a session starts in them (folders.rs): a new folder, or a GitHub
//! repository cloned with the working server's GitHub CLI (`gh repo clone`, with gh's own login, so Gasho never handles
//! a GitHub token). Both are made inside a folder the person picked, and nothing that is already there is touched. The
//! repositories gh can clone are listed with the same login (repo.cloneable).

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const proc = @import("../base/proc.zig");
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const files = @import("files.zig");
const github = @import("github.zig");

/// How long a clone may take before it is stopped.
pub const clone_timeout_ms: i64 = 10 * 60 * 1000;
/// After SIGTERM, how long gh and git get to end (git removes what it cloned so far) before they are killed.
const kill_grace_ms: i64 = 5_000;
/// The longest name of a folder, in bytes, as file systems count them.
const max_name_bytes: usize = 255;
const max_repo: usize = 300;
/// The end of a clone's error output that is kept for its message.
const stderr_kept: usize = 16 * 1024;

/// Why `name` cannot be the name of a new folder, or null. A name, not a path: one folder at a time.
pub fn folderNameProblem(name: []const u8) ?[]const u8 {
    if (name.len == 0) return "フォルダーの名前を入れてください。";
    if (!std.mem.eql(u8, name, js.trim(name))) return "フォルダーの名前の前後に空白は使えません。";
    if (std.mem.eql(u8, name, ".") or std.mem.eql(u8, name, "..")) return "この名前は使えません。";
    if (std.mem.findScalar(u8, name, '/') != null) return "フォルダーの名前に / は使えません。";
    if (files.hasControl(name)) return "フォルダーの名前に改行や制御文字は使えません。";
    // gh and git would read it as an option.
    if (std.mem.startsWith(u8, name, "-")) return "「-」で始まる名前は使えません。";
    if (name.len > max_name_bytes) return "フォルダーの名前が長すぎます。";
    return null;
}

var forms = [_]common.Regex{
    .{ .pattern = "^[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+){0,2}$" },
    .{ .pattern = "^https://[A-Za-z0-9.-]+(?::[0-9]+)?/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/?$" },
    .{ .pattern = "^(?:ssh://)?git@[A-Za-z0-9.-]+[:/][A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$" },
};

/// Why `repo` cannot be cloned with `gh repo clone`, or null. What gh is given: "name", "owner/name" or
/// "host/owner/name", an https URL, or an SSH address.
pub fn repoProblem(repo: []const u8) ?[]const u8 {
    if (js.trim(repo).len == 0) return "clone するリポジトリを入れてください。";
    if (util.jsLen(repo) > max_repo) return "リポジトリの指定が長すぎます。";
    const bad = "リポジトリは「owner/name」か、GitHub のリポジトリの URL で指定してください。";
    if (std.mem.startsWith(u8, repo, "-")) return bad;
    const matches = for (&forms) |*re| {
        if (re.isMatch(repo)) break true;
    } else false;
    if (!matches) return bad;
    var parts = std.mem.splitAny(u8, repo, "/:");
    while (parts.next()) |part| if (std.mem.eql(u8, part, ".") or std.mem.eql(u8, part, "..")) return bad;
    return null;
}

/// The folder a clone of `repo` goes into unless another name is given: the repository's name, without ".git". A part
/// of `repo`.
pub fn repoFolderName(repo: []const u8) ?[]const u8 {
    const trimmed = std.mem.trimEnd(u8, repo, "/");
    var name = if (std.mem.findLastAny(u8, trimmed, "/:")) |i| trimmed[i + 1 ..] else trimmed;
    if (name.len >= 4 and std.ascii.eqlIgnoreCase(name[name.len - 4 ..], ".git")) name = name[0 .. name.len - 4];
    return if (name.len != 0 and folderNameProblem(name) == null) name else null;
}

pub const Error = error{ Failed, OutOfMemory, Canceled };

fn fail(why: *[]const u8, text: []const u8) error{Failed} {
    why.* = text;
    return error.Failed;
}

fn failFmt(arena: Allocator, why: *[]const u8, comptime fmt: []const u8, args: anytype) error{ Failed, OutOfMemory } {
    why.* = try std.fmt.allocPrint(arena, fmt, args);
    return error.Failed;
}

/// `parent` as an absolute path, or why it cannot hold a new folder.
fn parentFolder(arena: Allocator, io: Io, parent: []const u8, why: *[]const u8) Error![]const u8 {
    if (!std.fs.path.isAbsolute(parent)) return fail(why, "フォルダーを絶対パスで指定してください。");
    const dir = try util.resolve(arena, parent);
    const is_dir = if (Dir.cwd().statFile(io, dir, .{})) |st| st.kind == .directory else |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => false,
    };
    if (!is_dir) return failFmt(arena, why, "フォルダーがありません：{s}", .{dir});
    return dir;
}

/// Makes the folder `name` inside `parent`. A folder (or file) of that name that is already there is an error.
pub fn createFolder(arena: Allocator, io: Io, parent: []const u8, name: []const u8, why: *[]const u8) Error![]const u8 {
    if (folderNameProblem(name)) |problem| return fail(why, problem);
    const where = try parentFolder(arena, io, parent, why);
    const dir = try std.fs.path.join(arena, &.{ where, name });
    Dir.cwd().createDir(io, dir, .default_dir) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.PathAlreadyExists => return failFmt(arena, why, "同じ名前のフォルダーかファイルが、すでにあります：{s}", .{dir}),
        error.AccessDenied, error.PermissionDenied, error.ReadOnlyFileSystem => return failFmt(arena, why, "このフォルダーの中には作れません（書き込めません）：{s}", .{where}),
        else => return failFmt(arena, why, "フォルダーを作れませんでした：{s}", .{try common.osError(arena, e)}),
    };
    return dir;
}

/// Clones going on, by the folder they make: a second clone into the same folder is refused while the first runs.
var cloning: std.StringHashMapUnmanaged(void) = .empty;
var cloning_mutex: Io.Mutex = .init;

/// Clones `repo` into the folder `name` inside `parent` (by default, the repository's name) with `gh repo clone`. The
/// folder must not be there yet. gh and git run without a terminal, so they fail rather than wait for a password or a
/// host key that nobody can type; a clone that takes longer than `timeout_ms` is stopped (git then removes what it had
/// cloned).
pub fn cloneRepo(arena: Allocator, io: Io, gh: []const u8, parent: []const u8, repo: []const u8, name: ?[]const u8, timeout_ms: i64, why: *[]const u8) Error![]const u8 {
    if (repoProblem(repo)) |problem| return fail(why, problem);
    const folder = name orelse repoFolderName(repo) orelse return fail(why, "clone 先のフォルダーの名前を入れてください。");
    if (folderNameProblem(folder)) |problem| return fail(why, problem);
    if (!std.fs.path.isAbsolute(parent)) return fail(why, "フォルダーを絶対パスで指定してください。");
    const dir = try std.fs.path.join(arena, &.{ try util.resolve(arena, parent), folder });
    // Taken before anything is awaited: a second clone asked for at the same moment (a double tap) finds it.
    const gpa = std.heap.smp_allocator;
    {
        cloning_mutex.lockUncancelable(io);
        defer cloning_mutex.unlock(io);
        if (cloning.contains(dir)) return failFmt(arena, why, "このフォルダーへの clone は、すでに進めています：{s}", .{dir});
        try cloning.put(gpa, dir, {});
    }
    defer {
        cloning_mutex.lockUncancelable(io);
        defer cloning_mutex.unlock(io);
        _ = cloning.remove(dir);
        if (cloning.count() == 0) cloning.clearAndFree(gpa);
    }
    const where = try parentFolder(arena, io, parent, why);
    const there = if (Dir.cwd().statFile(io, dir, .{ .follow_symlinks = false })) |_| true else |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => false,
    };
    if (there) return failFmt(arena, why, "同じ名前のフォルダーかファイルが、すでにあります：{s}", .{dir});
    // The folder is given, so that the clone goes nowhere but `dir`.
    if (try runQuietly(arena, io, gh, &.{ "repo", "clone", repo, folder }, where, timeout_ms)) |e| {
        return fail(why, try cloneError(arena, e, timeout_ms));
    }
    return dir;
}

/// How a run of gh failed (the fields of the error runQuietly rejects with).
pub const RunError = struct {
    /// "ENOENT" when the command is not there; else its exit code or signal.
    code: ?[]const u8 = null,
    stderr: []const u8 = "",
    timed_out: bool = false,
    message: []const u8 = "",
};

fn deadlineIn(io: Io, ms: i64) Io.Timeout {
    return (Io.Timeout{ .duration = .{ .raw = .fromMilliseconds(ms), .clock = .awake } }).toDeadline(io);
}

/// Runs `cmd` in `cwd` in a process group of its own, without a terminal: git and ssh cannot stop to ask for a password
/// or a host key, and the group can be stopped at once. Returns how it failed (with its error output), or null.
fn runQuietly(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8, cwd: []const u8, timeout_ms: i64) error{ OutOfMemory, Canceled }!?RunError {
    var child = proc.spawn(arena, io, .{
        .argv = try std.mem.concat(arena, []const u8, &.{ &.{cmd}, args }),
        .cwd = cwd,
        .env = &.{
            .{ .name = "GH_PROMPT_DISABLED", .value = "1" },
            .{ .name = "GIT_TERMINAL_PROMPT", .value = "0" },
            .{ .name = "SSH_ASKPASS_REQUIRE", .value = "never" },
            .{ .name = "NO_COLOR", .value = "1" },
        },
        .own_group = true,
        .stdin = .ignore,
        .stdout = .ignore,
        .stderr = .pipe,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return .{ .code = if (e == error.FileNotFound) "ENOENT" else null, .message = try common.osError(arena, e) },
    };
    defer child.deinit(io);

    var buffer: Io.File.MultiReader.Buffer(1) = undefined;
    var readers: Io.File.MultiReader = undefined;
    readers.init(arena, io, buffer.toStreams(), &.{child.stderr.?});
    defer readers.deinit();
    const reader = readers.reader(0);
    var kept: std.ArrayList(u8) = .empty;

    var deadline = deadlineIn(io, timeout_ms);
    var timed_out = false;
    var open = true;
    while (true) {
        var due = false;
        if (open) {
            readers.fill(1, deadline) catch |e| switch (e) {
                error.EndOfStream => open = false,
                error.Timeout => due = true,
                error.Canceled => return error.Canceled,
                error.ConcurrencyUnavailable => return .{ .message = "its output cannot be read" },
            };
            try kept.appendSlice(arena, reader.buffered());
            reader.tossBuffered();
            if (kept.items.len > stderr_kept) {
                const over = kept.items.len - stderr_kept;
                std.mem.copyForwards(u8, kept.items, kept.items[over..]);
                kept.shrinkRetainingCapacity(stderr_kept);
            }
        } else {
            if (child.tryWait() != null) break;
            if (deadline.toDurationFromNow(io)) |left| due = left.raw.nanoseconds <= 0;
            if (!due) try io.sleep(.fromMilliseconds(5), .awake);
        }
        if (due) {
            if (timed_out) {
                child.signal(.KILL);
                deadline = .none;
            } else if (child.tryWait() == null) {
                timed_out = true;
                child.signal(.TERM);
                deadline = deadlineIn(io, kill_grace_ms);
            } else deadline = .none;
        }
    }
    const term = child.tryWait().?;
    const code = proc.exitCode(term);
    if (code == 0 and !timed_out) return null;
    const said: ?[]const u8 = if (code) |c|
        try std.fmt.allocPrint(arena, "{d}", .{c})
    else switch (term) {
        .signal => |sig| switch (sig) {
            .TERM => "SIGTERM",
            .KILL => "SIGKILL",
            .INT => "SIGINT",
            .HUP => "SIGHUP",
            else => try std.fmt.allocPrint(arena, "signal {d}", .{@backingInt(sig)}),
        },
        else => null,
    };
    return .{
        .message = try std.fmt.allocPrint(arena, "{s} ended with {s}", .{ cmd, said orelse "" }),
        .code = said,
        .stderr = try util.utf8Lossy(arena, kept.items),
        .timed_out = timed_out,
    };
}

pub const no_gh = "この working server に GitHub CLI（gh）がありません。gh を入れて、gh auth login でログインしてください。";

var logged_out_re: common.Regex = .{ .pattern = "(?i)gh auth login|not logged in|GH_TOKEN" };
var unreachable_re: common.Regex = .{ .pattern = "(?i)Could not resolve host|unable to access|Connection timed out|Network is unreachable|Connection refused" };
var noise_re: common.Regex = .{ .pattern = "^(Cloning into|remote:|Receiving objects|Resolving deltas|Updating files)" };
var not_found_re: common.Regex = .{ .pattern = "(?i)Could not resolve to a Repository|HTTP 404|repository .*not found|Repository not found" };
var not_empty_re: common.Regex = .{ .pattern = "(?i)already exists and is not an empty directory" };
var ssh_re: common.Regex = .{ .pattern = "(?i)Host key verification failed|Permission denied \\(publickey" };

/// gh's error output says that it is not logged in.
pub fn ghLoggedOut(text: []const u8) ?[]const u8 {
    if (!logged_out_re.isMatch(text)) return null;
    return "この working server の GitHub CLI（gh）がログインしていません。working server で gh auth login を実行してください。";
}

/// gh's error output says that GitHub could not be reached.
pub fn githubUnreachable(text: []const u8) ?[]const u8 {
    if (!unreachable_re.isMatch(text)) return null;
    return "GitHub につなげませんでした。working server のネットワークを確かめてください。";
}

/// The last line of gh's error output that says something (not the progress of a clone), else `fallback`: at most the
/// first 300 UTF-16 units, as JavaScript slices.
pub fn lastSaid(text: []const u8, fallback: []const u8) []const u8 {
    var last: ?[]const u8 = null;
    var lines = std.mem.tokenizeAny(u8, text, "\r\n");
    while (lines.next()) |line| {
        const l = common.trim(line);
        if (l.len != 0 and !noise_re.isMatch(l)) last = l;
    }
    const why = last orelse if (fallback.len == 0) "原因が分かりません" else fallback;
    var units: usize = 0;
    var end: usize = 0;
    while (end < why.len) {
        const n = std.unicode.utf8ByteSequenceLength(why[end]) catch 1;
        const wide: usize = if (n == 4) 2 else 1;
        if (units + wide > 300) break;
        units += wide;
        end = @min(end + n, why.len);
    }
    return why[0..end];
}

/// Why a clone failed, for the person who asked for it.
pub fn cloneError(arena: Allocator, e: RunError, timeout_ms: i64) Allocator.Error![]const u8 {
    if (e.code) |c| if (std.mem.eql(u8, c, "ENOENT")) return no_gh;
    if (e.timed_out) return std.fmt.allocPrint(arena, "clone が {d} 分で終わらなかったので、止めました。", .{@as(i64, @intFromFloat(@round(@as(f64, @floatFromInt(timeout_ms)) / 60_000.0)))});
    const text = e.stderr;
    if (ghLoggedOut(text)) |m| return m;
    if (not_found_re.isMatch(text)) return "GitHub にこのリポジトリが見つかりません。名前を確かめてください。非公開のリポジトリなら、gh でログインしているアカウントに読む権限が要ります。";
    if (not_empty_re.isMatch(text)) return "同じ名前のフォルダーが、すでにあります。";
    if (ssh_re.isMatch(text)) return "SSH で GitHub につなげませんでした。gh が SSH で clone する設定（git_protocol が ssh）のときは、working server に SSH の鍵と known_hosts の設定が要ります。gh config set git_protocol https で、HTTPS に切り替えることもできます。";
    if (githubUnreachable(text)) |m| return m;
    return std.fmt.allocPrint(arena, "clone できませんでした：{s}", .{lastSaid(text, e.message)});
}

/// How many pages of repositories repo.cloneable reads at most (100 a page, the most GitHub's GraphQL API gives), and
/// how long each may take. Past 300 the list is cut: a repository that is not in it can still be typed.
const cloneable_pages: usize = 3;
pub const cloneable_timeout_ms: i64 = 20_000;
const cloneable_buffer: usize = 4 * 1024 * 1024;

/// The account's repositories, those it collaborates on and those of its organizations: what `gh repo list` gives one
/// owner at a time, in one list.
const cloneable_query = "query($after: String) { viewer { repositories(first: 100, after: $after, " ++
    "ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER], orderBy: {field: PUSHED_AT, direction: DESC}) { " ++
    "pageInfo { hasNextPage endCursor } nodes { name owner { login } description primaryLanguage { name } } } } }";

fn filled(v: ?json.Value) ?[]const u8 {
    const s = json.Value.asString(v) orelse return null;
    return if (s.len == 0) null else s;
}

/// The GitHub repositories that `gh repo clone` can clone with gh's login (repo.cloneable), the latest pushed first,
/// with GitHub's GraphQL API (`gh api graphql`), or why they cannot be read.
pub fn cloneableRepos(arena: Allocator, io: Io, gh: []const u8, timeout_ms: i64, why: *[]const u8) Error![]const p.CloneableRepo {
    var repos: std.ArrayList(p.CloneableRepo) = .empty;
    var after: ?[]const u8 = null;
    for (0..cloneable_pages) |_| {
        var args: std.ArrayList([]const u8) = .empty;
        try args.appendSlice(arena, &.{ "api", "graphql", "-f", "query=" ++ cloneable_query });
        if (after) |a| try args.appendSlice(arena, &.{ "-f", try std.fmt.allocPrint(arena, "after={s}", .{a}) });
        const out = switch (try github.exec(arena, io, gh, args.items, timeout_ms, cloneable_buffer)) {
            .ok => |o| o,
            .err => |e| return fail(why, try cloneableError(arena, e)),
        };
        const page = json.parse(arena, out.stdout) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return fail(why, "GitHub のリポジトリの一覧を読めませんでした：gh の答えが JSON ではありません。"),
        };
        const list: json.Value = blk: {
            const data = page.get("data") orelse break :blk .null;
            const viewer = data.get("viewer") orelse break :blk .null;
            break :blk viewer.get("repositories") orelse .null;
        };
        const nodes = json.Value.asArray(list.get("nodes")) orelse return fail(why, "GitHub のリポジトリの一覧を読めませんでした：gh の答えに一覧がありません。");
        for (nodes) |n| {
            const owner = filled(if (n.get("owner")) |o| o.get("login") else null) orelse continue;
            const name = filled(n.get("name")) orelse continue;
            try repos.append(arena, .{
                .owner = owner,
                .name = name,
                .description = filled(n.get("description")),
                .language = filled(if (n.get("primaryLanguage")) |l| l.get("name") else null),
            });
        }
        const info = list.get("pageInfo") orelse break;
        const cursor = json.Value.asString(info.get("endCursor")) orelse break;
        if (json.Value.asBool(info.get("hasNextPage")) != true) break;
        after = cursor;
    }
    return repos.items;
}

/// Why the repositories could not be read, for the person who opened the list.
fn cloneableError(arena: Allocator, e: github.ExecError) Allocator.Error![]const u8 {
    if (e.code) |c| if (c == .name and std.mem.eql(u8, c.name, "ENOENT")) return no_gh;
    if (e.killed == true) return "GitHub のリポジトリの一覧を、時間内に読めませんでした。";
    if (ghLoggedOut(e.stderr) orelse githubUnreachable(e.stderr)) |m| return m;
    return std.fmt.allocPrint(arena, "GitHub のリポジトリの一覧を読めませんでした：{s}", .{lastSaid(e.stderr, e.message)});
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "a folders name is one name that gh git and the shell cannot misread" {
    for ([_][]const u8{ "ws", "my-repo_2", "日本語のフォルダー", ".config", "a b" }) |ok| {
        try testing.expectEqual(@as(?[]const u8, null), folderNameProblem(ok));
    }
    const long = comptime t.repeat("x", 256);
    const long_ja = comptime t.repeat("あ", 86);
    for ([_][2][]const u8{ .{ "", "入れて" }, .{ " ws", "空白" }, .{ "ws ", "空白" }, .{ ".", "使えません" }, .{ "..", "使えません" }, .{ "a/b", "/" }, .{ "-rf", "「-」" }, .{ "a\nb", "改行" }, .{ long, "長すぎ" }, .{ long_ja, "長すぎ" } }) |c| {
        try t.expectContains(folderNameProblem(c[0]) orelse "", c[1]);
    }
}

test "a repository is owner name a name or a github url its folder is its name" {
    for ([_][2][]const u8{
        .{ "4rtofl/Gasho", "Gasho" },
        .{ "Gasho", "Gasho" },
        .{ "github.com/cli/cli", "cli" },
        .{ "https://github.com/cli/cli", "cli" },
        .{ "https://github.com/cli/cli.git", "cli" },
        .{ "https://github.com/cli/cli/", "cli" },
        .{ "git@github.com:cli/go-gh.git", "go-gh" },
        .{ "ssh://git@github.com/cli/go-gh.git", "go-gh" },
    }) |c| {
        try testing.expectEqual(@as(?[]const u8, null), repoProblem(c[0]));
        try testing.expectEqualStrings(c[1], repoFolderName(c[0]).?);
    }
    for ([_][]const u8{ "", "  ", "-c", "--upload-pack=x", "owner/repo extra", "https://github.com/cli", "http://github.com/cli/cli", "file:///etc/passwd", "a/b/c/d", "owner/..", "../x" }) |bad| {
        try testing.expect(repoProblem(bad) != null);
    }
}

/// What a call failed with ("" when it did not).
fn saidOf(r: anytype, why: *const []const u8) []const u8 {
    _ = r catch return why.*;
    return "";
}

test "a folder is made inside the chosen one what is there already a relative or missing folder is refused" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const a = env.arena.allocator();
    const io = env.io;
    const d = env.root;
    var why: []const u8 = "";
    try testing.expectEqualStrings(try env.path("ws"), try createFolder(a, io, d, "ws", &why));
    // A trailing slash on the chosen folder is fine.
    try testing.expectEqualStrings(try env.path("ws/inner"), try createFolder(a, io, try env.path("ws/"), "inner", &why));
    try t.expectContains(saidOf(createFolder(a, io, d, "ws", &why), &why), "すでにあります");
    try env.file("file", "");
    try t.expectContains(saidOf(createFolder(a, io, d, "file", &why), &why), "すでにあります");
    try t.expectContains(saidOf(createFolder(a, io, "relative/path", "x", &why), &why), "絶対パス");
    try t.expectContains(saidOf(createFolder(a, io, try env.path("missing"), "x", &why), &why), "フォルダーがありません");
    try t.expectContains(saidOf(createFolder(a, io, d, "a/b", &why), &why), "/");
    var listed: files.Problem = .{};
    const entries = (try files.listDir(a, io, d, "", &listed)).entries;
    try testing.expectEqual(@as(usize, 2), entries.len);
    try testing.expectEqualStrings("ws", entries[0].name);
    try testing.expectEqualStrings("file", entries[1].name);
}

test "gh repo clone runs in the chosen folder with the folder named and without prompts" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const a = env.arena.allocator();
    const gh = try env.fakeGh("gh", "mkdir \"$4\" && echo cloned > \"$4/README.md\"");
    try env.dir("repos");
    const parent = try env.path("repos");
    var why: []const u8 = "";
    try testing.expectEqualStrings(try env.path("repos/cli"), try cloneRepo(a, env.io, gh[0], parent, "cli/cli", null, clone_timeout_ms, &why));
    try testing.expectEqualStrings("cloned\n", try env.read("repos/cli/README.md"));
    try testing.expectEqualStrings(try env.path("repos/gh-cli"), try cloneRepo(a, env.io, gh[0], parent, "https://github.com/cli/cli.git", "gh-cli", clone_timeout_ms, &why));
    const env_line = "GH_PROMPT_DISABLED=1 GIT_TERMINAL_PROMPT=0";
    try t.expectStrings(&.{ "repo clone cli/cli cli", parent, env_line, "repo clone https://github.com/cli/cli.git gh-cli", parent, env_line }, try env.logged(gh[1], ""));
}

const Second = struct {
    env: *t.Env,
    gh: []const u8,
    said: []const u8 = "",

    fn run(s: *Second) void {
        testing.io.sleep(.fromMilliseconds(50), .awake) catch return;
        var arena: std.heap.ArenaAllocator = .init(testing.allocator);
        defer arena.deinit();
        var why: []const u8 = "";
        _ = cloneRepo(arena.allocator(), testing.io, s.gh, s.env.root, "o/twice", null, clone_timeout_ms, &why) catch {
            s.said = if (std.mem.find(u8, why, "すでに進めています") != null) "refused" else "other";
        };
    }
};

test "a clone into a folder that is there already or that runs already does not start gh" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const a = env.arena.allocator();
    const gh = try env.fakeGh("gh", "sleep 0.5; mkdir \"$4\"");
    try env.dir("taken");
    var why: []const u8 = "";
    try t.expectContains(saidOf(cloneRepo(a, env.io, gh[0], env.root, "o/taken", null, clone_timeout_ms, &why), &why), "すでにあります");
    var second: Second = .{ .env = &env, .gh = gh[0] };
    var future = try testing.io.concurrent(Second.run, .{&second});
    const first = try cloneRepo(a, env.io, gh[0], env.root, "o/twice", null, clone_timeout_ms, &why);
    future.await(testing.io);
    try testing.expectEqualStrings("refused", second.said);
    try testing.expectEqualStrings(try env.path("twice"), first);
    try testing.expectEqual(@as(usize, 1), (try env.logged(gh[1], "repo clone")).len);
    try t.expectContains(saidOf(cloneRepo(a, env.io, gh[0], env.root, "o/x", "../escape", clone_timeout_ms, &why), &why), "/");
    try t.expectContains(saidOf(cloneRepo(a, env.io, gh[0], env.root, "--upload-pack=touch /tmp/x", null, clone_timeout_ms, &why), &why), "owner/name");
}

fn elapsedUnder(start: Io.Timestamp, seconds: i64) !void {
    try testing.expect(start.durationTo(Io.Clock.awake.now(testing.io)).toSeconds() < seconds);
}

test "ghs failures are put in words not found not logged in no gh too slow" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const a = env.arena.allocator();
    const io = env.io;
    const d = env.root;
    var why: []const u8 = "";
    const not_found = try env.fakeGh("nf", "echo \"GraphQL: Could not resolve to a Repository with the name 'o/nope'. (repository)\" >&2; exit 1");
    try t.expectContains(saidOf(cloneRepo(a, io, not_found[0], d, "o/nope", null, clone_timeout_ms, &why), &why), "見つかりません");
    const logged_out = try env.fakeGh("lo", "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4");
    try t.expectContains(saidOf(cloneRepo(a, io, logged_out[0], d, "o/r", null, clone_timeout_ms, &why), &why), "gh auth login");
    try t.expectContains(saidOf(cloneRepo(a, io, try env.path("no-gh"), d, "o/r", null, clone_timeout_ms, &why), &why), "GitHub CLI（gh）がありません");
    const slow = try env.fakeGh("gh-slow", "sleep 30");
    const started = Io.Clock.awake.now(io);
    try t.expectContains(saidOf(cloneRepo(a, io, slow[0], d, "o/slow", null, 300, &why), &why), "止めました");
    // The clone was stopped (SIGTERM to its group).
    try elapsedUnder(started, 5);
    try t.expectContains(try cloneError(a, .{ .stderr = "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository." }, clone_timeout_ms), "SSH");
    try t.expectContains(try cloneError(a, .{ .stderr = "Cloning into 'x'...\nfatal: something odd\n" }, clone_timeout_ms), "clone できませんでした：fatal: something odd");
}

test "the repositories gh can clone are read a page at a time the latest pushed first" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const a = env.arena.allocator();
    const first = "{\"data\":{\"viewer\":{\"repositories\":{\"pageInfo\":{\"hasNextPage\":true,\"endCursor\":\"c1\"},\"nodes\":[" ++
        "{\"name\":\"Gasho.Web\",\"owner\":{\"login\":\"4rtofl\"},\"description\":\"画面\",\"primaryLanguage\":{\"name\":\"TypeScript\"}}," ++
        "{\"name\":\"notes\",\"owner\":{\"login\":\"me\"},\"description\":null,\"primaryLanguage\":null},{\"name\":\"broken\",\"owner\":null}]}}}}";
    const second = "{\"data\":{\"viewer\":{\"repositories\":{\"pageInfo\":{\"hasNextPage\":false,\"endCursor\":\"last\"},\"nodes\":[" ++
        "{\"name\":\"cli\",\"owner\":{\"login\":\"cli\"},\"description\":\"\",\"primaryLanguage\":{\"name\":\"Go\"}}]}}}}";
    const gh = try env.fakeGh("gh", "case \"$*\" in *after=c1*) echo '" ++ second ++ "' ;; *after=*) exit 9 ;; *) echo '" ++ first ++ "' ;; esac");
    var why: []const u8 = "";
    const repos = try cloneableRepos(a, env.io, gh[0], cloneable_timeout_ms, &why);
    // One without an owner is left out; an empty description is none.
    try testing.expectEqualDeep(@as([]const p.CloneableRepo, &.{
        .{ .owner = "4rtofl", .name = "Gasho.Web", .description = "画面", .language = "TypeScript" },
        .{ .owner = "me", .name = "notes" },
        .{ .owner = "cli", .name = "cli", .language = "Go" },
    }), repos);
    // The query is one argument of several lines: the log's lines that start with "api graphql" are the runs.
    var asked = try env.logged(gh[1], "api graphql");
    try testing.expectEqual(@as(usize, 2), asked.len);
    try t.expectContains(asked[0], "ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER]");
    try t.expectContains(asked[0], "orderBy: {field: PUSHED_AT, direction: DESC}");
    try testing.expect(std.mem.find(u8, asked[0], "after=") == null);
    try testing.expect(std.mem.endsWith(u8, asked[1], "-f after=c1"));

    // A list longer than three pages is cut there.
    const endless = try env.fakeGh("gh-endless", "echo '{\"data\":{\"viewer\":{\"repositories\":{\"pageInfo\":{\"hasNextPage\":true,\"endCursor\":\"more\"},\"nodes\":[]}}}}'");
    try testing.expectEqual(@as(usize, 0), (try cloneableRepos(a, env.io, endless[0], cloneable_timeout_ms, &why)).len);
    asked = try env.logged(endless[1], "api graphql");
    try testing.expectEqual(@as(usize, 3), asked.len);
}

test "listing the repositories says why it cannot no gh not logged in too slow an answer it cannot read" {
    var env = try t.Env.init("gasho-folders-");
    defer env.deinit();
    const io = env.io;
    var why: []const u8 = "";
    const listed = struct {
        fn f(e: *t.Env, gh: []const u8, timeout_ms: i64, w: *[]const u8) []const u8 {
            w.* = "";
            _ = cloneableRepos(e.arena.allocator(), e.io, gh, timeout_ms, w) catch {};
            return w.*;
        }
    }.f;
    try t.expectContains(listed(&env, try env.path("no-gh"), cloneable_timeout_ms, &why), "GitHub CLI（gh）がありません");
    const logged_out = try env.fakeGh("lo", "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4");
    try t.expectContains(listed(&env, logged_out[0], cloneable_timeout_ms, &why), "ログインしていません");
    const offline = try env.fakeGh("off", "echo 'error connecting to api.github.com' >&2; echo 'dial tcp: lookup api.github.com: Could not resolve host' >&2; exit 1");
    try t.expectContains(listed(&env, offline[0], cloneable_timeout_ms, &why), "GitHub につなげませんでした");
    const slow = try env.fakeGh("gh-slow", "sleep 30");
    const started = Io.Clock.awake.now(io);
    try t.expectContains(listed(&env, slow[0], 300, &why), "時間内に読めませんでした");
    try elapsedUnder(started, 5);
    const odd = try env.fakeGh("odd", "echo 'gh: Something went wrong (HTTP 502)' >&2; exit 1");
    try testing.expectEqualStrings("GitHub のリポジトリの一覧を読めませんでした：gh: Something went wrong (HTTP 502)", listed(&env, odd[0], cloneable_timeout_ms, &why));
    const not_json = try env.fakeGh("nj", "echo 'not json'");
    try t.expectContains(listed(&env, not_json[0], cloneable_timeout_ms, &why), "JSON ではありません");
    const no_list = try env.fakeGh("nl", "echo '{\"data\":null,\"errors\":[{\"message\":\"x\"}]}'");
    try t.expectContains(listed(&env, no_list[0], cloneable_timeout_ms, &why), "一覧がありません");
}
