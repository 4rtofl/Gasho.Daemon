// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What this working server has, for the Gasho server's screens (daemon/src/machine.rs): its memory, Claude Code and
//! Codex, whether it can start terminals, and the models as Claude Code's /model picker named them last (models.json,
//! written by the sessions Gasho types into).
//!
//! What is returned is in `arena`.

const std = @import("std");
const builtin = @import("builtin");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const codec = @import("../proto/codec.zig");
const generated = @import("../proto/generated.zig");
const Int = @import("../proto/int.zig").Int;

pub const AgentInfo = generated.AgentInfo;
pub const AgentStatus = generated.AgentStatus;
pub const MachineMemory = generated.MachineMemory;
pub const ModelOption = generated.ModelOption;

const EnvVar = util.EnvVar;

// ---- memory ---------------------------------------------------------------------------------------------------------

/// `str::trim_start` and `trim_end` (Unicode White_Space).
fn isWhite(c: u21) bool {
    return switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

fn trimStart(s: []const u8) []const u8 {
    var view: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (true) {
        const at = view.i;
        const c = view.nextCodepoint() orelse return s[s.len..];
        if (!isWhite(c)) return s[at..];
    }
}

fn trimEnd(s: []const u8) []const u8 {
    var view: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    var end: usize = 0;
    while (view.nextCodepoint()) |c| {
        if (!isWhite(c)) end = view.i;
    }
    return s[0..end];
}

fn trim(s: []const u8) []const u8 {
    return trimEnd(trimStart(s));
}

/// The lines of `str::lines`: without "\n" or "\r\n".
const Lines = struct {
    it: std.mem.SplitIterator(u8, .scalar),

    fn init(text: []const u8) Lines {
        return .{ .it = std.mem.splitScalar(u8, text, '\n') };
    }

    fn next(l: *Lines) ?[]const u8 {
        const line = l.it.next() orelse return null;
        // What ends with "\n" has no line after it.
        if (l.it.index == null) return if (line.len == 0) null else line;
        return std.mem.cutSuffix(u8, line, "\r") orelse line;
    }
};

fn allDigits(s: []const u8) bool {
    if (s.len == 0) return false;
    for (s) |c| if (!std.ascii.isDigit(c)) return false;
    return true;
}

/// `str::parse::<i64>`: digits with a sign before them.
fn parseI64(s: []const u8) ?i64 {
    const digits = if (s.len > 0 and (s[0] == '+' or s[0] == '-')) s[1..] else s;
    if (!allDigits(digits)) return null;
    return std.fmt.parseInt(i64, s, 10) catch null;
}

fn meminfoBytes(text: []const u8, name: []const u8) ?i64 {
    var lines: Lines = .init(text);
    while (lines.next()) |l| {
        var v = std.mem.cutPrefix(u8, l, name) orelse continue;
        v = std.mem.cutPrefix(u8, v, ":") orelse continue;
        v = std.mem.cutSuffix(u8, v, " kB") orelse continue;
        const digits = trimStart(v);
        if (v.len == digits.len or !allDigits(digits)) continue;
        const n = std.fmt.parseInt(i64, digits, 10) catch continue;
        return n *| 1024;
    }
    return null;
}

/// /proc/meminfo: used is MemTotal - MemAvailable. Null without them (a kernel older than 3.14 has no MemAvailable).
pub fn memoryOfMeminfo(text: []const u8) ?MachineMemory {
    const total = meminfoBytes(text, "MemTotal") orelse return null;
    if (total == 0) return null;
    const available = meminfoBytes(text, "MemAvailable") orelse return null;
    return .{ .total = total, .used = @max(total - available, 0) };
}

fn vmPages(text: []const u8, name: []const u8) ?i64 {
    var lines: Lines = .init(text);
    while (lines.next()) |l| {
        var v = std.mem.cutPrefix(u8, l, name) orelse continue;
        v = std.mem.cutPrefix(u8, v, ":") orelse continue;
        var digits = trimStart(v);
        if (v.len == digits.len) continue;
        digits = std.mem.cutSuffix(u8, digits, ".") orelse digits;
        if (!allDigits(digits)) continue;
        return std.fmt.parseInt(i64, digits, 10) catch continue;
    }
    return null;
}

/// The output of macOS's vm_stat: used is what Activity Monitor calls Memory Used (the apps' memory that cannot be
/// purged, wired memory and what the compressor holds).
pub fn memoryOfVmStat(text: []const u8, total: i64) ?MachineMemory {
    const marker = "page size of ";
    const at = std.mem.find(u8, text, marker) orelse return null;
    var rest = text[at + marker.len ..];
    if (std.mem.find(u8, rest, marker)) |next| rest = rest[0..next];
    if (std.mem.find(u8, rest, " bytes")) |end| rest = rest[0..end];
    const page_size = parseI64(rest) orelse return null;
    const anonymous = vmPages(text, "Anonymous pages") orelse return null;
    const purgeable = vmPages(text, "Pages purgeable") orelse return null;
    const wired = vmPages(text, "Pages wired down") orelse return null;
    const compressed = vmPages(text, "Pages occupied by compressor") orelse return null;
    const used = (anonymous -| purgeable +| wired +| compressed) *| page_size;
    if (total <= 0) return null;
    return .{ .total = total, .used = std.math.clamp(used, 0, total) };
}

fn totalMemory() i64 {
    var size: u64 = 0;
    var len: usize = @sizeOf(u64);
    const ok = std.c.sysctlbyname("hw.memsize", &size, &len, null, 0);
    return if (ok == 0) @intCast(size) else 0;
}

/// A file of /proc, whose size is 0: fs.readFile reads by the size, and gives nothing.
fn readStreamed(arena: Allocator, io: Io, path: []const u8) ![]u8 {
    const file = try Io.Dir.cwd().openFile(io, path, .{});
    defer file.close(io);
    var reader = file.readerStreaming(io, &.{});
    return reader.interface.allocRemaining(arena, .limited(1024 * 1024)) catch |e| switch (e) {
        error.ReadFailed => return reader.err.?,
        else => |other| return other,
    };
}

/// This machine's memory now; null when it cannot be told.
pub fn readMemory(arena: Allocator, io: Io) error{ OutOfMemory, Canceled }!?MachineMemory {
    switch (builtin.os.tag) {
        .linux => {
            const text = readStreamed(arena, io, "/proc/meminfo") catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
                else => return null,
            };
            return memoryOfMeminfo(text);
        },
        .macos => {
            var failure: util.RunError = .{};
            const out = util.run(arena, io, "/usr/bin/vm_stat", &.{}, .{ .timeout_ms = 5_000, .own_group = true }, &failure) catch |e| switch (e) {
                error.Failed => return null,
                else => |other| return other,
            };
            return memoryOfVmStat(out, totalMemory());
        },
        else => return null,
    }
}

