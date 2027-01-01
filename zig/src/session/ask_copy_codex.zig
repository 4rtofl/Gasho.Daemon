// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Codex's copy (daemon/ask_copy/codex.rs): `codex exec fork <id>` finds the session by its id from any folder, and
//! --ephemeral keeps the copy out of ~/.codex (its rollout and its row of threads). The question may be a plugin's own,
//! so the copy gets no tool that reads files, runs commands or reaches a server: Codex has no one switch for that, so
//! each is turned off (TOOLS_OFF), and so is each MCP server of the person's by its name.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const ask_copy = @import("ask_copy.zig");
const Job = ask_copy.Job;
const Error = ask_copy.Error;
const collectJob = @import("ask_copy_proc.zig").collectJob;

const MISSING = "Codex が見つかりません（gasho-daemon の GASHO_CODEX_BIN）。";
const NO_LOGIN = "このマシンの Codex にログインしてから、もう一度覗いてください（codex login）。";
const NOTHING = "Codex が何も答えませんでした。";

/// What gives the copy tools, turned off in its config, along with the person's hooks, as Claude Code's are. A Codex
/// that does not know a feature only warns of it.
const TOOLS_OFF = [22][]const u8{
    "features.shell_tool=false",
    "features.unified_exec=false",
    "features.view_image=false",
    "features.apps=false",
    "features.browser_use=false",
    "features.browser_use_external=false",
    "features.computer_use=false",
    "features.in_app_browser=false",
    "features.image_generation=false",
    "features.multi_agent=false",
    "features.multi_agent_v2=false",
    "features.plugins=false",
    "features.remote_plugin=false",
    "features.tool_suggest=false",
    "features.skill_search=false",
    "features.goals=false",
    "features.sleep_tool=false",
    "features.code_mode_host=false",
    "features.hooks=false",
    "agents.enabled=false",
    "tools.experimental_request_user_input.enabled=false",
    "web_search=\"disabled\"",
};

fn toolsOff(a: Allocator, args: *std.ArrayList([]const u8)) Allocator.Error!void {
    for (TOOLS_OFF) |c| try args.appendSlice(a, &.{ "-c", c });
}

/// The names of the MCP servers Codex would start.
fn mcpServers(job: *Job) Error![]const []const u8 {
    const a = job.arena;
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(a, &.{ "mcp", "list", "--json" });
    try toolsOff(a, &args);
    const ended = try collectJob(job, args.items, MISSING);
    if (ended.code != 0) return whyFailed(job, ended.stderr);
    // Not known: the copy would have their tools, so it does not run.
    return try serverNames(a, ended.stdout) orelse {
        const what = "could not read Codex's MCP servers";
        var diag: json.Diagnostic = .{};
        job.failed = .{ .log = if (json.parseWith(a, ended.stdout, &diag)) |_|
            what
        else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => try std.fmt.allocPrint(a, "{s}: {f}", .{ what, diag }),
        } };
        return error.Copy;
    };
}

/// The names in `codex mcp list --json`; null when it is not the list it should be.
fn serverNames(a: Allocator, text: []const u8) Allocator.Error!?[]const []const u8 {
    const v = json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    if (v != .array) return null;
    var names: std.ArrayList([]const u8) = .empty;
    for (v.array.items) |s| {
        if (s != .object) return null;
        try names.append(a, util.strOf(s.get("name")) orelse return null);
    }
    return names.items;
}

/// `s` as a string of JSON, which is one of TOML too.
fn quoted(a: Allocator, s: []const u8) Allocator.Error![]const u8 {
    return json.stringifyAlloc(a, .{ .string = s });
}

pub fn arguments(a: Allocator, prompt: []const u8, session_id: []const u8, model: ?[]const u8, mcp_servers: []const []const u8) Allocator.Error![]const []const u8 {
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(a, &.{
        "exec",
        "fork",
        session_id,
        try ask_copy.asArgument(a, prompt),
        "--ephemeral",
        "--skip-git-repo-check",
        "-c",
        "sandbox_mode=\"read-only\"",
        "-c",
        "approval_policy=\"never\"",
    });
    try toolsOff(a, &args);
    if (mcp_servers.len > 0) {
        // One table, which is merged into the person's: a name may have dots.
        const off = try a.alloc([]const u8, mcp_servers.len);
        for (mcp_servers, off) |name, *o| o.* = try std.fmt.allocPrint(a, "{s}={{enabled=false}}", .{try quoted(a, name)});
        try args.appendSlice(a, &.{ "-c", try std.fmt.allocPrint(a, "mcp_servers={{{s}}}", .{try std.mem.join(a, ",", off)}) });
    }
    if (model) |m| try args.appendSlice(a, &.{ "-c", try std.fmt.allocPrint(a, "model={s}", .{try quoted(a, m)}) });
    return args.items;
}

/// The line of Codex's stderr that says why it failed: the last that says it is an error, else the last.
fn whyOf(stderr: []const u8) ?[]const u8 {
    var last: ?[]const u8 = null;
    var last_error: ?[]const u8 = null;
    var lines = std.mem.splitScalar(u8, stderr, '\n');
    while (lines.next()) |raw| {
        const line = js.trim(raw);
        if (line.len == 0) continue;
        last = line;
        if (std.ascii.findIgnoreCase(line, "error") != null) last_error = line;
    }
    return ask_copy.firstChars(last_error orelse last orelse return null, 200);
}

/// What the person is told when Codex ended with an error.
fn whyFailed(job: *Job, stderr: []const u8) Error {
    const why = whyOf(stderr);
    const said = why orelse "";
    for ([_][]const u8{ "not logged in", "401", "unauthorized" }) |s|
        if (std.ascii.findIgnoreCase(said, s) != null) return job.say(NO_LOGIN);
    return job.notAnswered(why);
}

/// Asks a copy of the session in the copy's folder, and gives its answer (its last message, on stdout).
pub fn ask(job: *Job) Error![]const u8 {
    const servers = try mcpServers(job);
    const args = try arguments(job.arena, job.prompt, job.session_id, job.model, servers);
    // Its stdin is empty: Codex waits for more of the prompt on an open one.
    const ended = try collectJob(job, args, MISSING);
    if (ended.code != 0) return whyFailed(job, ended.stderr);
    const text = js.trim(ended.stdout);
    if (text.len == 0) return job.say(NOTHING);
    return text;
}
