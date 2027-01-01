// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon install` (installer.rs; #25): what install.sh runs once it has downloaded a release, checked it and
//! unpacked it. It puts the release in its folder of the layout, links `current` and ~/.local/bin/gasho-daemon to it,
//! writes the service's file and, by what it finds installed: takes over from another version as an update does, sets
//! this one's files right, or registers and starts the service. install_cli.zig runs it.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const config = @import("../core/config.zig");
const install = @import("install.zig");
const self_update = @import("self_update.zig");
const setup = @import("setup.zig");
const Layout = install.Layout;

/// What a release has beside gasho-daemon, at the top of its tarball.
pub const TERMINAL_HOST = "gasho-terminal-host";
pub const PLUGIN_DIR = "claude-plugin";

/// How `gasho-daemon install` ends: the version is running (or set up to), it went back to the version before, or its
/// trial had not ended when it stopped waiting.
pub const EXIT_ROLLED_BACK: u8 = 1;
pub const EXIT_UNSETTLED: u8 = 2;

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// What is said to the person: stdout (stderr in the tests, whose stdout is the test runner's).
pub fn say(arena: Allocator, comptime fmt: []const u8, args: anytype) Allocator.Error!void {
    const text = try std.fmt.allocPrint(arena, fmt ++ "\n", args);
    const fd: c_int = if (builtin.is_test) 2 else 1;
    var left: []const u8 = text;
    while (left.len > 0) {
        const n = std.c.write(fd, left.ptr, left.len);
        if (n <= 0) return;
        left = left[@intCast(n)..];
    }
}

/// The arguments of `gasho-daemon install` (install.sh passes on its own).
pub const InstallArgs = struct {
    server: ?[]const u8 = null,
    code: ?[]const u8 = null,
    name: ?[]const u8 = null,
    /// Registers over http with a public IP address too (config.register).
    allow_http: bool = false,
};

/// Reads them, with the code of the environment (config.takeCode) in place of a --code that is not there.
pub fn parseArgs(arena: Allocator, args: []const []const u8, env_code: ?[]const u8, why: *Why) error{ Failed, OutOfMemory }!InstallArgs {
    var out: InstallArgs = .{};
    var i: usize = 0;
    while (i < args.len) {
        const arg = args[i];
        if (std.mem.eql(u8, arg, "--allow-http")) {
            out.allow_http = true;
            i += 1;
            continue;
        }
        const slot: *?[]const u8 = if (std.mem.eql(u8, arg, "--server"))
            &out.server
        else if (std.mem.eql(u8, arg, "--code"))
            &out.code
        else if (std.mem.eql(u8, arg, "--name"))
            &out.name
        else
            return why.fail(arena, "unknown argument: {s}", .{arg});
        if (i + 1 >= args.len or std.mem.startsWith(u8, args[i + 1], "--")) return why.fail(arena, "{s} needs a value", .{arg});
        slot.* = args[i + 1];
        i += 2;
    }
    out.code = out.code orelse env_code;
    const code_env = config.code_env;
    if ((out.server != null) != (out.code != null)) return why.fail(arena, "--server and --code (or {s}) go together", .{code_env});
    if (out.name != null and out.server == null) return why.fail(arena, "--name goes with --server and --code (or {s})", .{code_env});
    if (out.allow_http and out.server == null) return why.fail(arena, "--allow-http goes with --server and --code (or {s})", .{code_env});
    return out;
}

// ---- putting a release in place ----

fn isDir(io: Io, path: []const u8) bool {
    const stat = Dir.cwd().statFile(io, path, .{}) catch return false;
    return stat.kind == .directory;
}

/// Whether `dir` holds a whole release: gasho-daemon that may be run, gasho-terminal-host and claude-plugin/.
pub fn wholeRelease(arena: Allocator, io: Io, dir: []const u8) bool {
    const binary = install.binaryIn(arena, dir) catch return false;
    const host = install.join(arena, &.{ dir, TERMINAL_HOST }) catch return false;
    const plugin = install.join(arena, &.{ dir, PLUGIN_DIR }) catch return false;
    return install.executable(binary) and self_update.isFile(io, host) and isDir(io, plugin);
}