// ---- the agents -----------------------------------------------------------------------------------------------------

/// accounts.rs `command`: runs an agent's command in a group of its own, for at most 10 s, with the environment its
/// sessions start with (gasho-daemon's own, cleaned: own_clean_env), NO_COLOR=1 and `env`, the default account's: what
/// it says of the login is then the sessions'. Its stdout when it ends with 0, else why not (in `failure`, with
/// error.Failed). The accounts' part is to write it.
fn agentCommand(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    args: []const []const u8,
    env: []const EnvVar,
    failure: *util.RunError,
) util.Error![]const u8 {
    var all = try ownCleanEnv(arena);
    try all.appendSlice(arena, env);
    try all.append(arena, .{ "NO_COLOR", "1" });
    return util.run(arena, io, bin, args, .{
        .timeout_ms = 10_000,
        .max_buffer = 8 * 1024 * 1024,
        .env = all.items,
        .own_group = true,
        .clear_env = true,
    }, failure);
}

/// managed.rs's clean_env of this process's environment: what the sessions start with, nothing else inherited.
pub fn ownCleanEnv(arena: Allocator) Allocator.Error!std.ArrayList(EnvVar) {
    var out: std.ArrayList(EnvVar) = .empty;
    try out.appendSlice(arena, &.{ .{ "TERM", "xterm-256color" }, .{ "COLORTERM", "truecolor" } });
    var lang = false;
    for ([_][:0]const u8{ "HOME", "USER", "LOGNAME", "PATH", "SHELL", "LANG", "LC_ALL", "XDG_RUNTIME_DIR", "TMPDIR" }) |k| {
        const v = util.getenv(k) orelse continue;
        if (v.len == 0) continue;
        if (std.mem.eql(u8, k, "LANG")) lang = true;
        try out.append(arena, .{ k, v });
    }
    if (!lang) try out.append(arena, .{ "LANG", "C.UTF-8" });
    return out;
}

