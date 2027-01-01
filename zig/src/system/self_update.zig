// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Updating gasho-daemon from Gasho (self_update.rs; daemon.update). Each version is installed in a folder of its own
//! (Layout in install.zig) and the service runs the one `current` links to. An update installs the new version beside the
//! running one, runs it once to see that it starts, waits for the inputs still to be typed into sessions, writes the
//! update and its trial, switches `current` (switchOnTrial), and ends with update_exit_code; the service manager starts
//! the new version. Until the switch nothing changes, so a failed update leaves the running version as it was.
//!
//! The new version is on trial until it has been up for a while and its check passed (confirm). One that ends before that
//! is taken back at its next start, which it makes itself (startOnTrial): it switches `current` to the version before and
//! ends, for the service to start that one. Why a version on trial ended goes to last-error.json (recordFailure).
//!
//! The files (update.json, trial.json, rollback.json, last-error.json), the folders and the link are those of the
//! TypeScript gasho-daemon: either goes back to the other, and either takes the other's trial.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const logfile = @import("../base/log.zig");
const log = logfile.log;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const protocol = @import("../proto/protocol.zig");
const int = @import("../proto/int.zig");
const install = @import("install.zig");
const release = @import("release.zig");
const installer = @import("installer.zig");
const setup = @import("setup.zig");
const Install = install.Install;
const Layout = install.Layout;
const Step = protocol.DaemonUpdateStep;

/// How gasho-daemon ends to be started again as another version (EX_TEMPFAIL: the service manager restarts it).
pub const update_exit_code: u8 = 75;
const check_timeout_ms = 60_000;
/// After the switch: time for the last step to reach the Gasho server before the process ends.
const exit_delay: Io.Duration = .fromMilliseconds(500);
/// How long a version started by an update is on trial, as the Gasho server's (GASHO_DAEMON_PROBATION_MS).
pub const trial_ms_default: i64 = 60_000;
/// The longest trial, as the Gasho server takes it.
pub const trial_max_ms: i64 = 3_600_000;
/// How long a version that went back by itself is told about.
const rollback_shown_ms: i64 = 7 * 24 * 3_600_000;
/// Why a version on trial ended, when it did not record it.
const ended_unconfirmed = "起動したあと、確かめが済む前に止まりました。";

/// How long a version started by an update is on trial: GASHO_DAEMON_PROBATION_MS rounded, when it is one up to
/// trial_max_ms, else trial_ms_default.
pub fn trialMsOf(value: ?[]const u8) i64 {
    const v = value orelse return trial_ms_default;
    if (v.len == 0) return trial_ms_default;
    const n = int.fromF64(jsNumber(v) orelse return trial_ms_default) orelse return trial_ms_default;
    return if (n > 0 and n <= trial_max_ms) n else trial_ms_default;
}

/// `Number(text)` for a decimal number: blank is 0, anything else not a number is NaN (null).
fn jsNumber(text: []const u8) ?f64 {
    const t = js.trim(text);
    if (t.len == 0) return 0;
    if (std.mem.eql(u8, t, "Infinity") or std.mem.eql(u8, t, "+Infinity")) return std.math.inf(f64);
    if (std.mem.eql(u8, t, "-Infinity")) return -std.math.inf(f64);
    for (t) |b| if (!(std.ascii.isDigit(b) or b == '.' or b == 'e' or b == 'E' or b == '+' or b == '-')) return null;
    return std.fmt.parseFloat(f64, t) catch null;
}

/// The last update, kept beside the versions (the version to go back to), or the last one that went back by itself.
pub const UpdateRecord = struct {
    from: []const u8,
    to: []const u8,
    at: i64,
    @"error": ?[]const u8 = null,
};

/// An update on trial: the version it came from and went to, and how many times the new one was started.
pub const Trial = struct {
    from: []const u8,
    to: []const u8,
    at: i64,
    starts: i64,
};

/// Node.js, for the service's PATH and to run the TypeScript gasho-daemon: the first `node` on PATH.
pub fn nodeOf(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    return try which(arena, io, "node") orelse "node";
}

/// The first `name` on PATH that may be run.
pub fn which(arena: Allocator, io: Io, name: []const u8) Allocator.Error!?[]const u8 {
    const path = util.getenv("PATH") orelse return null;
    var dirs = std.mem.splitScalar(u8, path, ':');
    while (dirs.next()) |d| {
        if (d.len == 0) continue;
        const file = try install.join(arena, &.{ d, name });
        if (isFile(io, file) and install.executable(file)) return file;
    }
    return null;
}

pub fn isFile(io: Io, file: []const u8) bool {
    const stat = Dir.cwd().statFile(io, file, .{}) catch return false;
    return stat.kind == .file;
}

/// `Date.now().toString(36)`.
pub fn base36(arena: Allocator, value: u64) Allocator.Error![]const u8 {
    var buf: [64]u8 = undefined;
    var n = value;
    var i: usize = buf.len;
    while (true) {
        i -= 1;
        buf[i] = "0123456789abcdefghijklmnopqrstuvwxyz"[@intCast(n % 36)];
        n /= 36;
        if (n == 0) break;
    }
    return arena.dupe(u8, buf[i..]);
}