/// Copies a file, a folder (with what is in it) or a link, keeping the mode of files.
fn copyTree(arena: Allocator, io: Io, from: []const u8, to: []const u8) !void {
    const meta = try Dir.cwd().statFile(io, from, .{ .follow_symlinks = false });
    if (meta.kind == .sym_link) {
        var buf: [Dir.max_path_bytes]u8 = undefined;
        const n = try Dir.cwd().readLink(io, from, &buf);
        return Dir.cwd().symLink(io, buf[0..n], to, .{});
    }
    if (meta.kind == .directory) {
        try Dir.cwd().createDir(io, to, .default_dir);
        var dir = try Dir.cwd().openDir(io, from, .{ .iterate = true });
        defer dir.close(io);
        var it = dir.iterate();
        while (try it.next(io)) |e| {
            try copyTree(arena, io, try install.join(arena, &.{ from, e.name }), try install.join(arena, &.{ to, e.name }));
        }
        return;
    }
    try Dir.cwd().copyFile(from, Dir.cwd(), to, io, .{});
}

/// The TypeScript gasho-daemon's skills, in the sessions it started before the switch, call gasho-daemon as
/// `current/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon`: a link there to the release's gasho-daemon keeps them
/// working.
pub const TS_SKILLS_LINK = "node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon";

/// Where the TypeScript gasho-daemon looks for a version's program (`binaryIn` in its install.ts). Without a link there
/// to the release's gasho-daemon, a TypeScript version gone back to from this one does not take this one for installed.
pub fn tsProgramLink(arena: Allocator) Allocator.Error![]const u8 {
    return install.join(arena, &.{ "node_modules/@4rtofl/gasho-daemon/native", install.machine(), install.PROGRAM });
}

/// Makes a link at `rel` in `dir` to `dir`'s gasho-daemon, replacing what is there.
fn linkToProgram(arena: Allocator, io: Io, dir: []const u8, rel: []const u8) !void {
    const link = try install.join(arena, &.{ dir, rel });
    if (std.fs.path.dirname(link)) |parent| try Dir.cwd().createDirPath(io, parent);
    fs.removeQuietly(io, link);
    // From the link's folder up to the version's folder.
    var target: std.ArrayList(u8) = .empty;
    for (0..std.mem.count(u8, rel, "/")) |_| try target.appendSlice(arena, "../");
    try target.appendSlice(arena, install.PROGRAM);
    try Dir.cwd().symLink(io, target.items, link, .{});
}

/// Makes the links through which the TypeScript gasho-daemon reaches the release's gasho-daemon: TS_SKILLS_LINK and
/// tsProgramLink().
pub fn linkForTsSkills(arena: Allocator, io: Io, dir: []const u8) !void {
    try linkToProgram(arena, io, dir, TS_SKILLS_LINK);
    try linkToProgram(arena, io, dir, try tsProgramLink(arena));
}

fn failed(arena: Allocator, why: *Why, path: []const u8, e: anyerror) Error {
    switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(arena, "{s}: {s}", .{ path, try osError(arena, e) }),
    }
}

/// Finishes a release put together in `staged` (a hidden folder of `versions`, stagingDir): adds the link for the
/// TypeScript skills and renames it into versions/<version>, replacing a folder there that is not a whole release.
pub fn finishVersion(arena: Allocator, io: Io, layout: Layout, version: []const u8, staged: []const u8, why: *Why) Error![]const u8 {
    const dir = try install.versionDir(arena, layout, version);
    linkForTsSkills(arena, io, staged) catch |e| return failed(arena, why, staged, e);
    if (!wholeRelease(arena, io, staged))
        return why.fail(arena, "{s} is not a whole release of gasho-daemon ({s}, {s} and {s}/)", .{ staged, install.PROGRAM, TERMINAL_HOST, PLUGIN_DIR });
    // A folder left without a whole release (by hand) is replaced.
    Dir.cwd().deleteTree(io, dir) catch {};
    fs.rename(io, staged, dir) catch |e| return failed(arena, why, dir, e);
    return dir;
}

