// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Antigravity's hook that asks before a file is written outside the session's folder (4rtofl/Gasho.Daemon#129,
//! agy_hooks.rs). agy asks before it writes outside its workspace, except into /tmp (agy 1.5.25 and 1.5.26): a
//! PreToolUse hook, agy's supported way of extending it, answers `force_ask` there, so that the permission dialog opens
//! in Gasho as for the others. The hook is an entry named `gasho` in agy's global hooks file
//! (~/.gemini/config/hooks.json; agy does not load hooks from a plugin's folder, nor from settings.json), which agy
//! reads again as it changes. Its command is `gasho-daemon antigravity-hook`, which reads the tool call on its standard
//! input. The agy Gasho starts has SESSION_ENV, which its hooks inherit; in any other agy the hook answers `allow`
//! (agy's own rules decide), so agy outside Gasho goes on as before.
//!
//! agy lets the call through when its hook fails (exits with an error, answers no JSON, takes too long, or is not
//! there; agy 1.5.26): the hook neither reaches the daemon nor fails on what it reads, and in a session of Gasho always
//! answers. Once gasho-daemon is removed, its command is not there and agy goes back to what it did before.
//!
//! The daemon puts the entry in when it starts a session of Antigravity and the entry is not there, and says so once.
//! `antigravity-hooks uninstall` takes it out and leaves OFF_FILE in the daemon's state folder, so that the daemon does
//! not put it back; an entry turned off in agy's `/hooks` (`"enabled": false`) is not written over either. Each session
//! started meanwhile says that the hook is off. `antigravity-hooks install` puts it back in both cases.

const std = @import("std");
const Io = std.Io;
const Dir = Io.Dir;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const log = @import("../base/log.zig").log;
const why_zig = @import("../base/why.zig");
const Why = why_zig.Why;
const osError = why_zig.osError;
const hooks_zig = @import("../core/hooks.zig");
const chat = @import("../session/chat.zig");
const commandOf = @import("../session/session_args.zig").commandOf;

const Value = json.Value;

/// The name of Gasho's entry in agy's hooks file: the one entry Gasho adds and takes away.
pub const HOOK_NAME = "gasho";
/// The tools that write a file, by the names agy gives them (its hooks' documentation; agy 1.5.26).
/// `generate_image` saves into agy's own folder (it is given no path), and copying it elsewhere is a command, which
/// agy asks about.
pub const MATCHER = "write_file|edit_file";
/// The words that end the hook's command, after the program.
pub const HOOK_WORDS = [1][]const u8{"antigravity-hook"};
/// Set on the agy Gasho starts (and so on its hooks): the hook asks about writes outside the workspace only there.
pub const SESSION_ENV = "GASHO_AGY_SESSION";
/// The hooks file to use in place of agy's global one (tests, and a person who keeps it elsewhere).
pub const FILE_ENV = "GASHO_AGY_HOOKS_FILE";
/// Left in the daemon's state folder by `antigravity-hooks uninstall`: the daemon does not put the entry back.
pub const OFF_FILE = "antigravity-hooks-off";
/// The word after HOOK_WORDS of the hook of a chat's folder (chat.rs): only the web is let through.
pub const CHAT_WORD = "chat";
/// How long agy waits for the hook (seconds).
const TIMEOUT = 10;
/// Why the write is asked about: agy sends it no further than its log (it does not reach the client).
const OUTSIDE = "Gasho: このファイルは、セッションのフォルダーの外にあります。";
/// Why a chat's tool call is refused (said to the agent).
const CHAT_ONLY = "Gasho: このチャットでは、Web の検索と取得（search_web）のほかの道具は使えません。";
const NO_PATH = "Gasho: 書き込むファイルのパスが分かりません。";

/// agy's global hooks file under `home`.
pub fn hooksFile(arena: Allocator, home: []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, &.{ home, ".gemini", "config", "hooks.json" });
}

/// The hooks file the daemon and `antigravity-hooks` change: FILE_ENV, else agy's global one.
pub fn defaultFile(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv(FILE_ENV)) |f| if (f.len > 0) return f;
    return hooksFile(arena, util.homeDir());
}

/// `file` as the messages show it: under the home folder, from `~`.
pub fn shown(arena: Allocator, file: []const u8) Allocator.Error![]const u8 {
    const home = util.homeDir();
    const base = std.mem.trimEnd(u8, home, "/");
    if (home.len > 0 and std.mem.startsWith(u8, file, base)) {
        const rest = file[base.len..];
        if (rest.len == 0) return "~/";
        if (rest[0] == '/') return std.fmt.allocPrint(arena, "~/{s}", .{std.mem.trimStart(u8, rest, "/")});
    }
    return file;
}