/// A hidden folder of `versions` to put `version` together in, before it is renamed into place (prune removes one an
/// install left).
pub fn stagingDir(arena: Allocator, layout: Layout, version: []const u8) Allocator.Error![]const u8 {
    const name = try std.fmt.allocPrint(arena, ".{s}-{d}-{s}", .{ version, std.c.getpid(), try base36(arena, @intCast(@max(util.nowMs(), 0))) });
    return install.join(arena, &.{ layout.versions, name });
}

/// Whether `version` comes from the releases: 1.x.
pub fn fromReleases(version: []const u8) bool {
    var parts = std.mem.splitScalar(u8, version, '.');
    return std.mem.eql(u8, parts.first(), "1");
}

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// Installs `version` of gasho-daemon in its folder of `versions` from the releases at `releases`, unless it is there.
/// The tarball is downloaded and unpacked beside the versions in hidden places (removed whatever happens), checked, and
/// renamed into place, so that a folder of `versions` is always a whole install.
pub fn installVersion(arena: Allocator, io: Io, layout: Layout, version: []const u8, node: []const u8, releases: []const u8, why: *Why) Error![]const u8 {
    const dir = try install.versionDir(arena, layout, version);
    if (try install.programIn(arena, io, dir, node) != null) return dir;
    if (!fromReleases(version)) {
        if (std.mem.startsWith(u8, version, "0.")) return why.fail(arena, "gasho-daemon {s} は TS 版（npm の 0.x）で、この working server に入っていないので、Gasho からは入れられません。TS 版へは、入っている版（前の版）にだけ戻せます。", .{version});
        return why.fail(arena, "gasho-daemon {s} は 1.x ではないので、この版からは更新できません。", .{version});
    }
    const manifest = try release.manifest(arena, io, releases, version, why);
    const machine = install.machine();
    const asset = manifest.platforms.get(machine) orelse
        return why.fail(arena, "gasho-daemon {s} には、このマシン（{s}）のものがありません。", .{ version, machine });
    Dir.cwd().createDirPath(io, layout.versions) catch |e| return why.fail(arena, "{s}: {s}", .{ layout.versions, try osError(arena, e) });
    const staged = try stagingDir(arena, layout, version);
    const tarball = try std.fmt.allocPrint(arena, "{s}.tar.gz", .{staged});
    const url = try release.assetUrl(arena, releases, version, asset);
    defer {
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        fs.removeQuietly(io, tarball);
        Dir.cwd().deleteTree(io, staged) catch {};
    }
    try release.download(arena, io, url, asset, tarball, why);
    Dir.cwd().createDir(io, staged, .default_dir) catch |e| return why.fail(arena, "{s}: {s}", .{ staged, try osError(arena, e) });
    try release.unpack(arena, io, tarball, staged, why);
    return installer.finishVersion(arena, io, layout, version, staged, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => return why.fail(arena, "gasho-daemon {s} の tarball に、gasho-daemon・gasho-terminal-host・claude-plugin/ がそろっていません。", .{version}),
    };
}

/// Runs the installed version once as the service would, with `version`, which loads all of it, and checks that it says
/// it is `version`.
pub fn checkVersion(arena: Allocator, io: Io, dir: []const u8, version: []const u8, node: []const u8, why: *Why) Error!void {
    const argv = try install.programIn(arena, io, dir, node) orelse
        try arena.dupe([]const u8, &.{ node, try install.cliIn(arena, dir) });
    var args: std.ArrayList([]const u8) = .empty;
    try args.appendSlice(arena, argv[1..]);
    try args.append(arena, "version");
    var failure: util.RunError = .{};
    const out = util.run(arena, io, argv[0], args.items, .{ .cwd = dir, .timeout_ms = check_timeout_ms, .max_buffer = 16 * 1024 * 1024 }, &failure) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            const text = try std.fmt.allocPrint(arena, "{s}\n{s}", .{ failure.stderr, failure.stdout });
            const said = lastLines(js.trim(text), 5);
            const reason: []const u8 = if (failure.killed)
                "時間がかかりすぎたので止めました"
            else if (said.len == 0)
                failure.message
            else
                said;
            return why.fail(arena, "入れた gasho-daemon {s} が起動しませんでした：{s}", .{ version, reason });
        },
    };
    const trimmed = js.trim(out);
    const last_line = if (std.mem.findScalarLast(u8, trimmed, '\n')) |i| trimmed[i + 1 ..] else trimmed;
    var said = js.trim(last_line);
    if (!std.mem.eql(u8, said, version)) {
        if (said.len == 0) said = "不明な版";
        return why.fail(arena, "入れた gasho-daemon が {s} ではなく {s} でした。", .{ version, said });
    }
}

/// The last `n` lines of `text`.
fn lastLines(text: []const u8, n: usize) []const u8 {
    var at = text.len;
    var left = n;
    while (std.mem.findScalarLast(u8, text[0..at], '\n')) |i| {
        left -= 1;
        if (left == 0) return text[i + 1 ..];
        at = i;
    }
    return text;
}

/// Points `current` at `version`, at once: the link is made aside and renamed over the old one.
pub fn switchTo(arena: Allocator, io: Io, layout: Layout, version: []const u8) !void {
    try Dir.cwd().createDirPath(io, layout.root);
    const tmp = try std.fmt.allocPrint(arena, "{s}.{d}", .{ layout.current, std.c.getpid() });
    fs.removeQuietly(io, tmp);
    const target = try install.join(arena, &.{ std.fs.path.basename(layout.versions), version });
    try Dir.cwd().symLink(io, target, tmp, .{});
    try fs.rename(io, tmp, layout.current);
}