/// Puts the release unpacked in `from` in versions/<version>: copied into a hidden folder first and then renamed. One
/// there already is kept (it may run the sessions' terminals), with the link for the TypeScript skills made again.
pub fn placeRelease(arena: Allocator, io: Io, layout: Layout, version: []const u8, from: []const u8, why: *Why) Error![]const u8 {
    const dir = try install.versionDir(arena, layout, version);
    if (wholeRelease(arena, io, dir)) {
        linkForTsSkills(arena, io, dir) catch |e| return failed(arena, why, dir, e);
        return dir;
    }
    if (!wholeRelease(arena, io, from))
        return why.fail(arena, "{s} has no whole release of gasho-daemon beside it ({s}, {s} and {s}/): run gasho-daemon install from what install.sh unpacked", .{ from, install.PROGRAM, TERMINAL_HOST, PLUGIN_DIR });
    Dir.cwd().createDirPath(io, layout.versions) catch |e| return failed(arena, why, layout.versions, e);
    const staged = try self_update.stagingDir(arena, layout, version);
    defer Dir.cwd().deleteTree(io, staged) catch {};
    Dir.cwd().createDir(io, staged, .default_dir) catch |e| return failed(arena, why, staged, e);
    for ([_][]const u8{ install.PROGRAM, TERMINAL_HOST, PLUGIN_DIR }) |name| {
        const source = try install.join(arena, &.{ from, name });
        copyTree(arena, io, source, try install.join(arena, &.{ staged, name })) catch |e| return failed(arena, why, source, e);
    }
    return finishVersion(arena, io, layout, version, staged, why);
}

// ---- ~/.local/bin and PATH ----

/// Where `gasho-daemon install` links gasho-daemon, for the shell and for the skills of the sessions.
pub fn binDir(arena: Allocator, home: []const u8) Allocator.Error![]const u8 {
    return install.join(arena, &.{ home, ".local", "bin" });
}

pub const BinLink = union(enum) {
    /// The link is there (made now, or as it was).
    linked: []const u8,
    /// Something else is at its place, left as it is.
    taken: []const u8,
};

/// Links ~/.local/bin/gasho-daemon to `current`'s gasho-daemon (made aside and renamed over the link before). A file
/// there that is no link is left as it is.
pub fn linkBin(arena: Allocator, io: Io, layout: Layout, home: []const u8) !BinLink {
    const dir = try binDir(arena, home);
    const link = try install.join(arena, &.{ dir, install.PROGRAM });
    const target = try install.binaryIn(arena, layout.current);
    if (Dir.cwd().statFile(io, link, .{ .follow_symlinks = false })) |m| {
        if (m.kind != .sym_link) return .{ .taken = link };
        var buf: [Dir.max_path_bytes]u8 = undefined;
        const n = try Dir.cwd().readLink(io, link, &buf);
        if (std.mem.eql(u8, buf[0..n], target)) return .{ .linked = link };
    } else |_| {}
    try Dir.cwd().createDirPath(io, dir);
    const tmp = try std.fmt.allocPrint(arena, "{s}/.{s}.{d}", .{ dir, install.PROGRAM, std.c.getpid() });
    fs.removeQuietly(io, tmp);
    try Dir.cwd().symLink(io, target, tmp, .{});
    try fs.rename(io, tmp, link);
    return .{ .linked = link };
}

/// Whether `dir` is one of the folders of a PATH.
pub fn onPath(dir: []const u8, path: []const u8) bool {
    var it = std.mem.splitScalar(u8, path, ':');
    while (it.next()) |d| {
        if (d.len > 0 and std.mem.eql(u8, std.mem.trimEnd(u8, d, "/"), dir)) return true;
    }
    return false;
}

/// What marks the line `gasho-daemon install` adds, so that it is added once.
pub const RC_MARK = "# added by gasho-daemon install";