/// `antigravity-hook`: answers agy's PreToolUse (on the standard input) on the standard output. It always answers and
/// ends well, whatever it reads: agy lets the call through when its hook fails. Nothing of the environment is written.
/// `antigravity-hook chat` is the hook of a chat's folder (decideChat). `args`: the words after the program.
pub fn hookMain(io: Io, arena: Allocator, args: []const []const u8) void {
    var buf: [4096]u8 = undefined;
    var stdin = Io.File.stdin().readerStreaming(io, &buf);
    const bytes = stdin.interface.allocRemaining(arena, .unlimited) catch "";
    const input: ?Value = json.parse(arena, bytes) catch null;
    const is_chat = args.len > HOOK_WORDS.len and std.mem.eql(u8, args[HOOK_WORDS.len], CHAT_WORD);
    const answer = answer: {
        if (is_chat) break :answer decideChat(arena, input) catch return;
        const gasho = if (util.getenv(SESSION_ENV)) |v| v.len > 0 else false;
        break :answer decide(arena, io, input, gasho) catch return;
    };
    const text = json.stringifyAlloc(arena, answer) catch return;
    const line = std.mem.concat(arena, u8, &.{ text, "\n" }) catch return;
    Io.File.stdout().writeStreamingAll(io, line) catch {};
}

/// The command of the hook: `program` (a path an update keeps, see install.rs) with HOOK_WORDS.
pub fn hookCommand(arena: Allocator, program: []const u8) Allocator.Error![]const u8 {
    var words: std.ArrayList([]const u8) = .empty;
    try words.append(arena, program);
    try words.appendSlice(arena, &HOOK_WORDS);
    return commandOf(arena, words.items);
}

/// Gasho's entry of the hooks file.
pub fn hookEntry(arena: Allocator, program: []const u8) Allocator.Error!Value {
    const hook = try json.from(arena, .{ .type = "command", .command = try hookCommand(arena, program), .timeout = TIMEOUT });
    const one = try json.from(arena, .{ .matcher = MATCHER, .hooks = @as([]const Value, &.{hook}) });
    return json.from(arena, .{ .PreToolUse = @as([]const Value, &.{one}) });
}

// ---- the decision ----

/// What the hook answers agy for a tool call (`input`, the JSON on its standard input). `gasho`: the agy that calls it
/// was started by Gasho. Outside Gasho, and for a file inside the workspace, `allow` leaves the decision to agy's own
/// rules (it does not approve anything). A file outside the workspace, or one whose path cannot be read, is asked
/// about whatever agy remembers (`force_ask`).
pub fn decide(arena: Allocator, io: Io, input: ?Value, gasho: bool) Allocator.Error!Value {
    if (!gasho) return json.from(arena, .{ .decision = "allow" });
    const target = if (input) |i| try writeTarget(arena, io, i) else null;
    const t = target orelse return json.from(arena, .{ .decision = "force_ask", .reason = NO_PATH });
    for (t.workspace) |w| {
        if (startsWithPath(t.file, w)) return json.from(arena, .{ .decision = "allow" });
    }
    return json.from(arena, .{ .decision = "force_ask", .reason = OUTSIDE });
}

/// Path::starts_with of two absolute paths written without `.`, `..` or doubled slashes.
fn startsWithPath(file: []const u8, folder: []const u8) bool {
    if (!std.mem.startsWith(u8, file, folder)) return false;
    return file.len == folder.len or std.mem.endsWith(u8, folder, "/") or file[folder.len] == '/';
}

/// What the hook of a chat's folder answers agy for a tool call: the tools of a chat (chat.AGY_CHAT_TOOLS) are allowed
/// without asking, as a chat of Claude Code allows WebSearch and WebFetch; any other call is refused, as is one whose
/// tool cannot be read. agy's own agent of the chat has no other tool already: this stops one all the same.
pub fn decideChat(arena: Allocator, input: ?Value) Allocator.Error!Value {
    const tool: ?[]const u8 = tool: {
        const i = input orelse break :tool null;
        const call = i.get("toolCall") orelse break :tool null;
        break :tool Value.asString(call.get("name"));
    };
    if (tool) |t| for (chat.AGY_CHAT_TOOLS) |allowed| {
        if (std.mem.eql(u8, t, allowed)) return json.from(arena, .{ .decision = "allow" });
    };
    return json.from(arena, .{ .decision = "deny", .reason = CHAT_ONLY });
}

const Target = struct { file: []const u8, workspace: []const []const u8 };

/// The file a tool call writes, and the folders of the workspace, as real paths (links followed). null when the input
/// does not say the file, or says it relative to no folder.
fn writeTarget(arena: Allocator, io: Io, input: Value) Allocator.Error!?Target {
    const cwd: ?[]const u8 = cwd: {
        const s = Value.asString(input.get("cwd")) orelse break :cwd null;
        break :cwd if (s.len > 0) s else null;
    };
    const call = input.get("toolCall") orelse return null;
    const args = call.get("args") orelse return null;
    var path = Value.asString(args.get("Path")) orelse return null;
    if (std.mem.startsWith(u8, path, "file://")) path = path["file://".len..];
    if (path.len == 0) return null;
    const absolute = if (std.fs.path.isAbsolute(path))
        path
    else
        try std.fmt.allocPrint(arena, "{s}/{s}", .{ cwd orelse return null, path });
    var workspace: std.ArrayList([]const u8) = .empty;
    if (Value.asArray(input.get("workspacePaths"))) |list| for (list) |v| {
        const w = Value.asString(v) orelse continue;
        if (std.fs.path.isAbsolute(w)) try workspace.append(arena, try realPath(arena, io, w));
    };
    if (workspace.items.len == 0) {
        if (cwd) |c| if (std.fs.path.isAbsolute(c)) try workspace.append(arena, try realPath(arena, io, c));
    }
    // A relative cwd makes a relative path, which is inside no folder of the workspace (they are absolute).
    const file = if (std.fs.path.isAbsolute(absolute)) try realPath(arena, io, absolute) else absolute;
    return .{ .file = file, .workspace = workspace.items };
}