/// `\d+\.\d+\.\d+\S*`, whole.
fn isVersion(s: []const u8) bool {
    const first = std.mem.findScalar(u8, s, '.') orelse return false;
    const second = std.mem.findScalarPos(u8, s, first + 1, '.') orelse return false;
    const c = s[second + 1 ..];
    if (!allDigits(s[0..first]) or !allDigits(s[first + 1 .. second])) return false;
    if (c.len == 0 or !std.ascii.isDigit(c[0])) return false;
    var view: std.unicode.Utf8Iterator = .{ .bytes = c, .i = 0 };
    while (view.nextCodepoint()) |cp| if (isWhite(cp)) return false;
    return true;
}

/// The version on a line such as "2.1.327 (Claude Code)": `^(\d+\.\d+\.\d+\S*)\s+\(Claude Code\)\s*$`.
pub fn claudeVersionOf(output: []const u8) ?[]const u8 {
    var lines: Lines = .init(output);
    while (lines.next()) |l| {
        const v = std.mem.cutSuffix(u8, trimEnd(l), "(Claude Code)") orelse continue;
        const version = trimEnd(v);
        if (version.len < v.len and isVersion(version)) return version;
    }
    return null;
}

/// Claude Code on this machine.
pub const ClaudeInfo = struct {
    status: AgentStatus,
    subscription_type: ?[]const u8 = null,
    version: ?[]const u8 = null,
};

pub const ClaudeAuth = struct { status: AgentStatus, subscription_type: ?[]const u8 = null };

/// What `claude auth status --json` says; it exits with 1 when not logged in, and says so all the same.
pub fn claudeAuthOf(arena: Allocator, stdout: ?[]const u8) Allocator.Error!ClaudeAuth {
    const v = try parsed(arena, stdout orelse return .{ .status = .unknown }) orelse return .{ .status = .unknown };
    const logged_in = json.Value.asBool(v.get("loggedIn")) orelse return .{ .status = .unknown };
    if (!logged_in) return .{ .status = .loginRequired };
    return .{ .status = .available, .subscription_type = json.Value.asString(v.get("subscriptionType")) };
}

fn parsed(arena: Allocator, text: []const u8) Allocator.Error!?json.Value {
    return json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => null,
    };
}

/// accounts.rs `plan_display_name`: the name Claude Code shows for the plan of the claude.ai account it is signed in
/// with (`oauthAccount.planDisplayName` of its .claude.json, "Ultra"), if it keeps one.
fn planDisplayName(arena: Allocator, io: Io, claude_json: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    const text = fs.readText(arena, io, claude_json) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return null,
    };
    const v = try parsed(arena, text) orelse return null;
    const account = v.get("oauthAccount") orelse return null;
    return json.Value.asString(account.get("planDisplayName"));
}

/// accounts.rs `claude_plan`: the shown name in place of `said` for a plan other than "pro".
fn claudePlan(arena: Allocator, said: []const u8, shown: ?[]const u8) Allocator.Error![]const u8 {
    const lower = try std.ascii.allocLowerString(arena, shown orelse return said);
    // accounts.rs `plan_of`.
    if (lower.len == 0 or lower.len > 32 or !std.ascii.isLower(lower[0])) return said;
    for (lower) |b| if (!std.ascii.isLower(b) and !std.ascii.isDigit(b) and b != '_' and b != '-') return said;
    if (std.mem.eql(u8, said, "pro") or std.mem.eql(u8, lower, "pro")) return said;
    return lower;
}