/// The files a login bash looks for, in its order. It reads the first one there, and none of the others.
const bash_login_files = [3][]const u8{ ".bash_profile", ".bash_login", ".profile" };

/// The one of bash_login_files for the line: the one that has it already, else the one bash reads. ~/.bash_profile is
/// made only when none is there.
fn bashLoginFile(arena: Allocator, io: Io, home: []const u8) Allocator.Error![]const u8 {
    var files: [3][]const u8 = undefined;
    for (bash_login_files, &files) |name, *f| f.* = try install.join(arena, &.{ home, name });
    for (files) |f| {
        if (fs.readText(arena, io, f)) |text| {
            if (std.mem.indexOf(u8, text, RC_MARK) != null) return f;
        } else |_| {}
    }
    for (files) |f| if (fs.exists(io, f)) return f;
    return files[0];
}

pub const Rc = struct { file: []const u8, line: []const u8 };

/// The shell's file that puts ~/.local/bin on PATH, and the line for it: by the name of the login shell ($SHELL).
pub fn rcFor(arena: Allocator, io: Io, home: []const u8, shell: []const u8, zdotdir: ?[]const u8, macos: bool) Allocator.Error!Rc {
    const name = std.fs.path.basename(shell);
    const exported = "export PATH=\"$HOME/.local/bin:$PATH\"";
    if (std.mem.eql(u8, name, "zsh")) {
        const base: []const u8 = if (zdotdir) |d| (if (d.len > 0) d else home) else home;
        return .{ .file = try install.join(arena, &.{ base, ".zshrc" }), .line = exported };
    }
    if (std.mem.eql(u8, name, "bash")) {
        // Terminal on macOS starts a login shell, which does not read .bashrc.
        if (macos) return .{ .file = try bashLoginFile(arena, io, home), .line = exported };
        return .{ .file = try install.join(arena, &.{ home, ".bashrc" }), .line = exported };
    }
    if (std.mem.eql(u8, name, "fish"))
        return .{ .file = try install.join(arena, &.{ home, ".config/fish/conf.d/gasho-daemon.fish" }), .line = "fish_add_path \"$HOME/.local/bin\"" };
    return .{ .file = try install.join(arena, &.{ home, ".profile" }), .line = exported };
}

/// Adds `line` (with RC_MARK) at the end of `file`, unless it has it. Returns whether it added it.
pub fn addLine(arena: Allocator, io: Io, file: []const u8, line: []const u8) !bool {
    const text: []const u8 = fs.readText(arena, io, file) catch "";
    if (std.mem.indexOf(u8, text, RC_MARK) != null) return false;
    if (std.fs.path.dirname(file)) |dir| try Dir.cwd().createDirPath(io, dir);
    const gap: []const u8 = if (text.len == 0 or text[text.len - 1] == '\n') "" else "\n";
    const added = try std.fmt.allocPrint(arena, "{s}\n{s}\n{s}\n", .{ gap, RC_MARK, line });
    const handle = try Dir.cwd().createFile(io, file, .{ .truncate = false, .permissions = .fromMode(0o666) });
    defer handle.close(io);
    try handle.writePositionalAll(io, added, try handle.length(io));
    return true;
}

// ---- the service ----

/// Writes `text` over the service's file, which stays as it was when it cannot be written. Through a link (a unit kept
/// with dotfiles), the file it links to is replaced.
fn replaceServiceFile(arena: Allocator, io: Io, file: []const u8, text: []const u8) !void {
    const real: []const u8 = fs.canonicalize(arena, io, file) catch file;
    try self_update.writeWhole(arena, io, real, text);
}