/// `path` (absolute) as the file system will take it, part by part from the root: each part that is there with its
/// links followed (so that `..` goes up from where a link led), the parts not there yet as they are, `.` left out. A
/// file to be written may not be there yet, a link inside the workspace may lead out of it, and the folder of the
/// workspace itself may be reached through a link (macOS's temporary folders are under /var, a link to /private/var).
pub fn realPath(arena: Allocator, io: Io, path: []const u8) Allocator.Error![]const u8 {
    var out: []const u8 = "/";
    // Whether `out` is there (and so already its real path).
    var there = true;
    var it = std.mem.tokenizeScalar(u8, path, '/');
    while (it.next()) |part| {
        if (std.mem.eql(u8, part, ".")) continue;
        if (std.mem.eql(u8, part, "..")) {
            out = std.fs.path.dirname(out) orelse "/";
            there = there or fs.exists(io, out);
            continue;
        }
        out = try std.fs.path.join(arena, &.{ out, part });
        if (there) {
            if (fs.canonicalize(arena, io, out)) |real| {
                out = real;
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                else => there = false,
            }
        }
    }
    return out;
}

// ---- the hooks file ----

/// What became of the hooks file.
pub const Changed = union(enum) {
    /// It was as asked already: not written.
    kept,
    /// Gasho's entry is there turned off (`"enabled": false`, as agy's `/hooks` turns a hook off): the person's choice,
    /// not written over.
    turned_off,
    /// Written; the backup of what it was (null when there was no file).
    written: ?[]const u8,
};

/// Gasho's entry in the hooks file (its text), for `doctor`.
pub const Entry = enum {
    /// As `program` would write it.
    installed,
    /// Not there (nor the file).
    missing,
    /// Turned off (`"enabled": false`).
    turned_off,
    /// There, but not as it would be written now (another program, an older form).
    other,
    /// The file is not a JSON object.
    unreadable,
};

/// Gasho's entry in the hooks file (`text`: null when there is no file).
pub fn entryOf(arena: Allocator, text: ?[]const u8, program: []const u8) Allocator.Error!Entry {
    const t = text orelse return .missing;
    if (js.trim(t).len == 0) return .missing;
    const hooks = json.parse(arena, t) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return .unreadable,
    };
    if (hooks != .object) return .unreadable;
    const e = hooks.get(HOOK_NAME) orelse return .missing;
    if (e.eql(try hookEntry(arena, program))) return .installed;
    return if (turnedOff(e)) .turned_off else .other;
}

fn turnedOff(entry: Value) bool {
    const v = entry.get("enabled") orelse return false;
    return v == .bool and !v.bool;
}

pub const Error = error{ Failed, OutOfMemory };

/// Puts Gasho's entry into the hooks file, in place of an earlier one; the other entries are kept as they are. Not
/// written when it is there already, nor (unless `force`) when the person turned it off. A file that is not a JSON
/// object is left alone (an error).
pub fn install(arena: Allocator, io: Io, file: []const u8, program: []const u8, force: bool, why: *Why) Error!Changed {
    var edit: Put = .{ .arena = arena, .entry = try hookEntry(arena, program), .force = force };
    const changed = try change(arena, io, file, &edit, why);
    return if (edit.off) .turned_off else changed;
}

const Put = struct {
    arena: Allocator,
    entry: Value,
    force: bool,
    off: bool = false,

    fn apply(x: *Put, hooks: *json.Object) Allocator.Error!bool {
        if (hooks.get(HOOK_NAME)) |e| {
            if (e.eql(x.entry)) return false;
            if (turnedOff(e) and !x.force) {
                x.off = true;
                return false;
            }
        }
        try hooks.put(x.arena, HOOK_NAME, x.entry);
        return true;
    }
};

const Take = struct {
    fn apply(_: *Take, hooks: *json.Object) Allocator.Error!bool {
        return hooks.orderedRemove(HOOK_NAME);
    }
};

/// Takes Gasho's entry out of the hooks file; the others are kept. Not written when it is not there.
pub fn uninstall(arena: Allocator, io: Io, file: []const u8, why: *Why) Error!Changed {
    var edit: Take = .{};
    return change(arena, io, file, &edit, why);
}