/// Claude Code here, with the login of the account `env` names, whose .claude.json is `claude_json`. Gasho needs it, so
/// one that cannot be run is told as a state not known.
pub fn detectClaude(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    env: []const EnvVar,
    claude_json: []const u8,
) error{ OutOfMemory, Canceled }!ClaudeInfo {
    var failure: util.RunError = .{};
    const version = if (agentCommand(arena, io, bin, &.{"--version"}, env, &failure)) |out|
        claudeVersionOf(out)
    else |e| switch (e) {
        error.Failed => return .{ .status = .unknown },
        else => |other| return other,
    };
    const auth = if (agentCommand(arena, io, bin, &.{ "auth", "status", "--json" }, env, &failure)) |out|
        try claudeAuthOf(arena, out)
    else |e| switch (e) {
        error.Failed => try claudeAuthOf(arena, failure.stdout),
        else => |other| return other,
    };
    var subscription_type: ?[]const u8 = null;
    if (auth.subscription_type) |said| {
        subscription_type = try claudePlan(arena, said, try planDisplayName(arena, io, claude_json));
    }
    return .{ .status = auth.status, .subscription_type = subscription_type, .version = version };
}

/// The version on a line such as "codex-cli 0.170.0": `^codex-cli\s+(\d+\.\d+\.\d+\S*)\s*$`.
pub fn codexVersionOf(output: []const u8) ?[]const u8 {
    var lines: Lines = .init(output);
    while (lines.next()) |l| {
        const v = std.mem.cutPrefix(u8, l, "codex-cli") orelse continue;
        const version = trim(v);
        if (v.len > trimStart(v).len and isVersion(version)) return version;
    }
    return null;
}

/// What a failed `codex login status` says, from its stderr: "Not logged in" asks for a login. It exits with 1 as well
/// when it fails for another reason (settings that cannot be read), which logging in would not mend.
pub fn codexLoginStatusOf(stderr: ?[]const u8) AgentStatus {
    var lines: Lines = .init(stderr orelse return .unknown);
    while (lines.next()) |l| {
        const rest = std.mem.cutPrefix(u8, l, "Not logged in") orelse continue;
        if (trim(rest).len == 0) return .loginRequired;
    }
    return .unknown;
}

/// Codex here, with the login of the account `env` names; null when it is not installed. Its login is told by
/// `codex login status`, which says "Not logged in" on stderr and exits with 1.
pub fn detectCodex(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    env: []const EnvVar,
) error{ OutOfMemory, Canceled }!?AgentInfo {
    var failure: util.RunError = .{};
    const version = if (agentCommand(arena, io, bin, &.{"--version"}, env, &failure)) |out|
        codexVersionOf(out)
    else |e| switch (e) {
        error.Failed => return if (failure.not_found) null else .{ .status = .unknown },
        else => |other| return other,
    };
    const status: AgentStatus = if (agentCommand(arena, io, bin, &.{ "login", "status" }, env, &failure)) |_|
        .available
    else |e| switch (e) {
        error.Failed => codexLoginStatusOf(failure.stderr),
        else => |other| return other,
    };
    return .{ .status = status, .version = version };
}

/// antigravity.rs `agy_version_of`: the first word of three or more numbers with dots between.
fn agyVersionOf(output: []const u8) ?[]const u8 {
    var view: std.unicode.Utf8Iterator = .{ .bytes = output, .i = 0 };
    var start: usize = 0;
    while (true) {
        const at = view.i;
        const c = view.nextCodepoint();
        if (c != null and !isWhite(c.?)) continue;
        const word = output[start..at];
        var parts = std.mem.splitScalar(u8, word, '.');
        var n: usize = 0;
        while (parts.next()) |p| : (n += 1) {
            if (!allDigits(p)) break;
        } else if (n >= 3) return word;
        if (c == null) return null;
        start = view.i;
    }
}

