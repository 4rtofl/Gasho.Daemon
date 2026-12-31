// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Claude Code's copy (daemon/ask_copy/claude.rs): `claude -p --resume <id> --fork-session` looks for the transcript
//! among those of the folder it runs in, so a link to the session's transcript is put in the copy's folder of
//! ~/.claude/projects/. --no-session-persistence keeps the copy's own transcript from being written, and `--tools ""`
//! takes its tools away: it carries on the session's conversation, and could otherwise go on with its work.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const history = @import("history.zig");
const transcript = @import("transcript.zig");
const ask_copy = @import("ask_copy.zig");
const Job = ask_copy.Job;
const Error = ask_copy.Error;
const collectJob = @import("ask_copy_proc.zig").collectJob;

const MISSING = "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。";
const NO_TRANSCRIPT = "このセッションの会話の記録が見つかりません。";
const NO_LOGIN =
    "このマシンの Claude Code にログインしてから、もう一度覗いてください（claude を開いて /login）。";
const NOTHING = "Claude Code が何も答えませんでした。";

/// How much of the end of the transcript is read for its model: it can be hundreds of MB.
const TAIL_BYTES: u64 = 256 * 1024;

fn isFile(io: Io, path: []const u8) bool {
    const st = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return st.kind == .file;
}

/// The transcript of the session: where the folder's name says, else in any folder of projects/ (Claude Code shortens
/// the name of a long path).
fn transcriptOf(job: *Job) Allocator.Error!?[]const u8 {
    const a = job.arena;
    const usual = try std.fmt.allocPrint(a, "{s}/projects/{s}/{s}.jsonl", .{ job.claude_dir, try history.projectDirName(a, job.cwd), job.session_id });
    if (isFile(job.io, usual)) return usual;
    return transcript.findTranscript(a, job.io, job.claude_dir, job.session_id) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Canceled => null,
    };
}

/// The model of the transcript's last reply (`message.model`), null when its end has none.
fn lastModel(job: *Job, file: []const u8) Error!?[]const u8 {
    const what = "could not read the transcript of a session";
    const st = Io.Dir.cwd().statFile(job.io, file, .{}) catch |e| return job.logged(what, e);
    const start = st.size -| TAIL_BYTES;
    const tail = history.readRange(job.arena, job.io, file, start, st.size - start) catch |e| return job.logged(what, e);
    const text = try util.utf8Lossy(job.arena, tail);
    var lines = std.mem.splitBackwardsScalar(u8, text, '\n');
    while (lines.next()) |line| {
        if (std.mem.find(u8, line, "\"assistant\"") == null or std.mem.find(u8, line, "\"model\"") == null) continue;
        const m = json.parse(job.arena, line) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => continue,
        };
        const kind = util.strOf(m.get("type")) orelse continue;
        if (!std.mem.eql(u8, kind, "assistant")) continue;
        const message = m.get("message") orelse continue;
        // "<synthetic>": a message Claude Code wrote itself (an error, an interruption), not a model's.
        const model = util.strOf(message.get("model")) orelse continue;
        if (ask_copy.isModel(model)) return model;
    }
    return null;
}

/// Claude Code's arguments: the copy of the session, without tools, hooks, MCP servers, skills or a saved session, so
/// that it only answers.
fn arguments(a: Allocator, prompt: []const u8, session_id: []const u8, model: ?[]const u8, effort: []const u8) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(a, &.{ "-p", try ask_copy.asArgument(a, prompt), "--resume", session_id, "--fork-session", "--no-session-persistence", "--tools", "" });
    if (model) |m| try args.appendSlice(a, &.{ "--model", m });
    try args.appendSlice(a, &.{
        "--effort",
        effort,
        "--output-format",
        "json",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--settings",
        "{\"disableAllHooks\":true}",
    });
    return args.items;
}

/// Whether Claude Code says to log in ("Not logged in · Please run /login"): asking again does not help.
fn asksForLogin(why: []const u8) bool {
    var at: usize = 0;
    while (std.mem.findPos(u8, why, at, "/login")) |i| {
        at = i + "/login".len;
        if (at == why.len or !(std.ascii.isAlphanumeric(why[at]) or why[at] == '_')) return true;
    }
    return false;
}

fn failed(job: *Job, why: ?[]const u8) Error {
    if (why) |w| if (asksForLogin(w)) return job.say(NO_LOGIN);
    return job.notAnswered(why);
}

/// Asks a copy of the session in the copy's folder, and gives its answer.
pub fn ask(job: *Job) Error![]const u8 {
    const a = job.arena;
    const found = try transcriptOf(job) orelse return job.say(NO_TRANSCRIPT);
    const model = job.model orelse try lastModel(job, found);
    const project = try ask_copy.projectOf(a, job.dir, job.claude_dir);
    job.left.claude_project = project;
    try job.mark();
    const link = try std.fmt.allocPrint(a, "{s}/{s}.jsonl", .{ project, job.session_id });
    const what = "could not link the transcript of a session";
    Io.Dir.cwd().createDir(job.io, project, .fromMode(0o777)) catch |e| return job.logged(what, e);
    Io.Dir.cwd().symLink(job.io, found, link, .{}) catch |e| return job.logged(what, e);

    const args = try arguments(a, job.prompt, job.session_id, model, job.effort);
    const ended = try collectJob(job, args, MISSING);
    // A Claude Code that fails (not logged in, a usage limit) exits with 1 and says why in its JSON on stdout.
    const parsed: ?json.Value = json.parse(a, ended.stdout) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => null,
    };
    const out = out: {
        if (parsed) |v| if (v == .object) break :out v;
        return failed(job, ask_copy.firstLine(ended.stderr) orelse ask_copy.firstLine(ended.stdout));
    };
    const text = js.trim(util.strOf(out.get("result")) orelse "");
    const is_error = if (out.get("is_error")) |v| v == .bool and v.bool else false;
    if (is_error or ended.code != 0) return failed(job, ask_copy.firstLine(text) orelse ask_copy.firstLine(ended.stderr));
    if (text.len == 0) return job.say(NOTHING);
    return text;
}