/// What a session of Antigravity is started with: puts Gasho's entry into `file` unless it was taken out with
/// `antigravity-hooks uninstall` (OFF_FILE in `state_dir`) or turned off. Returns what to tell the person: that it was
/// put in (once: it is there from then on), that it is off, or that it could not be put in.
pub fn ensure(arena: Allocator, io: Io, file: []const u8, state_dir: []const u8, program: []const u8) Allocator.Error!?[]const u8 {
    if (fs.exists(io, try std.fs.path.join(arena, &.{ state_dir, OFF_FILE }))) return try offNote(arena, file);
    if (program.len == 0) return "Antigravity の hook を入れられませんでした：gasho-daemon の場所が分かりません。";
    var why: Why = .{};
    const changed = install(arena, io, file, program, false, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => {
            log("could not put Gasho's hook of Antigravity in: {s}", .{why.text});
            return try std.fmt.allocPrint(
                arena,
                "Antigravity の hook を入れられませんでした（{s}）。セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認が出ません。",
                .{why.text},
            );
        },
    };
    switch (changed) {
        .kept => return null,
        .turned_off => return try offNote(arena, file),
        .written => |backup| {
            const said = if (backup) |b| try std.fmt.allocPrint(arena, "（元のファイル：{s}）", .{try shown(arena, b)}) else "";
            log("put Gasho's hook of Antigravity into {s}", .{file});
            return try std.fmt.allocPrint(
                arena,
                "Antigravity の hook を {s} に入れました{s}。Gasho のセッションで、セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認を出します。Gasho の外で使う agy の動きは変わりません。外すには gasho-daemon antigravity-hooks uninstall を実行してください。",
                .{ try shown(arena, file), said },
            );
        },
    }
}

fn offNote(arena: Allocator, file: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(
        arena,
        "Antigravity の hook を外しているので、セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認が出ません。入れ直すには gasho-daemon antigravity-hooks install を実行してください（{s}）。",
        .{try shown(arena, file)},
    );
}

/// One line of `doctor` (setup.rs's Check, which system/setup.zig has).
pub const Level = enum { ok, warn, fail };
pub const Check = struct {
    level: Level,
    name: []const u8,
    detail: []const u8,
    hint: ?[]const u8 = null,
};

/// `doctor`'s check of the hook, when agy is there (`agy`) or the hooks file has Gasho's entry.
pub fn check(arena: Allocator, io: Io, file: []const u8, state_dir: []const u8, program: []const u8, agy: bool) Allocator.Error!?Check {
    const text: ?[]const u8 = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
    const entry = try entryOf(arena, text, program);
    const removed = fs.exists(io, try std.fs.path.join(arena, &.{ state_dir, OFF_FILE }));
    if (!agy and entry == .missing) return null;
    const hint = "gasho-daemon antigravity-hooks install を実行してください";
    const name = "Antigravity の hook";
    const at = try shown(arena, file);
    return switch (entry) {
        .installed => .{ .level = .ok, .name = name, .detail = try std.fmt.allocPrint(arena, "{s} に入っています", .{at}) },
        .missing => if (removed) .{
            .level = .warn,
            .name = name,
            .detail = "外しています（antigravity-hooks uninstall）。セッションのフォルダーの外への書き込みに確認が出ません",
            .hint = hint,
        } else .{ .level = .ok, .name = name, .detail = "まだ入っていません。Antigravity のセッションを起動するときに入れます" },
        .turned_off => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} で切ってあります（enabled: false）。セッションのフォルダーの外への書き込みに確認が出ません", .{at}),
            .hint = hint,
        },
        .other => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} の gasho の項目が、今の gasho-daemon の書くものと違います", .{at}),
            .hint = hint,
        },
        .unreadable => .{
            .level = .warn,
            .name = name,
            .detail = try std.fmt.allocPrint(arena, "{s} が JSON のオブジェクトではないので、入れられません", .{at}),
        },
    };
}

/// Reads the hooks file (an empty object when it is not there), lets `edit` change it, and writes it back when it says
/// it did, with a backup of the file it was beside it first.
fn change(arena: Allocator, io: Io, file: []const u8, edit: anytype, why: *Why) Error!Changed {
    const original: ?[]const u8 = original: {
        break :original fs.readText(arena, io, file) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.FileNotFound => break :original null,
            error.InvalidUtf8 => return why.fail(arena, "{s}: stream did not contain valid UTF-8", .{file}),
            else => return why.fail(arena, "{s}: {s}", .{ file, try osError(arena, e) }),
        };
    };
    var hooks: json.Object = .empty;
    if (original) |t| if (js.trim(t).len > 0) {
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(arena, t, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return why.fail(arena, "{s}: {f}", .{ file, diag }),
        };
        if (v != .object) return why.fail(arena, "{s}: not a JSON object", .{file});
        hooks = v.object;
    };
    if (!try edit.apply(&hooks)) return .kept;
    const backup: ?[]const u8 = backup: {
        const o = original orelse break :backup null;
        const path = try std.fmt.allocPrint(arena, "{s}.bak", .{file});
        fs.write(io, path, o, .{ .mode = 0o666 }) catch |e| return why.fail(arena, "{s}: {s}", .{ path, try osError(arena, e) });
        break :backup path;
    };
    const text = try std.fmt.allocPrint(arena, "{s}\n", .{try js.stringifyPretty(arena, .{ .object = hooks })});
    hooks_zig.writeWhole(arena, io, file, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}: {s}", .{ file, try osError(arena, e) }),
    };
    return .{ .written = backup };
}