/// The version `current` links to, if it links to one.
pub fn currentVersion(arena: Allocator, io: Io, layout: Layout) Allocator.Error!?[]const u8 {
    var buf: [Dir.max_path_bytes]u8 = undefined;
    const n = Dir.cwd().readLink(io, layout.current, &buf) catch return null;
    const name = std.fs.path.basename(buf[0..n]);
    if (!install.isVersion(name)) return null;
    return try arena.dupe(u8, name);
}

/// The names in a folder; none when it cannot be read.
fn namesIn(arena: Allocator, io: Io, path: []const u8) Allocator.Error![]const []const u8 {
    var names: std.ArrayList([]const u8) = .empty;
    var dir = Dir.cwd().openDir(io, path, .{ .iterate = true }) catch return names.items;
    defer dir.close(io);
    var it = dir.iterate();
    while (it.next(io) catch null) |e| try names.append(arena, try arena.dupe(u8, e.name));
    return names.items;
}

/// The versions installed in `versions`, oldest first.
pub fn installedVersions(arena: Allocator, io: Io, layout: Layout, node: []const u8) Allocator.Error![]const []const u8 {
    var found: std.ArrayList([]const u8) = .empty;
    for (try namesIn(arena, io, layout.versions)) |n| {
        if (install.isVersion(n) and try install.programIn(arena, io, try install.versionDir(arena, layout, n), node) != null)
            try found.append(arena, n);
    }
    std.mem.sort([]const u8, found.items, {}, struct {
        fn less(_: void, a: []const u8, b: []const u8) bool {
            return compareVersions(a, b) == .lt;
        }
    }.less);
    return found.items;
}

pub fn compareVersions(a: []const u8, b: []const u8) std.math.Order {
    var pa = std.mem.splitScalar(u8, a, '.');
    var pb = std.mem.splitScalar(u8, b, '.');
    for (0..3) |_| {
        const x: f64 = if (pa.next()) |p| std.fmt.parseFloat(f64, p) catch std.math.nan(f64) else 0;
        const y: f64 = if (pb.next()) |p| std.fmt.parseFloat(f64, p) catch std.math.nan(f64) else 0;
        const d = x - y;
        if (d != 0 and !std.math.isNan(d)) return if (d < 0) .lt else .gt;
    }
    return .eq;
}

fn readJson(arena: Allocator, io: Io, file: []const u8) ?json.Value {
    const text = fs.readText(arena, io, file) catch return null;
    return json.parse(arena, text) catch null;
}

pub fn readRecord(arena: Allocator, io: Io, file: []const u8) ?UpdateRecord {
    const r = readJson(arena, io, file) orelse return null;
    return .{
        .from = json.Value.asString(r.get("from")) orelse return null,
        .to = json.Value.asString(r.get("to")) orelse return null,
        .at = int.fromJson(r.get("at") orelse return null) orelse return null,
        .@"error" = json.Value.asString(r.get("error")),
    };
}

/// Written aside and renamed over the file, so that it is never read half written, and stays as it was when this fails.
pub fn writeWhole(arena: Allocator, io: Io, file: []const u8, text: []const u8) !void {
    try fs.replace(io, file, try fs.tmpWithPid(arena, file), text, .{ .mode = 0o666 });
}

fn writeJson(arena: Allocator, io: Io, file: []const u8, value: anytype) !void {
    const text = try std.fmt.allocPrint(arena, "{s}\n", .{try js.stringifyPretty(arena, try json.from(arena, value))});
    try writeWhole(arena, io, file, text);
}

pub fn readTrial(arena: Allocator, io: Io, file: []const u8) ?Trial {
    const t = readJson(arena, io, file) orelse return null;
    const from = json.Value.asString(t.get("from")) orelse return null;
    const to = json.Value.asString(t.get("to")) orelse return null;
    if (!install.isVersion(from) or !install.isVersion(to)) return null;
    return .{
        .from = from,
        .to = to,
        .at = if (t.get("at")) |v| int.fromJson(v) orelse 0 else 0,
        .starts = if (t.get("starts")) |v| int.fromJson(v) orelse 0 else 0,
    };
}

/// Starts the trial of `to`: written before `current` is switched, so that the new version's starts are counted.
pub fn beginTrial(arena: Allocator, io: Io, layout: Layout, from: []const u8, to: []const u8, now: i64) !void {
    try Dir.cwd().createDirPath(io, layout.root);
    fs.removeQuietly(io, layout.last_error_file);
    try writeJson(arena, io, layout.trial_file, Trial{ .from = from, .to = to, .at = now, .starts = 0 });
    try switchTo(arena, io, layout, to);
}

/// update.json and trial.json as they were before an update, to put them back when it fails.
pub const Records = struct {
    before: [2]struct { file: []const u8, text: anyerror![]const u8 },

    fn of(arena: Allocator, io: Io, layout: Layout) Records {
        var r: Records = undefined;
        for ([_][]const u8{ layout.update_file, layout.trial_file }, 0..) |f, i| {
            r.before[i] = .{ .file = f, .text = fs.readFile(arena, io, f) };
        }
        return r;
    }

    /// As well as it can: one that cannot be written stays as the update left it, for a version that `current` does not
    /// link to (StartPlan.drop_trial).
    pub fn putBack(r: Records, arena: Allocator, io: Io) void {
        for (r.before) |b| {
            if (b.text) |text| {
                writeWhole(arena, io, b.file, text) catch {};
            } else |e| if (e == error.FileNotFound) fs.removeQuietly(io, b.file);
        }
    }
};