/// Writes the service's file, keeping a different one before it as <file>.bak. Returns whether it changed.
pub fn writeServiceFile(arena: Allocator, io: Io, file: []const u8, text: []const u8, why: *Why) Error!bool {
    const old: ?[]const u8 = fs.readText(arena, io, file) catch null;
    if (old) |o| if (std.mem.eql(u8, o, text)) return false;
    if (std.fs.path.dirname(file)) |dir| Dir.cwd().createDirPath(io, dir) catch |e| return failed(arena, why, dir, e);
    if (old) |o| {
        const bak = try std.fmt.allocPrint(arena, "{s}.bak", .{file});
        fs.write(io, bak, o, .{ .mode = 0o666 }) catch |e| return failed(arena, why, bak, e);
        try say(arena, "kept the old file as {s}.bak", .{file});
    }
    replaceServiceFile(arena, io, file, text) catch |e| return failed(arena, why, file, e);
    try say(arena, "wrote {s}", .{file});
    return true;
}

/// Puts `program` at the copy's path when the service's file `text` starts the copy (macOS), before the file is written:
/// launchd cannot start a copy that is not there, and it reads the file at the next login too.
pub fn placeCopyFor(arena: Allocator, io: Io, layout: Layout, text: []const u8, program: []const u8, why: *Why) Error!void {
    if (try setup.serviceForm(arena, text, layout) != .copy) return;
    _ = install.placeServiceCopy(arena, io, program, layout) catch |e| return failed(arena, why, layout.service_copy, e);
}

/// Has the service manager read the service's file again and (re)start the daemon with it.
pub fn activate(arena: Allocator, io: Io, file: []const u8, why: *Why) Error!void {
    return runSteps(arena, io, try setup.activateCommands(arena, file, std.c.getuid()), null, why);
}

/// Runs the service manager's commands in turn, with `path` as their PATH when given. One that may fail does so quietly;
/// another that fails stops them, with why (what it said goes to stderr as it is).
pub fn runSteps(arena: Allocator, io: Io, steps: []const setup.ServiceStep, path: ?[]const u8, why: *Why) Error!void {
    for (steps) |step| {
        var failure: util.RunError = .{};
        const env: []const util.EnvVar = if (path) |p| &.{.{ "PATH", p }} else &.{};
        const line = try std.mem.join(arena, " ", step.argv);
        if (util.runBoth(arena, io, step.argv[0], step.argv[1..], .{ .env = env, .timeout_ms = 10 * 60_000, .max_buffer = 16 * 1024 * 1024 }, &failure)) |out| {
            if (!step.may_fail and !builtin.is_test) passOn(out.stdout, out.stderr);
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.Failed => {
                if (step.may_fail) continue;
                if (!builtin.is_test) passOn(failure.stdout, failure.stderr);
                if (failure.code) |code| return why.fail(arena, "{s} failed: Command failed: {s} (exit status: {d})", .{ line, line, code });
                return why.fail(arena, "{s} failed: {s}", .{ line, failure.message });
            },
        }
    }
}

fn passOn(out: []const u8, err: []const u8) void {
    if (out.len > 0) _ = std.c.write(1, out.ptr, out.len);
    if (err.len > 0) _ = std.c.write(2, err.ptr, err.len);
}

/// Gives the service manager the service's file (activate, or a test's commands).
pub const Activate = struct {
    ctx: ?*anyopaque = null,
    call: *const fn (ctx: ?*anyopaque, arena: Allocator, io: Io, file: []const u8, why: *Why) Error!void = defaultActivate,

    fn defaultActivate(_: ?*anyopaque, arena: Allocator, io: Io, file: []const u8, why: *Why) Error!void {
        return activate(arena, io, file, why);
    }
};