// ---- tests ----

const testing = std.testing;

const Test = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,

    fn init() !Test {
        return .{ .arena = .init(testing.allocator), .dir = try .init(testing.io, testing.allocator, "gasho-agy-hooks-") };
    }

    fn deinit(t: *Test) void {
        t.dir.deinit();
        t.arena.deinit();
    }

    fn a(t: *Test) Allocator {
        return t.arena.allocator();
    }

    fn path(t: *Test, name: []const u8) []const u8 {
        return t.dir.join(t.a(), name) catch @panic("OOM");
    }

    fn fmt(t: *Test, comptime f: []const u8, args: anytype) []const u8 {
        return std.fmt.allocPrint(t.a(), f, args) catch @panic("OOM");
    }

    fn mkdir(t: *Test, p: []const u8) !void {
        _ = t;
        try fs.makeDirs(testing.io, p, 0o777);
    }

    fn write(_: *Test, p: []const u8, text: []const u8) !void {
        try fs.write(testing.io, p, text, .{});
    }

    fn read(t: *Test, p: []const u8) ![]const u8 {
        return fs.readText(t.a(), testing.io, p);
    }

    fn parse(t: *Test, text: []const u8) !Value {
        return json.parse(t.a(), text);
    }

    /// A PreToolUse of agy as its hooks get it (4rtofl/Gasho.Daemon#97's check, agy 1.5.25): `tool` writing `path_`,
    /// in a conversation whose folder is `cwd`.
    fn call(t: *Test, tool: []const u8, path_: []const u8, cwd: []const u8) !Value {
        return json.from(t.a(), .{
            .hookEventName = "PreToolUse",
            .conversationId = "c1",
            .rootConversationId = "c1",
            .cwd = cwd,
            .workspacePaths = @as([]const []const u8, &.{cwd}),
            .toolCall = .{ .id = "call_1", .name = tool, .args = .{ .Path = path_, .Content = "x" } },
            .lastUserInput = "write it",
            .modelName = "gemini-4-neon",
            .stepIdx = 3,
            .artifactDirectoryPath = "/a",
            .transcriptPath = "/t",
        });
    }

    fn decision(t: *Test, input: Value) ![]const u8 {
        const answer = try decide(t.a(), testing.io, input, true);
        return Value.asString(answer.get("decision")).?;
    }

    fn expectDecision(t: *Test, want: []const u8, tool: []const u8, path_: []const u8, cwd: []const u8) !void {
        testing.expectEqualStrings(want, try t.decision(try t.call(tool, path_, cwd))) catch |e| {
            std.debug.print("{s} in {s}\n", .{ path_, cwd });
            return e;
        };
    }

    fn expectJson(t: *Test, want: []const u8, got: Value) !void {
        try testing.expectEqualStrings(want, try json.stringifyAlloc(t.a(), got));
    }
};

fn symlink(target: []const u8, link: []const u8) !void {
    try Dir.cwd().symLink(testing.io, target, link, .{});
}

test "a_write_outside_the_workspace_is_asked_about_and_one_inside_is_left_to_agy" {
    var t: Test = try .init();
    defer t.deinit();
    const work = t.path("work");
    try t.mkdir(t.fmt("{s}/src", .{work}));
    const inside = t.fmt("{s}/src/new.rs", .{work});
    // Inside: a new file, one there already, and a file in a folder not there yet.
    try t.expectDecision("allow", "write_file", inside, work);
    try t.write(inside, "");
    try t.expectDecision("allow", "edit_file", inside, work);
    try t.expectDecision("allow", "write_file", t.fmt("{s}/a/b/c.txt", .{work}), work);
    // Outside: /tmp (where agy asks nothing), beside the workspace, and its parent.
    try t.expectDecision("force_ask", "write_file", "/tmp/agy-check.txt", work);
    try t.expectDecision("force_ask", "write_file", t.path("work2/x.txt"), work);
    try t.expectDecision("force_ask", "edit_file", t.path("x.txt"), work);
    // The reason says why.
    const answer = try decide(t.a(), testing.io, try t.call("write_file", "/tmp/x", work), true);
    try testing.expectEqualStrings(OUTSIDE, Value.asString(answer.get("reason")).?);
}