/// Antigravity CLI here; null when it is not installed. `agy --version` does not reach the network (it ends in about
/// 0.14 s, and connects to no proxy), so it is run each time. Its login is told by `agy models`, which exits with 0 once
/// logged in and with 1 when not, but asks Google's servers, so it is run only when `check_login`, when the version
/// changed, or when agy was not found logged in before (4rtofl/Gasho.Daemon#97). `env`: the default account's
/// (accounts.rs), whose login it tells. The version of `before` is compared, not kept.
pub fn detectAntigravity(
    arena: Allocator,
    io: Io,
    bin: []const u8,
    env: []const EnvVar,
    before: ?AgentInfo,
    check_login: bool,
) error{ OutOfMemory, Canceled }!?AgentInfo {
    var failure: util.RunError = .{};
    var version = if (agentCommand(arena, io, bin, &.{"--version"}, env, &failure)) |out|
        agyVersionOf(out)
    else |e| switch (e) {
        error.Failed => return if (failure.not_found) null else .{ .status = .unknown },
        else => |other| return other,
    };
    if (before) |b| {
        if (!check_login and b.status == .available and sameVersion(b.version, version)) {
            return .{ .status = b.status, .version = version };
        }
    }
    const status: AgentStatus = if (agentCommand(arena, io, bin, &.{"models"}, env, &failure)) |_|
        .available
    else |e| switch (e) {
        error.Failed => if (failure.code == 1) .loginRequired else .unknown,
        else => |other| return other,
    };
    // agy may update itself while it runs agy models: its version is read again (--version asks no server).
    if (agentCommand(arena, io, bin, &.{"--version"}, env, &failure)) |out| {
        if (agyVersionOf(out)) |again| version = again;
    } else |e| switch (e) {
        error.Failed => {},
        else => |other| return other,
    }
    return .{ .status = status, .version = version };
}

fn sameVersion(a: ?[]const u8, b: ?[]const u8) bool {
    if (a == null or b == null) return a == null and b == null;
    return std.mem.eql(u8, a.?, b.?);
}

/// Qwen Code here; null when it is not installed. `qwen --version` reads only its own files. Whether it has a model to
/// use is not asked here (it has no command that tells without starting it): a session that starts says so (-32000).
pub fn detectQwen(arena: Allocator, io: Io, bin: []const u8) error{ OutOfMemory, Canceled }!?AgentInfo {
    var failure: util.RunError = .{};
    const out = agentCommand(arena, io, bin, &.{"--version"}, &.{}, &failure) catch |e| switch (e) {
        error.Failed => return if (failure.not_found) null else .{ .status = .unknown },
        else => |other| return other,
    };
    return .{ .status = .available, .version = agyVersionOf(out) };
}

/// codex-acp (codex_acp.rs), when it is found: its version ("2.16.1"), or "" when its `--version` says none.
pub fn detectCodexAcp(arena: Allocator, io: Io, bin: []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    var failure: util.RunError = .{};
    const out = agentCommand(arena, io, bin, &.{"--version"}, &.{}, &failure) catch |e| switch (e) {
        error.Failed => return null,
        else => |other| return other,
    };
    return agyVersionOf(out) orelse "";
}

// ---- programs and terminals ---------------------------------------------------------------------------------------

/// Whether codex-acp is there to be run. Asked before each process of it that reads an account, which would else fall
/// back on Codex's app-server only once it failed.
pub fn codexAcpFound(arena: Allocator, io: Io, bin: []const u8) Allocator.Error!bool {
    return found(arena, io, bin);
}

/// A file (through links) that this user may run (install.rs `executable`).
fn isProgram(arena: Allocator, io: Io, path: []const u8) Allocator.Error!bool {
    const st = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    if (st.kind != .file or std.mem.findScalar(u8, path, 0) != null) return false;
    return std.c.access(try arena.dupeSentinel(u8, path, 0), 1) == 0;
}

/// Whether a program is there to be run: `bin` as a path, or found on PATH.
pub fn found(arena: Allocator, io: Io, bin: []const u8) Allocator.Error!bool {
    if (std.mem.findScalar(u8, bin, '/') != null) return isProgram(arena, io, bin);
    var dirs = std.mem.splitScalar(u8, util.getenv("PATH") orelse return false, ':');
    while (dirs.next()) |dir| {
        if (dir.len == 0) continue;
        if (try isProgram(arena, io, try std.fs.path.join(arena, &.{ dir, bin }))) return true;
    }
    return false;
}

extern "c" fn openpty(
    master: *std.c.fd_t,
    slave: *std.c.fd_t,
    name: ?[*]u8,
    termp: ?*const anyopaque,
    winp: ?*const anyopaque,
) c_int;

/// Whether this machine can open a pseudo-terminal, which the sessions Gasho starts run in.
pub fn terminalWorks() bool {
    var master: std.c.fd_t = 0;
    var slave: std.c.fd_t = 0;
    if (openpty(&master, &slave, null, null, null) != 0) return false;
    _ = std.c.close(master);
    _ = std.c.close(slave);
    return true;
}