/// Takes over from `before` as an update does: writes the service's file `text` for this version, the update and its trial
/// (from `before` to `version`, at `since`), switches `current` and has the service manager start it. When one of them
/// fails, all goes back as it was.
pub fn takeOver(
    arena: Allocator,
    io: Io,
    layout: Layout,
    file: []const u8,
    text: []const u8,
    before: []const u8,
    version: []const u8,
    since: i64,
    act: Activate,
    why: *Why,
) Error!void {
    const old: ?[]const u8 = fs.readText(arena, io, file) catch null;
    _ = try writeServiceFile(arena, io, file, text, why);
    const records = self_update.switchOnTrial(arena, io, layout, before, version, since) catch |e| {
        if (old) |o| replaceServiceFile(arena, io, file, o) catch {};
        switch (@as(anyerror, e)) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return why.fail(arena, "could not switch to {s}, so gasho-daemon {s} stays: {s}", .{ version, before, try osError(arena, e) }),
        }
    };
    try say(arena, "switching from gasho-daemon {s} to {s}", .{ before, version });
    act.call(act.ctx, arena, io, file, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            const reason = why.text;
            self_update.switchTo(arena, io, layout, before) catch {};
            records.putBack(arena, io);
            if (old) |o| replaceServiceFile(arena, io, file, o) catch {};
            var again: Why = .{};
            act.call(act.ctx, arena, io, file, &again) catch {};
            return why.fail(arena, "could not restart the service, so gasho-daemon {s} stays: {s}", .{ before, reason });
        },
    };
}

/// Where the service's log is, for a message.
pub fn logHint(arena: Allocator, home: []const u8) Allocator.Error![]const u8 {
    if (builtin.os.tag == .macos)
        return std.fmt.allocPrint(arena, "tail -n 100 {s}", .{try install.join(arena, &.{ home, "Library/Logs/gasho-daemon.log" })});
    return "journalctl --user -u gasho-daemon -n 100";
}

// ---- the trial ----

/// How the trial of `to`, switched to from `from` at `since`, ended.
pub const TrialEnd = union(enum) {
    confirmed,
    rolled_back: ?[]const u8,
};

/// How the trial of `to` stands, by the files of the layout: confirmed when `current` is `to` and no trial of it is on
/// record, gone back when the record of what went back by itself says so since the switch. Null while it is on trial.
pub fn trialEnd(arena: Allocator, io: Io, layout: Layout, from: []const u8, to: []const u8, since: i64) Allocator.Error!?TrialEnd {
    if (self_update.readRecord(arena, io, layout.rollback_file)) |back| {
        if (std.mem.eql(u8, back.from, to) and std.mem.eql(u8, back.to, from) and back.at >= since)
            return .{ .rolled_back = back.@"error" };
    }
    const current = try self_update.currentVersion(arena, io, layout) orelse return null;
    const on_trial = if (self_update.readTrial(arena, io, layout.trial_file)) |t| std.mem.eql(u8, t.to, to) else false;
    return if (std.mem.eql(u8, current, to) and !on_trial) .confirmed else null;
}

/// Waits until the trial ends, or `wait` has gone by.
pub fn waitForTrial(arena: Allocator, io: Io, layout: Layout, from: []const u8, to: []const u8, since: i64, wait: Io.Duration) error{ OutOfMemory, Canceled }!?TrialEnd {
    const until = Io.Clock.awake.now(io).addDuration(wait);
    while (true) {
        if (try trialEnd(arena, io, layout, from, to, since)) |end| return end;
        if (Io.Clock.awake.now(io).durationTo(until).nanoseconds <= 0) return null;
        try io.sleep(.fromSeconds(1), .awake);
    }
}

/// How long to wait for the trial: the trial itself, and time for the service manager to start each version and for the
/// version before to start again when it goes back.
pub fn trialWait(trial_ms: i64) Io.Duration {
    return .fromMilliseconds(@max(trial_ms, 0) +| 120_000);
}

/// What is installed, as `gasho-daemon install` finds it.
pub const Found = union(enum) {
    nothing,
    this,
    /// Another version, which `current` links to and which is there to go back to.
    other: []const u8,
};

pub fn found(arena: Allocator, io: Io, layout: Layout, version: []const u8) Allocator.Error!Found {
    const v = try self_update.currentVersion(arena, io, layout) orelse return .nothing;
    if (std.mem.eql(u8, v, version)) return .this;
    if (install.isVersion(v) and try install.programIn(arena, io, try install.versionDir(arena, layout, v), "node") != null)
        return .{ .other = v };
    return .nothing;
}

/// The install of `version` as `gasho-daemon install` leaves it.
pub fn managed(version: []const u8) install.Install {
    return .{ .managed = version };
}

test {
    _ = @import("installer_test.zig");
}