test "relative_paths_dots_and_links_are_taken_as_the_file_system_takes_them" {
    var t: Test = try .init();
    defer t.deinit();
    const work = t.path("work");
    const out = t.path("out");
    try t.mkdir(work);
    try t.mkdir(out);
    // Relative to cwd: inside, and out of it by `..`.
    try t.expectDecision("allow", "write_file", "src/x.rs", work);
    try t.expectDecision("force_ask", "write_file", "../out/x.txt", work);
    try t.expectDecision("allow", "write_file", "./a/../b.txt", work);
    // An absolute path that leaves the workspace by `..`, also through a folder not there.
    try t.expectDecision("force_ask", "write_file", t.fmt("{s}/../out/x.txt", .{work}), work);
    try t.expectDecision("force_ask", "write_file", t.fmt("{s}/none/../../out/x.txt", .{work}), work);
    // A link inside the workspace that leads out of it, to a folder and to a file.
    try symlink(out, t.fmt("{s}/link", .{work}));
    try t.expectDecision("force_ask", "write_file", t.fmt("{s}/link/x.txt", .{work}), work);
    try t.write(t.fmt("{s}/f.txt", .{out}), "");
    try symlink(t.fmt("{s}/f.txt", .{out}), t.fmt("{s}/f.txt", .{work}));
    try t.expectDecision("force_ask", "edit_file", t.fmt("{s}/f.txt", .{work}), work);
    // A workspace reached through a link is the folder it leads to.
    const other = t.path("alias");
    try symlink(work, other);
    try t.expectDecision("allow", "write_file", t.fmt("{s}/y.txt", .{work}), other);
    // A workspace reached through a link (macOS's temporary folders are under a link): what is written inside it, also
    // by a relative path, by `..` through a folder not there, and as the link names it, is inside.
    const alias = t.path("alias-of-work");
    try symlink(work, alias);
    for ([_][]const u8{ "src/x.rs", "./a/../b.txt", "none/../c.txt" }) |p| try t.expectDecision("allow", "write_file", p, alias);
    const named = t.fmt("{s}/none/../d.txt", .{alias});
    try t.expectDecision("allow", "write_file", named, alias);
    try t.expectDecision("allow", "write_file", named, work);
    try t.expectDecision("force_ask", "write_file", "../out/x.txt", alias);
    // `..` goes up from where a link led, not from the link.
    try t.expectDecision("force_ask", "write_file", t.fmt("{s}/link/../x.txt", .{work}), work);
    // A file URI is a path.
    try t.expectDecision("allow", "write_file", t.fmt("file://{s}/z.txt", .{work}), work);
}

test "the_workspace_is_any_of_its_folders_else_cwd" {
    var t: Test = try .init();
    defer t.deinit();
    const a_ = t.path("a");
    const b = t.path("b");
    try t.mkdir(a_);
    try t.mkdir(b);
    var input = try t.call("write_file", t.fmt("{s}/x", .{b}), a_);
    try testing.expectEqualStrings("force_ask", try t.decision(input));
    try json.put(t.a(), &input, "workspacePaths", try json.from(t.a(), @as([]const []const u8, &.{ a_, b })));
    try testing.expectEqualStrings("allow", try t.decision(input));
    // No workspace folders: cwd is the workspace.
    try json.put(t.a(), &input, "workspacePaths", try t.parse("[]"));
    try testing.expectEqualStrings("force_ask", try t.decision(input));
    const args = input.object.getPtr("toolCall").?.object.getPtr("args").?;
    try json.put(t.a(), args, "Path", .{ .string = t.fmt("{s}/x", .{a_}) });
    try testing.expectEqualStrings("allow", try t.decision(input));
    _ = input.object.orderedRemove("workspacePaths");
    try testing.expectEqualStrings("allow", try t.decision(input));
    // Neither: no file is inside.
    _ = input.object.orderedRemove("cwd");
    try testing.expectEqualStrings("force_ask", try t.decision(input));
}

test "what_cannot_be_read_is_asked_about_in_gasho_and_left_to_agy_outside_it" {
    var t: Test = try .init();
    defer t.deinit();
    var no_path = try t.call("write_file", "", t.dir.path);
    try testing.expectEqualStrings("force_ask", try t.decision(no_path));
    _ = no_path.object.getPtr("toolCall").?.object.getPtr("args").?.object.orderedRemove("Path");
    try testing.expectEqualStrings("force_ask", try t.decision(no_path));
    try testing.expectEqualStrings(NO_PATH, Value.asString((try decide(t.a(), testing.io, no_path, true)).get("reason")).?);
    // A relative path with no cwd.
    var relative = try t.call("write_file", "x.txt", t.dir.path);
    _ = relative.object.orderedRemove("cwd");
    try testing.expectEqualStrings("force_ask", try t.decision(relative));
    // Not JSON (no input).
    try testing.expectEqualStrings("force_ask", Value.asString((try decide(t.a(), testing.io, null, true)).get("decision")).?);
    // In an agy Gasho did not start: allow, whatever it is.
    const allow = "{\"decision\":\"allow\"}";
    try t.expectJson(allow, try decide(t.a(), testing.io, null, false));
    try t.expectJson(allow, try decide(t.a(), testing.io, no_path, false));
    try t.expectJson(allow, try decide(t.a(), testing.io, try t.call("write_file", "/tmp/x", t.dir.path), false));
}