// ---- models ---------------------------------------------------------------------------------------------------------

/// models.json in the state folder: the models as Claude Code's /model picker names them, and when they were read.
pub const Models = struct {
    at: Int,
    options: []const ModelOption,
};

/// Null when there is none, or it does not read.
pub fn readModels(arena: Allocator, io: Io, state_dir: []const u8) error{ OutOfMemory, Canceled }!?Models {
    const file = try std.fs.path.join(arena, &.{ state_dir, "models.json" });
    const text = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return null,
    };
    return codec.parse(Models, arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Invalid => null,
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn expectText(want: ?[]const u8, got: ?[]const u8) !void {
    if (want) |w| try testing.expectEqualStrings(w, got.?) else try testing.expectEqual(@as(?[]const u8, null), got);
}

test "meminfo" {
    const m = memoryOfMeminfo("MemTotal:       16000 kB\nMemFree: 1 kB\nMemAvailable:    6000 kB\n").?;
    try testing.expectEqual(@as(i64, 16_384_000), m.total);
    try testing.expectEqual(@as(i64, 10_240_000), m.used);
    try testing.expect(memoryOfMeminfo("MemTotal: 16000 kB\n") == null);
}

test "vm_stat" {
    const text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               10.\nAnonymous pages:                        100.\nPages purgeable:                         10.\nPages wired down:                        20.\nPages occupied by compressor:             5.\n";
    const m = memoryOfVmStat(text, 10_000_000).?;
    try testing.expectEqual(@as(i64, 115 * 16384), m.used);
    try testing.expect(memoryOfVmStat("page size of 16384 bytes\n", 1) == null);
}

test "versions" {
    try expectText("2.1.327", claudeVersionOf("2.1.327 (Claude Code)\n"));
    try expectText("2.1.327-beta.1", claudeVersionOf("2.1.327-beta.1  (Claude Code) \n"));
    try expectText(null, claudeVersionOf("Claude Code 2.1"));
    try expectText("0.170.0", codexVersionOf("codex-cli 0.170.0\n"));
    try expectText(null, codexVersionOf("codex-cli0.170.0"));
    // Not in the Rust tests of machine.rs.
    try expectText("1.2.3", agyVersionOf("agy version 1.2.3\n"));
    try expectText(null, agyVersionOf("1.2 1.2.3-x"));
}

test "auth" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var r = try claudeAuthOf(a, "{\"loggedIn\":true,\"subscriptionType\":\"max\"}");
    try testing.expectEqual(AgentStatus.available, r.status);
    try expectText("max", r.subscription_type);
    r = try claudeAuthOf(a, "{\"loggedIn\":false}");
    try testing.expectEqual(AgentStatus.loginRequired, r.status);
    try expectText(null, r.subscription_type);
    r = try claudeAuthOf(a, "oops");
    try testing.expectEqual(AgentStatus.unknown, r.status);
    try expectText(null, r.subscription_type);
}

test "a meminfo without MemAvailable or MemTotal tells nothing" {
    try testing.expect(memoryOfMeminfo("MemTotal:       16000000 kB\nMemFree:          400000 kB\n") == null);
    try testing.expect(memoryOfMeminfo("MemAvailable:    6000000 kB\n") == null);
    try testing.expect(memoryOfMeminfo("") == null);
}

/// What vm_stat prints, as memory.test.ts has it.
const vm_stat =
    \\Mach Virtual Memory Statistics: (page size of 16384 bytes)
    \\Pages free:                               10000.
    \\Pages active:                            200000.
    \\Pages inactive:                          190000.
    \\Pages speculative:                         5000.
    \\Pages throttled:                              0.
    \\Pages wired down:                         60000.
    \\Pages purgeable:                           4000.
    \\"Translation faults":                 123456789.
    \\File-backed pages:                       150000.
    \\Anonymous pages:                         240000.
    \\Pages stored in compressor:               90000.
    \\Pages occupied by compressor:             30000.
    \\
;