/// Notes that `current` goes from one version to another: the new one can go back to the old one.
pub fn recordUpdate(arena: Allocator, io: Io, layout: Layout, from: []const u8, to: []const u8) !void {
    try writeJson(arena, io, layout.update_file, .{ .from = from, .to = to, .at = util.nowMs() });
}

/// Goes from one version to another, on trial. All is written before `current` is switched; when something cannot be
/// written, `current` stays, and the records are put back. Returns the records before, for a failure of what follows.
pub fn switchOnTrial(arena: Allocator, io: Io, layout: Layout, from: []const u8, to: []const u8, now: i64) !Records {
    try Dir.cwd().createDirPath(io, layout.root);
    const before: Records = .of(arena, io, layout);
    errdefer before.putBack(arena, io);
    try recordUpdate(arena, io, layout, from, to);
    try beginTrial(arena, io, layout, from, to, now);
    return before;
}

/// What gasho-daemon run as the service does first, by the trial on record and the version `current` links to.
pub const StartPlan = union(enum) {
    /// No trial, or a trial of `current` that is not this version (started by hand): start.
    start,
    /// A trial of another version than `current`: forget it, start.
    drop_trial,
    /// The first start of this version on trial: count it, then start.
    try_: Trial,
    /// This version on trial started before and ended without being confirmed: go back to the version before.
    rollback: Trial,
};

pub fn planStart(trial: ?Trial, current: ?[]const u8, version: []const u8) StartPlan {
    const t = trial orelse return .start;
    if (current == null or !std.mem.eql(u8, t.to, current.?)) return .drop_trial;
    if (!std.mem.eql(u8, t.to, version)) return .start;
    if (t.starts >= 1) return .{ .rollback = t };
    return .{ .try_ = t };
}

/// What gasho-daemon `run`, as the service, does before anything else: counts its start when it is on trial, or takes it
/// back when it started before and was not confirmed: `current` goes back to the version before, with why (rollback.json).
/// Returns the version it went back to; the process then ends with update_exit_code. Nothing here may fail the start.
pub fn startOnTrial(arena: Allocator, io: Io, layout: Layout, version: []const u8, now: i64) Allocator.Error!?[]const u8 {
    const plan = planStart(readTrial(arena, io, layout.trial_file), try currentVersion(arena, io, layout), version);
    const trial = switch (plan) {
        .start => return null,
        .drop_trial => {
            fs.removeQuietly(io, layout.trial_file);
            return null;
        },
        .try_ => |t| {
            var counted = t;
            counted.starts = t.starts + 1;
            writeJson(arena, io, layout.trial_file, counted) catch |e| log("could not count the start on trial: {s}", .{try osError(arena, e)});
            return null;
        },
        .rollback => |t| t,
    };
    const from = trial.from;
    const to = trial.to;
    // Only whether it is there: the Node.js named does not matter.
    if (try install.programIn(arena, io, try install.versionDir(arena, layout, from), "node") == null) {
        log("{s} did not start well, but {s} is not installed any more; staying with {s}", .{ to, from, to });
        fs.removeQuietly(io, layout.trial_file);
        return null;
    }
    const recorded = if (readJson(arena, io, layout.last_error_file)) |l| json.Value.asString(l.get("message")) else null;
    const why_text: []const u8 = if (recorded) |m| (if (m.len > 0) m else ended_unconfirmed) else ended_unconfirmed;
    switchTo(arena, io, layout, from) catch |e| {
        log("{s} did not start well, but could not go back to {s}: {s}", .{ to, from, try osError(arena, e) });
        return null;
    };
    writeJson(arena, io, layout.rollback_file, .{ .from = to, .to = from, .@"error" = why_text, .at = now }) catch |e|
        log("could not write {s}: {s}", .{ layout.rollback_file, try osError(arena, e) });
    fs.removeQuietly(io, layout.trial_file);
    fs.removeQuietly(io, layout.last_error_file);
    log("{s} did not start well; went back to {s}: {s}", .{ to, from, why_text });
    return from;
}

/// A stop of `version` on trial is not a failure: its next start tries it again.
pub fn stoppedOnTrial(arena: Allocator, io: Io, layout: Layout, version: []const u8) void {
    var trial = readTrial(arena, io, layout.trial_file) orelse return;
    if (!std.mem.eql(u8, trial.to, version) or trial.starts == 0) return;
    trial.starts = 0;
    // When it cannot be written, the next start goes back: better than not starting at all.
    writeJson(arena, io, layout.trial_file, trial) catch {};
}