test "the_entry_runs_the_hook_for_the_tools_that_write" {
    var t: Test = try .init();
    defer t.deinit();
    try t.expectJson(
        "{\"PreToolUse\":[{\"matcher\":\"write_file|edit_file\",\"hooks\":[{\"type\":\"command\",\"command\":\"'/h/gasho/current/gasho-daemon' 'antigravity-hook'\",\"timeout\":10}]}]}",
        try hookEntry(t.a(), "/h/gasho/current/gasho-daemon"),
    );
    try testing.expectEqualStrings("/h/.gemini/config/hooks.json", try hooksFile(t.a(), "/h"));
}

test "install_adds_gashos_entry_keeping_the_others_and_uninstall_takes_it_alone_away" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const io = testing.io;
    var why: Why = .{};
    const file = try hooksFile(a, t.dir.path);
    const program = "/h/current/gasho-daemon";
    // No file (nor its folder): written, no backup.
    try testing.expectEqual(Entry.missing, try entryOf(a, null, program));
    try testing.expectEqual(null, (try install(a, io, file, program, false, &why)).written);
    const text = try t.read(file);
    try testing.expectEqual(Entry.installed, try entryOf(a, text, program));
    try testing.expectEqual(Entry.other, try entryOf(a, text, "/other/gasho-daemon"));
    // There already: not written again.
    try testing.expect(try install(a, io, file, program, false, &why) == .kept);
    // The person's own hooks are kept, with the backup of the file as it was.
    const own = try t.parse(
        \\{"mine":{"PreToolUse":[{"matcher":"run_command","hooks":[{"command":"/x/check.sh"}]}]},"gasho":{"PreToolUse":[]}}
    );
    const own_text = try js.stringifyPretty(a, own);
    try t.write(file, own_text);
    const backup = t.fmt("{s}.bak", .{file});
    try testing.expectEqualStrings(backup, (try install(a, io, file, program, false, &why)).written.?);
    try testing.expectEqualStrings(own_text, try t.read(backup));
    var now = try t.parse(try t.read(file));
    try testing.expect(now.get("mine").?.eql(own.get("mine").?));
    try testing.expect(now.get("gasho").?.eql(try hookEntry(a, program)));
    // Uninstall: only Gasho's entry goes; once gone, nothing is written.
    try testing.expect((try uninstall(a, io, file, &why)).written != null);
    now = try t.parse(try t.read(file));
    try testing.expectEqual(1, now.object.count());
    try testing.expect(now.get("mine").?.eql(own.get("mine").?));
    try testing.expect(try uninstall(a, io, file, &why) == .kept);
    try testing.expect(try uninstall(a, io, t.path("none.json"), &why) == .kept);
}

test "an_entry_the_person_turned_off_is_not_written_over_and_an_older_one_is" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const io = testing.io;
    var why: Why = .{};
    const file = t.path("hooks.json");
    var entry = try hookEntry(a, "/old/gasho-daemon");
    try t.write(file, try json.stringifyAlloc(a, try json.from(a, .{ .gasho = entry })));
    // Another program (an older install): written over.
    try testing.expect(try install(a, io, file, "/new/gasho-daemon", false, &why) == .written);
    // Turned off in agy's /hooks: kept as it is.
    try json.put(a, &entry, "enabled", .{ .bool = false });
    const text = try json.stringifyAlloc(a, try json.from(a, .{ .gasho = entry }));
    try t.write(file, text);
    try testing.expect(try install(a, io, file, "/new/gasho-daemon", false, &why) == .turned_off);
    try testing.expectEqualStrings(text, try t.read(file));
    try testing.expectEqual(Entry.turned_off, try entryOf(a, text, "/old/gasho-daemon"));
    // `antigravity-hooks install` puts it back all the same.
    try testing.expect(try install(a, io, file, "/new/gasho-daemon", true, &why) == .written);
    try testing.expectEqual(Entry.installed, try entryOf(a, try t.read(file), "/new/gasho-daemon"));
}