test "a vm_stat that cannot be read tells nothing, and used never passes the total" {
    try testing.expect(memoryOfVmStat("vm_stat: failed", 1024) == null);
    const renamed = try std.mem.replaceOwned(u8, testing.allocator, vm_stat, "Pages wired down", "Wired");
    defer testing.allocator.free(renamed);
    try testing.expect(memoryOfVmStat(renamed, 1024) == null);
    try testing.expect(memoryOfVmStat(vm_stat, 0) == null);
    const m = memoryOfVmStat(vm_stat, 1024).?;
    try testing.expectEqual(@as(i64, 1024), m.total);
    try testing.expectEqual(@as(i64, 1024), m.used);
}

test "the version is read from what codex --version prints" {
    try expectText("0.170.0", codexVersionOf("codex-cli 0.170.0\n"));
    try expectText("0.171.0-alpha.2", codexVersionOf("WARNING: something\ncodex-cli 0.171.0-alpha.2\n"));
    try expectText(null, codexVersionOf("something else 1.2.3\n"));
    try expectText(null, codexVersionOf(""));
}

test "only Not logged in asks for a login; another failure of the command is not known" {
    try testing.expectEqual(AgentStatus.loginRequired, codexLoginStatusOf("Not logged in\n"));
    try testing.expectEqual(AgentStatus.loginRequired, codexLoginStatusOf("WARNING: no aliases\nNot logged in\n"));
    try testing.expectEqual(AgentStatus.unknown, codexLoginStatusOf("Error loading configuration: CODEX_HOME points to /x\n"));
    // Stopped: it said nothing.
    try testing.expectEqual(AgentStatus.unknown, codexLoginStatusOf(""));
    try testing.expectEqual(AgentStatus.unknown, codexLoginStatusOf(null));
}

test "auth status keeps only login and a reported subscription type" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const Case = struct { bool, ?[]const u8, AgentStatus, ?[]const u8 };
    for ([_]Case{
        .{ true, "\"pro\"", .available, "pro" },
        .{ true, "\"max\"", .available, "max" },
        .{ true, "null", .available, null },
        .{ true, null, .available, null },
        .{ false, "\"pro\"", .loginRequired, null },
    }) |c| {
        const kind = if (c[1]) |t| try std.fmt.allocPrint(a, ",\"subscriptionType\":{s}", .{t}) else "";
        const text = try std.fmt.allocPrint(a, "{{\"loggedIn\":{},\"authMethod\":\"claude.ai\",\"email\":\"someone@example.com\",\"orgName\":\"組織\"{s}}}", .{ c[0], kind });
        const r = try claudeAuthOf(a, text);
        try testing.expectEqual(c[2], r.status);
        try expectText(c[3], r.subscription_type);
    }
    for ([_]?[]const u8{ "{}", "not json", null }) |text| {
        const r = try claudeAuthOf(a, text);
        try testing.expectEqual(AgentStatus.unknown, r.status);
        try expectText(null, r.subscription_type);
    }
}

// Not in the Rust tests of machine.rs.
test "the plan, the models, the programs and the terminal" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gasho-machine-");
    defer dir.deinit();

    const claude_json = try dir.join(a, ".claude.json");
    try expectText(null, try planDisplayName(a, io, claude_json));
    try fs.write(io, claude_json, "{\"oauthAccount\":{\"planDisplayName\":\"Ultra\"}}", .{});
    try expectText("Ultra", try planDisplayName(a, io, claude_json));
    try testing.expectEqualStrings("ultra", try claudePlan(a, "max", "Ultra"));
    try testing.expectEqualStrings("pro", try claudePlan(a, "pro", "Ultra"));
    try testing.expectEqualStrings("max", try claudePlan(a, "max", "Claude Max"));

    try testing.expect(try readModels(a, io, dir.path) == null);
    try fs.write(io, try dir.join(a, "models.json"), "{\"at\":5.4,\"options\":[{\"id\":\"opus\",\"name\":\"Opus\"}],\"more\":1}", .{});
    const m = (try readModels(a, io, dir.path)).?;
    try testing.expectEqual(@as(i64, 5), m.at);
    try testing.expectEqualStrings("Opus", m.options[0].name);

    try testing.expect(try found(a, io, "sh"));
    try testing.expect(try found(a, io, "/bin/sh"));
    try testing.expect(!try found(a, io, "/bin"));
    try testing.expect(!try codexAcpFound(a, io, claude_json));
    try testing.expect(terminalWorks());
    if (builtin.os.tag == .linux) try testing.expect((try readMemory(a, io)).?.total > 0);
}