/// On trial, why `version` is ending: its next start goes back to the version before, with it. Only for the trial
/// startOnTrial counted.
pub fn recordFailure(arena: Allocator, io: Io, layout: Layout, version: []const u8, message: []const u8, now: i64) void {
    const trial = readTrial(arena, io, layout.trial_file) orelse return;
    if (!std.mem.eql(u8, trial.to, version) or trial.starts == 0) return;
    // 2000 UTF-16 units; a pair cut in half becomes U+FFFD.
    var units: usize = 0;
    var i: usize = 0;
    var half = false;
    while (i < message.len and units < 2000) {
        const n = std.unicode.utf8ByteSequenceLength(message[i]) catch 1;
        const u: usize = if (n == 4) 2 else 1;
        if (units + u > 2000) {
            half = true;
            break;
        }
        units += u;
        i += n;
    }
    const kept = std.fmt.allocPrint(arena, "{s}{s}", .{ message[0..@min(i, message.len)], if (half) "\u{fffd}" else "" }) catch return;
    // When it cannot be written, the next start goes back all the same, without saying why.
    writeJson(arena, io, layout.last_error_file, .{ .message = kept, .at = now }) catch {};
}

/// The versions that running processes use: a session's terminal runs from the folder of the version that started it, and
/// gasho-daemon itself from its own.
pub fn versionsIn(arena: Allocator, io: Io, layout: Layout, processes: []const u8) Allocator.Error!std.array_hash_map.String(void) {
    var used: std.array_hash_map.String(void) = .empty;
    for (try install.versionsDirs(arena, io, layout)) |dir| {
        const prefix = try std.fmt.allocPrint(arena, "{s}/", .{dir});
        var lines = std.mem.splitScalar(u8, processes, '\n');
        while (lines.next()) |line| {
            var from: usize = 0;
            while (std.mem.findPos(u8, line, from, prefix)) |at| {
                const start = at + prefix.len;
                var parts = std.mem.splitScalar(u8, line[start..], '/');
                const v = parts.first();
                if (install.isVersion(v)) try used.put(arena, v, {});
                from = start;
            }
        }
    }
    return used;
}

fn listProcesses(arena: Allocator, io: Io) error{ OutOfMemory, Canceled }!?[]const u8 {
    var failure: util.RunError = .{};
    return util.run(arena, io, "ps", &.{ "-A", "-o", "args=" }, .{ .cwd = "/", .timeout_ms = 10_000, .max_buffer = 16 * 1024 * 1024 }, &failure) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => null,
    };
}

extern "c" fn getppid() std.c.pid_t;

/// Whether gasho-daemon runs as the service `service install` set up, which starts it again when it ends: on Linux, in
/// the systemd user service's cgroup; on macOS, started by launchd (its parent) as the agent.
pub fn runAsService(arena: Allocator, io: Io) bool {
    switch (builtin.os.tag) {
        .linux => {
            const cgroup = fs.readText(arena, io, "/proc/self/cgroup") catch return false;
            var lines = std.mem.splitScalar(u8, cgroup, '\n');
            while (lines.next()) |l| if (std.mem.endsWith(u8, l, "/" ++ setup.SYSTEMD_UNIT)) return true;
            return false;
        },
        .macos => {
            const name = util.getenv("XPC_SERVICE_NAME") orelse return false;
            return std.mem.eql(u8, name, setup.LAUNCHD_LABEL) and getppid() == 1;
        },
        else => return false,
    }
}

/// How this gasho-daemon was installed and runs, for updates from Gasho.
pub const UpdateSetup = struct {
    install: Install,
    layout: Layout,
    /// Run as the service `service install` set up.
    service: bool,
    /// The service's file (checkServiceStartsBinary reads it).
    service_file: ?[]const u8,
};

/// What the daemon gives the updater (with `ctx`).
pub const Callbacks = struct {
    ctx: *anyopaque,
    /// How many inputs are still to be typed into sessions.
    waiting: *const fn (ctx: *anyopaque) usize,
    /// The update's state changed (sent to the Gasho server with the capabilities).
    changed: *const fn (ctx: *anyopaque) void,
    /// Ends the process, for the service to start the new version.
    exit: *const fn (ctx: *anyopaque, code: u8) void,
    /// Date.now().
    now: *const fn (ctx: *anyopaque) i64,
};

pub const Options = struct {
    setup: UpdateSetup,
    /// The running version (daemon_version).
    version: []const u8,
    node: []const u8,
    /// Where the versions are downloaded from (releasesBase).
    releases: []const u8,
    calls: Callbacks,
    /// How long a version started by an update is on trial.
    trial_ms: i64 = trial_ms_default,
    wait: Io.Duration,
    poll: Io.Duration,
};

const Progress = struct { at: i64, step: Step, version: []const u8 };
const Failed = struct { at: i64, @"error": []const u8, version: []const u8 };
const RolledBack = struct { at: i64, @"error": ?[]const u8, from: []const u8, to: []const u8 };

const State = struct {
    progress: ?Progress = null,
    failed: ?Failed = null,
    installed: []const []const u8 = &.{},
    previous: ?[]const u8 = null,
    rolled_back: ?RolledBack = null,
    /// This version's trial, when it was started by an update as the service and is not confirmed yet.
    trial: ?Trial = null,
};

fn stepLog(step: Step) []const u8 {
    return switch (step) {
        .install => "installing",
        .check => "checking",
        .wait => "waiting for the inputs still to be typed",
        .restart => "switched; ending so that the service starts it",
        .trial, .unrecognized => "on trial",
    };
}

const repo_reason = "リポジトリの clone からビルドして動かしているので、Gasho からは更新できません。git pull してビルドし直してから、gasho-daemon を動かし直してください。";

/// What a gasho-daemon that cannot be updated (built from a clone) tells the Gasho server.
pub fn repoInfo() protocol.DaemonUpdateInfo {
    return .{ .can_update = false, .reason = repo_reason };
}