test "a_launch_puts_the_entry_in_saying_so_once_and_not_after_it_was_taken_out_or_turned_off" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const io = testing.io;
    var why: Why = .{};
    const file = t.path("config/hooks.json");
    const state = t.path("state");
    try t.mkdir(state);
    const program = "/h/current/gasho-daemon";
    // The first launch puts it in and says so; the next ones say nothing.
    const said = (try ensure(a, io, file, state, program)).?;
    try testing.expect(std.mem.find(u8, said, "Antigravity の hook を") != null and std.mem.find(u8, said, "に入れました") != null);
    try testing.expectEqual(null, try ensure(a, io, file, state, program));
    // Gone (taken out by hand, or the file removed): put in again.
    fs.removeQuietly(io, file);
    try testing.expect(std.mem.find(u8, (try ensure(a, io, file, state, program)).?, "に入れました") != null);
    // Taken out with `antigravity-hooks uninstall`: left out, and each launch says the hook is off.
    _ = try uninstall(a, io, file, &why);
    const off = t.fmt("{s}/{s}", .{ state, OFF_FILE });
    try t.write(off, "");
    for (0..2) |_| try testing.expect(std.mem.find(u8, (try ensure(a, io, file, state, program)).?, "hook を外している") != null);
    try testing.expectEqual(Entry.missing, try entryOf(a, try t.read(file), program));
    // Turned off in agy: the same.
    fs.removeQuietly(io, off);
    var entry = try hookEntry(a, program);
    try json.put(a, &entry, "enabled", .{ .bool = false });
    try t.write(file, try json.stringifyAlloc(a, try json.from(a, .{ .gasho = entry })));
    try testing.expect(std.mem.find(u8, (try ensure(a, io, file, state, program)).?, "hook を外している") != null);
    // A file that cannot be read: said, and left alone.
    try t.write(file, "[]");
    try testing.expect(std.mem.find(u8, (try ensure(a, io, file, state, program)).?, "入れられませんでした") != null);
    try testing.expectEqualStrings("[]", try t.read(file));
}

test "doctor_tells_the_entry_apart" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const io = testing.io;
    var why: Why = .{};
    const file = t.path("hooks.json");
    const program = "/h/current/gasho-daemon";
    const dir = t.dir.path;
    const Expect = struct {
        fn level(a_: Allocator, f: []const u8, d: []const u8, agy: bool, want: ?Level, hint: bool) !void {
            const got = try check(a_, testing.io, f, d, "/h/current/gasho-daemon", agy);
            if (want) |w| {
                try testing.expectEqual(w, got.?.level);
                try testing.expectEqual(hint, got.?.hint != null);
            } else try testing.expectEqual(null, got);
        }
    };
    // No agy and no entry: nothing to say.
    try Expect.level(a, file, dir, false, null, false);
    try Expect.level(a, file, dir, true, .ok, false);
    _ = try install(a, io, file, program, false, &why);
    try Expect.level(a, file, dir, false, .ok, false);
    _ = try install(a, io, file, "/old/gasho-daemon", false, &why);
    try Expect.level(a, file, dir, true, .warn, true);
    _ = try uninstall(a, io, file, &why);
    try t.write(t.fmt("{s}/{s}", .{ dir, OFF_FILE }), "");
    try Expect.level(a, file, dir, true, .warn, true);
}

test "a_hooks_file_that_is_not_an_object_is_left_alone" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const io = testing.io;
    var why: Why = .{};
    const file = t.path("hooks.json");
    for ([_][]const u8{ "[1]", "{ not json" }) |text| {
        try t.write(file, text);
        try testing.expectError(error.Failed, install(a, io, file, "/p", false, &why));
        try testing.expectError(error.Failed, uninstall(a, io, file, &why));
        try testing.expectEqualStrings(text, try t.read(file));
        try testing.expectEqual(Entry.unreadable, try entryOf(a, text, "/p"));
    }
    // An empty file is taken as no hooks.
    try t.write(file, "");
    try testing.expect(try install(a, io, file, "/p", false, &why) == .written);
}

test "the_hook_of_a_chat_allows_searching_and_reading_the_web_and_denies_every_other_tool" {
    var t: Test = try .init();
    defer t.deinit();
    const a = t.a();
    const web = struct {
        fn call(a_: Allocator, tool: []const u8) !Value {
            return json.from(a_, .{
                .hookEventName = "PreToolUse",
                .cwd = "/chat",
                .toolCall = .{ .id = "call_1", .name = tool, .args = .{ .Url = "https://example.com", .Query = "天気" } },
            });
        }
    };
    try t.expectJson("{\"decision\":\"allow\"}", try decideChat(a, try web.call(a, "search_web")));
    for ([_][]const u8{
        "read_url_content", "run_command",     "read_file", "view_file",        "write_file",       "edit_file", "list_dir",
        "grep_search",      "invoke_subagent", "mcp_tool",  "browser_subagent", "search_web_extra", "",
    }) |tool| {
        const answer = try decideChat(a, try web.call(a, tool));
        try testing.expectEqualStrings("deny", Value.asString(answer.get("decision")).?);
        try testing.expectEqualStrings(CHAT_ONLY, Value.asString(answer.get("reason")).?);
    }
    // Nothing read, or no tool's name: denied.
    for ([_]?Value{ null, try t.parse("{\"toolCall\":{\"name\":3}}"), try t.parse("\"search_web\"") }) |input| {
        try testing.expectEqualStrings("deny", Value.asString((try decideChat(a, input)).get("decision")).?);
    }
}

test "a hooks file that is not UTF-8 is said in Rust's words" {
    var t: Test = try .init();
    defer t.deinit();
    const file = t.path("hooks.json");
    try t.write(file, "\xff\xfe");
    var why: Why = .{};
    try testing.expectError(error.Failed, uninstall(t.a(), testing.io, file, &why));
    try testing.expect(std.mem.endsWith(u8, why.text, ": stream did not contain valid UTF-8"));
}