/// The update of this gasho-daemon from Gasho: whether it can be, the one under way, and this version's trial.
pub const Updater = struct {
    io: Io,
    gpa: Allocator,
    o: Options,
    mutex: Io.Mutex = .init,
    /// The texts of `state`, under `mutex` (they change a few times in a run at most).
    arena: std.heap.ArenaAllocator,
    state: State = .{},
    /// The update under way.
    group: Io.Group = .init,

    pub fn create(gpa: Allocator, io: Io, o: Options) !*Updater {
        const u = try gpa.create(Updater);
        u.* = .{ .io = io, .gpa = gpa, .o = o, .arena = .init(gpa) };
        return u;
    }

    pub fn destroy(u: *Updater) void {
        u.group.cancel(u.io);
        u.arena.deinit();
        u.gpa.destroy(u);
    }

    pub fn layout(u: *const Updater) Layout {
        return u.o.setup.layout;
    }

    fn now(u: *Updater) i64 {
        return u.o.calls.now(u.o.calls.ctx);
    }

    fn changed(u: *Updater) void {
        u.o.calls.changed(u.o.calls.ctx);
    }

    fn managed(u: *const Updater) bool {
        return u.o.setup.install == .managed;
    }

    fn lock(u: *Updater) void {
        u.mutex.lockUncancelable(u.io);
    }

    fn unlock(u: *Updater) void {
        u.mutex.unlock(u.io);
    }

    /// Reads the versions installed beside this one, the one it replaced, its trial and what went back by itself.
    pub fn load(u: *Updater) void {
        u.loadInto() catch |e| log("could not read the versions installed: {t}", .{e});
    }

    fn loadInto(u: *Updater) Allocator.Error!void {
        if (!u.managed()) return;
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const io = u.io;
        const l = u.layout();
        const version = u.o.version;
        const installed = try installedVersions(a, io, l, u.o.node);
        const trial = readTrial(a, io, l.trial_file);
        const record = readRecord(a, io, l.update_file);
        const back = readRecord(a, io, l.rollback_file);
        const at = u.now();

        u.lock();
        defer u.unlock();
        const keep = u.arena.allocator();
        const s = &u.state;
        // Only the service's process counts its starts (startOnTrial); one started by hand is not on trial.
        s.trial = null;
        if (trial) |t| if (u.o.setup.service and std.mem.eql(u8, t.to, version)) {
            s.trial = .{ .from = try keep.dupe(u8, t.from), .to = try keep.dupe(u8, t.to), .at = t.at, .starts = t.starts };
        };
        const from: ?[]const u8 = if (s.trial) |t| t.from else if (record) |r| (if (std.mem.eql(u8, r.to, version)) r.from else null) else null;
        s.previous = null;
        if (from) |f| if (containsText(installed, f)) {
            s.previous = try keep.dupe(u8, f);
        };
        const kept = try keep.alloc([]const u8, installed.len);
        for (installed, kept) |v, *to| to.* = try keep.dupe(u8, v);
        s.installed = kept;
        s.rolled_back = null;
        if (back) |b| if (std.mem.eql(u8, b.to, version) and at -% b.at < rollback_shown_ms) {
            s.rolled_back = .{
                .at = b.at,
                .@"error" = if (b.@"error") |e| try keep.dupe(u8, e) else null,
                .from = try keep.dupe(u8, b.from),
                .to = try keep.dupe(u8, b.to),
            };
        };
        if (s.trial) |t| if (s.progress == null) {
            s.progress = .{ .at = t.at, .step = .trial, .version = version };
        };
    }

    /// Whether this version is on trial (just started by an update).
    pub fn onTrial(u: *Updater) bool {
        u.lock();
        defer u.unlock();
        return u.state.trial != null;
    }

    /// What the Gasho server is told of updates, in `arena`.
    pub fn info(u: *Updater, arena: Allocator) Allocator.Error!protocol.DaemonUpdateInfo {
        if (!u.managed()) return repoInfo();
        if (!u.o.setup.service) return .{
            .can_update = false,
            .command = try install.installCommand(arena),
            .reason = "常駐させずに動かしているので、Gasho からは更新できません。working server でこのコマンドを実行すると、常駐させて Gasho から更新できるようになります。",
        };
        u.lock();
        defer u.unlock();
        const s = u.state;
        var installed: std.ArrayList([]const u8) = .empty;
        for (s.installed) |v| if (!std.mem.eql(u8, v, u.o.version)) try installed.append(arena, try arena.dupe(u8, v));
        return .{
            .can_update = true,
            .failed = if (s.failed) |f| .{ .at = f.at, .@"error" = try arena.dupe(u8, f.@"error"), .version = try arena.dupe(u8, f.version) } else null,
            .installed = if (installed.items.len > 0) installed.items else null,
            .previous = if (s.previous) |p| try arena.dupe(u8, p) else null,
            .progress = if (s.progress) |p| .{ .at = p.at, .step = p.step, .version = try arena.dupe(u8, p.version) } else null,
            .rolled_back = if (s.rolled_back) |b| .{
                .at = b.at,
                .@"error" = if (b.@"error") |e| try arena.dupe(u8, e) else null,
                .from = try arena.dupe(u8, b.from),
                .to = try arena.dupe(u8, b.to),
            } else null,
            .trial_ms = u.o.trial_ms,
        };
    }

    pub const Started = struct { ok: bool, @"error": ?[]const u8 = null };

    /// Begins an update to `version` (or back to it); the result (its text in `arena`) says whether it has begun.
    pub fn start(u: *Updater, arena: Allocator, version: []const u8) Allocator.Error!Started {
        const i = try u.info(arena);
        if (!i.can_update) return .{ .ok = false, .@"error" = i.reason orelse "Gasho からは更新できません。" };
        if (!install.isVersion(version)) return .{ .ok = false, .@"error" = "版の指定が正しくありません。" };
        if (std.mem.eql(u8, version, u.o.version)) return .{ .ok = false, .@"error" = try std.fmt.allocPrint(arena, "すでに {s} で動いています。", .{version}) };
        const at = u.now();
        const kept = kept: {
            u.lock();
            defer u.unlock();
            if (u.state.progress) |p| if (p.step != .trial)
                return .{ .ok = false, .@"error" = try std.fmt.allocPrint(arena, "{s} に更新している途中です。", .{p.version}) };
            u.state.failed = null;
            const kept = try u.arena.allocator().dupe(u8, version);
            // Under the same lock: a second start, from another thread, is refused from here on.
            u.state.progress = .{ .at = at, .step = .install, .version = kept };
            break :kept kept;
        };
        // At once: a second start is refused meanwhile.
        u.step(kept, .install);
        u.group.concurrent(u.io, run, .{ u, kept }) catch |e| {
            log("a task could not start: {t}", .{e});
            u.lock();
            defer u.unlock();
            u.state.progress = null;
            return .{ .ok = false, .@"error" = "Gasho からは更新できません。" };
        };
        return .{ .ok = true };
    }

    fn step(u: *Updater, version: []const u8, s: Step) void {
        const at = u.now();
        {
            u.lock();
            defer u.unlock();
            u.state.progress = .{ .at = at, .step = s, .version = version };
        }
        log("update to {s}: {s}", .{ version, stepLog(s) });
        u.changed();
    }

    fn run(u: *Updater, version: []const u8) Io.Cancelable!void {
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        var why: Why = .{};
        u.tryUpdate(scratch.allocator(), version, &why) catch |e| {
            const text: []const u8 = switch (e) {
                error.Canceled => return error.Canceled,
                error.OutOfMemory => "out of memory",
                error.Failed => why.text,
            };
            log("update to {s} failed: {s}", .{ version, text });
            const at = u.now();
            {
                u.lock();
                defer u.unlock();
                u.state.progress = if (u.state.trial) |t| .{ .at = t.at, .step = .trial, .version = u.o.version } else null;
                const kept = u.arena.allocator().dupe(u8, text) catch "out of memory";
                u.state.failed = .{ .at = at, .@"error" = kept, .version = version };
            }
            u.changed();
        };
    }

    fn tryUpdate(u: *Updater, arena: Allocator, version: []const u8, why: *Why) Error!void {
        const io = u.io;
        const l = u.layout();
        const dir = try installVersion(arena, io, l, version, u.o.node, u.o.releases, why);
        // A service's file of the form before runs lib/cli.js alone: the version would neither start nor go back.
        if (!fs.exists(io, try install.cliIn(arena, dir))) try u.checkServiceStartsBinary(arena, version, why);
        u.step(version, .check);
        try checkVersion(arena, io, dir, version, u.o.node, why);
        u.load();
        try u.waitForInputs(arena, version, why);
        // A version still on trial is replaced as if it had been confirmed.
        _ = switchOnTrial(arena, io, l, u.o.version, version, u.now()) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
        };
        {
            u.lock();
            defer u.unlock();
            u.state.trial = null;
        }
        u.step(version, .restart);
        try io.sleep(exit_delay, .awake);
        u.o.calls.exit(u.o.calls.ctx, update_exit_code);
    }

    /// Ends this version's trial once it has been up for a while and its check passed: what went back by itself before is
    /// forgotten, and the versions no longer needed are removed.
    pub fn confirm(u: *Updater) void {
        if (!u.onTrial()) return;
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const io = u.io;
        const l = u.layout();
        // Not the trial of a version an update under way has just switched to.
        if (readTrial(a, io, l.trial_file)) |t| {
            if (std.mem.eql(u8, t.to, u.o.version)) fs.removeQuietly(io, l.trial_file);
        }
        fs.removeQuietly(io, l.rollback_file);
        fs.removeQuietly(io, l.last_error_file);
        {
            u.lock();
            defer u.unlock();
            u.state.trial = null;
            if (u.state.progress) |p| if (p.step == .trial) {
                u.state.progress = null;
            };
        }
        log("{s} started well; it is no longer on trial", .{u.o.version});
        u.load();
        u.changed();
        u.settleService();
        // Confirmed already: a folder that cannot be removed is no reason to end this version.
        u.prune();
    }

    fn underWay(u: *Updater) bool {
        u.lock();
        defer u.unlock();
        const p = u.state.progress orelse return false;
        return p.step != .trial;
    }

    /// As the service and not on trial: a launchd agent of the form before (SERVICE_SCRIPT on current), as `service
    /// install` wrote it, is rewritten to start the copy (setup.copyPlistOf), the file before kept as <file>.bak.
    pub fn settleService(u: *Updater) void {
        const file = u.o.setup.service_file orelse return;
        if (!u.o.setup.service or !u.managed() or u.onTrial()) return;
        // An update under way leaves it to the version it goes to.
        if (u.underWay()) return;
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const io = u.io;
        const l = u.layout();
        if (!install.executable(l.service_copy)) return;
        const before = fs.readText(a, io, file) catch return;
        const after = (setup.copyPlistOf(a, before, l) catch return) orelse return;
        const bak = std.fmt.allocPrint(a, "{s}.bak", .{file}) catch return;
        const written: anyerror!void = written: {
            writeWhole(a, io, bak, before) catch |e| break :written e;
            writeWhole(a, io, file, after) catch |e| break :written e;
        };
        if (written) {
            log("rewrote {s} to start {s} (the file before is {s}); launchd starts it from when it loads the agent again (the next login, or gasho-daemon service install)", .{ file, l.service_copy, bak });
        } else |e| log("could not rewrite {s}: {s}", .{ file, osError(a, e) catch "" });
    }

    fn checkServiceStartsBinary(u: *Updater, arena: Allocator, version: []const u8, why: *Why) Error!void {
        const file = u.o.setup.service_file;
        if (file) |f| {
            if (fs.readText(arena, u.io, f)) |text| {
                if (try setup.serviceForm(arena, text, u.layout())) |form| switch (form) {
                    .script, .copy => return,
                    else => {},
                };
            } else |_| {}
        }
        return why.fail(arena, "gasho-daemon {s} には lib/cli.js が無いので、この working server の常駐の設定（{s}）では起動できません。working server で {s} を実行してから、もう一度更新してください。", .{ version, file orelse "不明", try install.installCommand(arena) });
    }

    /// On trial, why this version is ending: its next start goes back to the version before, with it.
    pub fn recordFailureNow(u: *Updater, message: []const u8) void {
        if (!u.onTrial()) return;
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        recordFailure(scratch.allocator(), u.io, u.layout(), u.o.version, message, u.now());
    }

    /// On trial, a stop is not a failure: the next start tries this version again.
    pub fn stopped(u: *Updater) void {
        if (!u.onTrial()) return;
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        stoppedOnTrial(scratch.allocator(), u.io, u.layout(), u.o.version);
    }

    /// Waits until no input is left to type (they would be lost with the restart); gives up after a while.
    fn waitForInputs(u: *Updater, arena: Allocator, version: []const u8, why: *Why) Error!void {
        const io = u.io;
        const until = Io.Clock.awake.now(io).addDuration(u.o.wait);
        var n = u.o.calls.waiting(u.o.calls.ctx);
        if (n == 0) return;
        u.step(version, .wait);
        while (n > 0) {
            if (Io.Clock.awake.now(io).durationTo(until).nanoseconds <= 0)
                return why.fail(arena, "送るのを待っている入力が {d} 件残っているので、更新をやめました。入力が送られてから、もう一度更新してください。", .{n});
            try io.sleep(u.o.poll, .awake);
            n = u.o.calls.waiting(u.o.calls.ctx);
        }
    }

    /// Removes the folders of the versions no longer needed: all but the running one, the one to go back to, and those a
    /// running process uses; and what an update left half-done.
    pub fn prune(u: *Updater) void {
        var scratch: std.heap.ArenaAllocator = .init(u.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const list = (listProcesses(a, u.io) catch return) orelse return;
        _ = u.pruneWith(a, list) catch |e| log("could not remove the versions no longer used: {t}", .{e});
    }

    /// Returns the versions removed.
    pub fn pruneWith(u: *Updater, arena: Allocator, processes: []const u8) Allocator.Error![]const []const u8 {
        const io = u.io;
        var removed: std.ArrayList([]const u8) = .empty;
        var previous: ?[]const u8 = null;
        {
            u.lock();
            defer u.unlock();
            if (!u.managed() or u.state.progress != null) return removed.items;
            if (u.state.previous) |p| previous = try arena.dupe(u8, p);
        }
        const l = u.layout();
        var keep = try versionsIn(arena, io, l, processes);
        try keep.put(arena, u.o.version, {});
        if (previous) |p| try keep.put(arena, p, {});
        if (try currentVersion(arena, io, l)) |c| try keep.put(arena, c, {});
        for (try namesIn(arena, io, l.versions)) |name| {
            // Left by an update that did not finish (none is under way now).
            const leftover = std.mem.startsWith(u8, name, ".");
            if (!leftover and (!install.isVersion(name) or keep.contains(name))) continue;
            const path = try install.join(arena, &.{ l.versions, name });
            const is_dir = if (Dir.cwd().statFile(io, path, .{ .follow_symlinks = false })) |s| s.kind == .directory else |_| false;
            const gone: anyerror!void = if (is_dir) Dir.cwd().deleteTree(io, path) else Dir.cwd().deleteFile(io, path);
            gone catch |e| {
                log("could not remove the versions no longer used: {s}: {s}", .{ path, try osError(arena, e) });
                continue;
            };
            if (!leftover) try removed.append(arena, name);
        }
        if (removed.items.len > 0) {
            log("removed the versions no longer used: {s}", .{try std.mem.join(arena, ", ", removed.items)});
            u.load();
            u.changed();
        }
        return removed.items;
    }
};

fn containsText(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

test {
    _ = @import("self_update_test.zig");
}
