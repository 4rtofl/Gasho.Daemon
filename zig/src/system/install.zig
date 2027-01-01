// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! How this gasho-daemon was installed (install.rs): built from a clone of the repository, or by install.sh
//! (`gasho-daemon install`) in a folder of its own per version (see Layout), which Gasho can update. The commands it
//! suggests and the service that keeps it running depend on it. The folders, the files beside them and the service's
//! command are shared with the TypeScript gasho-daemon (npm's 0.y.z), so that either can run from what the other set up:
//! a folder of `versions` holds a release flat (gasho-daemon, gasho-terminal-host and claude-plugin/ side by side), or the
//! npm package of the TypeScript one (node_modules/@4rtofl/gasho-daemon).

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const version = @import("embed").daemon_version;

/// The TypeScript gasho-daemon's npm package (0.y.z), as a folder of `versions` holds it.
pub const TS_PACKAGE = "@4rtofl/gasho-daemon";

/// Where releases are downloaded from (#24): <base>/install.sh, <base>/latest.json, <base>/<version>/<file>.
pub const RELEASES_ENV = "GASHO_DAEMON_RELEASES";
pub const DEFAULT_RELEASES = "https://gasho.4rtofl.org/daemon";

/// The program of a release (and, beside it, gasho-terminal-host and claude-plugin/).
pub const PROGRAM = "gasho-daemon";

pub const Install = union(enum) {
    /// Built from a clone of the repository (or run from where install.sh unpacked it): the program as it is.
    repo: []const u8,
    /// Installed by `gasho-daemon install` (or by an update) in `versions/<version>` of the layout.
    managed: []const u8,
};

/// Where `gasho-daemon install` and updates put gasho-daemon: each version in a folder of its own (versions/1.0.0/,
/// flat), and `current`, a link to the one the service runs.
pub const Layout = struct {
    root: []const u8,
    versions: []const u8,
    /// The link to the version in use (versions/<version>).
    current: []const u8,
    /// The last update: { from, to, at } (see self_update.zig).
    update_file: []const u8,
    /// An update on trial: { from, to, at, starts }.
    trial_file: []const u8,
    /// The last update that went back by itself: { from, to, error, at }.
    rollback_file: []const u8,
    /// Why the version on trial ended: { message, at }.
    last_error_file: []const u8,
    /// On macOS, the copy of current's gasho-daemon that launchd starts, at a path that stays across versions.
    service_copy: []const u8,
};

/// `Path::join` of a relative path.
pub fn join(arena: Allocator, parts: []const []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, parts);
}

/// The layout under GASHO_DAEMON_HOME, else under $XDG_DATA_HOME/gasho/daemon (~/.local/share/gasho/daemon).
pub fn layoutOf(arena: Allocator) Allocator.Error!Layout {
    return layoutIn(arena, try layoutRoot(arena));
}

fn layoutRoot(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv("GASHO_DAEMON_HOME")) |r| if (r.len > 0) return arena.dupe(u8, r);
    const base: ?[]const u8 = if (util.getenv("XDG_DATA_HOME")) |x| (if (x.len > 0) x else null) else null;
    const data = base orelse try join(arena, &.{ util.homeDir(), ".local", "share" });
    return join(arena, &.{ data, "gasho", "daemon" });
}

pub fn layoutIn(arena: Allocator, root: []const u8) Allocator.Error!Layout {
    return .{
        .root = root,
        .versions = try join(arena, &.{ root, "versions" }),
        .current = try join(arena, &.{ root, "current" }),
        .update_file = try join(arena, &.{ root, "update.json" }),
        .trial_file = try join(arena, &.{ root, "trial.json" }),
        .rollback_file = try join(arena, &.{ root, "rollback.json" }),
        .last_error_file = try join(arena, &.{ root, "last-error.json" }),
        .service_copy = try join(arena, &.{ root, PROGRAM }),
    };
}

/// A version as a release (and the npm registry) has it, and as a folder of `versions` is named: x.y.z
/// (`/^\d{1,9}\.\d{1,9}\.\d{1,9}$/`).
pub fn isVersion(s: []const u8) bool {
    var parts = std.mem.splitScalar(u8, s, '.');
    var n: usize = 0;
    while (parts.next()) |p| : (n += 1) {
        if (p.len < 1 or p.len > 9) return false;
        for (p) |c| if (!std.ascii.isDigit(c)) return false;
    }
    return n == 3;
}

/// The folder of a version.
pub fn versionDir(arena: Allocator, layout: Layout, v: []const u8) Allocator.Error![]const u8 {
    return join(arena, &.{ layout.versions, v });
}

/// The TypeScript gasho-daemon's package in a folder of `versions`, and its cli.js.
pub fn tsPackageIn(arena: Allocator, dir: []const u8) Allocator.Error![]const u8 {
    return join(arena, &.{ dir, "node_modules", "@4rtofl", "gasho-daemon" });
}

pub fn cliIn(arena: Allocator, dir: []const u8) Allocator.Error![]const u8 {
    return join(arena, &.{ try tsPackageIn(arena, dir), "lib", "cli.js" });
}

/// This machine as Node.js names it (`process.platform`-`process.arch`), as a release names its tarballs.
pub fn machine() []const u8 {
    const platform = switch (builtin.os.tag) {
        .macos => "darwin",
        else => @tagName(builtin.os.tag),
    };
    const arch = switch (builtin.cpu.arch) {
        .x86_64 => "x64",
        .aarch64 => "arm64",
        .x86 => "ia32",
        else => @tagName(builtin.cpu.arch),
    };
    return platform ++ "-" ++ arch;
}

/// gasho-daemon in a folder of `versions` (or wherever a release is unpacked).
pub fn binaryIn(arena: Allocator, dir: []const u8) Allocator.Error![]const u8 {
    return join(arena, &.{ dir, PROGRAM });
}

/// Whether a file may be run (`fs.accessSync(file, X_OK)`).
pub fn executable(file: []const u8) bool {
    var buf: [Dir.max_path_bytes]u8 = undefined;
    if (file.len >= buf.len or std.mem.findScalar(u8, file, 0) != null) return false;
    @memcpy(buf[0..file.len], file);
    buf[file.len] = 0;
    return std.c.access(buf[0..file.len :0], std.c.X_OK) == 0;
}

/// What runs the version installed in `dir`: its gasho-daemon if it may be run (as the service's SERVICE_SCRIPT
/// chooses, with `[ -x ]`), else the TypeScript one's cli.js on Node.js; null when it has neither (not a whole install).
pub fn programIn(arena: Allocator, io: Io, dir: []const u8, node: []const u8) Allocator.Error!?[]const []const u8 {
    const binary = try binaryIn(arena, dir);
    if (executable(binary)) return try arena.dupe([]const u8, &.{binary});
    const cli = try cliIn(arena, dir);
    if (!fs.exists(io, cli)) return null;
    return try arena.dupe([]const u8, &.{ node, cli });
}

/// The layout's versions folder, as configured and as its real path (they differ when a folder above it is a link).
pub fn versionsDirs(arena: Allocator, io: Io, layout: Layout) Allocator.Error![]const []const u8 {
    var dirs: std.ArrayList([]const u8) = .empty;
    try dirs.append(arena, layout.versions);
    if (fs.canonicalize(arena, io, layout.versions)) |real| {
        if (!std.mem.eql(u8, real, layout.versions)) try dirs.append(arena, real);
    } else |_| {}
    return dirs.items;
}

/// The rest of `path` below the folder `dir` (`Path::strip_prefix`), or null.
pub fn below(path: []const u8, dir: []const u8) ?[]const u8 {
    const d = std.mem.trimEnd(u8, dir, "/");
    if (path.len <= d.len or !std.mem.startsWith(u8, path, d) or path[d.len] != '/') return null;
    return std.mem.trimStart(u8, path[d.len..], "/");
}

/// How the program at `program` (its real path) was installed: as the gasho-daemon of a folder of `versions_dirs`, or
/// else built from a clone (or run from anywhere else, such as where install.sh unpacked it).
pub fn installOf(program: []const u8, versions_dirs: []const []const u8) Install {
    for (versions_dirs) |dir| {
        const rel = below(program, dir) orelse continue;
        const slash = std.mem.findScalar(u8, rel, '/') orelse continue;
        const v = rel[0..slash];
        if (isVersion(v) and std.mem.eql(u8, std.mem.trimStart(u8, rel[slash..], "/"), PROGRAM)) return .{ .managed = v };
    }
    return .{ .repo = program };
}

/// This program's real path (through ~/.local/bin/gasho-daemon and `current`); "" when it cannot be told.
pub fn thisProgram(arena: Allocator, io: Io) []const u8 {
    const exe: []const u8 = std.process.executablePathAlloc(io, arena) catch return "";
    return fs.canonicalize(arena, io, exe) catch "";
}

/// How this program was installed. The service's copy (placeServiceCopy) is the version it was copied from: this one.
pub fn thisInstall(arena: Allocator, io: Io, layout: Layout) Allocator.Error!Install {
    const program = thisProgram(arena, io);
    if (isServiceCopy(arena, io, program, layout)) return .{ .managed = version };
    return installOf(program, try versionsDirs(arena, io, layout));
}

/// Whether the program at `program` (its real path) is the service's copy of the layout.
pub fn isServiceCopy(arena: Allocator, io: Io, program: []const u8, layout: Layout) bool {
    if (std.mem.eql(u8, program, layout.service_copy)) return true;
    const real = fs.canonicalize(arena, io, layout.service_copy) catch return false;
    return std.mem.eql(u8, program, real);
}

/// The gasho-daemon whose folder has this program's gasho-terminal-host and claude-plugin/: this program's real path,
/// or for the service's copy, which has nothing beside it, its version's in `versions` (a session's terminal runs from
/// there, and Updater.prune keeps the versions processes run from).
pub fn thisReleaseProgram(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    const exe: []const u8 = std.process.executablePathAlloc(io, arena) catch "";
    const program: []const u8 = fs.canonicalize(arena, io, exe) catch exe;
    const layout = try layoutOf(arena);
    if (!isServiceCopy(arena, io, program, layout)) return program;
    const binary = try binaryIn(arena, try versionDir(arena, layout, version));
    return fs.canonicalize(arena, io, binary) catch binary;
}

/// macOS keeps what the user allowed gasho-daemon (the Documents folder and the like: TCC) by the path of the program
/// launchd started first for the service and by its designated requirement. A release's requirement is the same in every
/// version, but each version lies in a folder of its own, so launchd starts a copy at a path that stays
/// (Layout.service_copy, copyArgv), which becomes current's version as it starts (copyStart). Returns the copy to run,
/// null when `program` (its real path) is the copy already.
pub fn placeServiceCopy(arena: Allocator, io: Io, program: []const u8, layout: Layout) !?[]const u8 {
    if (isServiceCopy(arena, io, program, layout)) return null;
    const copy = layout.service_copy;
    const tmp = try std.fmt.allocPrint(arena, "{s}.{d}", .{ copy, std.c.getpid() });
    // A new file renamed over the old one: macOS kills a process whose program is written over in place.
    errdefer fs.removeQuietly(io, tmp);
    try Dir.cwd().copyFile(program, Dir.cwd(), tmp, io, .{});
    try fs.rename(io, tmp, copy);
    return copy;
}

/// What the copy launchd started as the service does first, by the version `current` links to.
pub const CopyStart = union(enum) {
    /// The copy is of that version (or `current` links to none, or to a folder with nothing to run): it runs as it is.
    run,
    /// That version's gasho-daemon (its real path): it is put at the copy's path and run from there.
    replace: []const u8,
    /// The TypeScript gasho-daemon's lib/cli.js in `current`: Node.js runs it, as SERVICE_SCRIPT does.
    typescript: []const u8,
};

pub fn copyStart(arena: Allocator, io: Io, layout: Layout, v: []const u8) Allocator.Error!CopyStart {
    const current = try @import("self_update.zig").currentVersion(arena, io, layout) orelse return .run;
    if (std.mem.eql(u8, current, v)) return .run;
    const binary = try binaryIn(arena, layout.current);
    if (executable(binary)) return .{ .replace = fs.canonicalize(arena, io, binary) catch binary };
    const cli = try cliIn(arena, layout.current);
    if (fs.exists(io, cli)) return .{ .typescript = cli };
    return .run;
}

/// The command to type for gasho-daemon, in messages ("… register", "… run"): the link `gasho-daemon install` puts in
/// ~/.local/bin, or the program built from a clone.
pub fn commandOf(i: Install) []const u8 {
    return switch (i) {
        .repo => |program| program,
        .managed => PROGRAM,
    };
}

/// The path to run gasho-daemon by in a command kept across updates (the hooks' in Claude Code's settings): `current`'s
/// gasho-daemon for an installed version, whose own folder an update removes; the program itself, built from a clone.
pub fn lastingProgramOf(arena: Allocator, i: Install, layout: Layout) Allocator.Error![]const u8 {
    return switch (i) {
        .repo => |program| program,
        .managed => binaryIn(arena, layout.current),
    };
}

/// lastingProgramOf of this program.
pub fn lastingProgram(arena: Allocator, io: Io) Allocator.Error![]const u8 {
    const layout = try layoutOf(arena);
    return lastingProgramOf(arena, try thisInstall(arena, io, layout), layout);
}

/// Where releases are downloaded from: GASHO_DAEMON_RELEASES, else gasho.4rtofl.org/daemon (#24).
pub fn releasesBase() []const u8 {
    if (util.getenv(RELEASES_ENV)) |b| if (b.len > 0) return std.mem.trimEnd(u8, b, "/");
    return DEFAULT_RELEASES;
}

/// What runs on the working server to install gasho-daemon, to switch from the TypeScript one, or to set it up again.
pub fn installCommand(arena: Allocator) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "curl -fsSL {s}/install.sh | sh", .{releasesBase()});
}

/// What the service set up by `gasho-daemon install` runs on Linux, and on macOS until launchd loads the agent of the
/// copy (copyArgv): /bin/sh -c SERVICE_SCRIPT gasho-daemon <node> <current> run. It runs current's gasho-daemon if it
/// has one, else the TypeScript gasho-daemon's lib/cli.js on Node.js. The values are arguments, never quoted into it.
pub const SERVICE_SCRIPT =
    \\n=$1 c=$2; shift 2; [ -x "$c/gasho-daemon" ] && exec "$c/gasho-daemon" "$@"; exec "$n" "$c/node_modules/@4rtofl/gasho-daemon/lib/cli.js" "$@"
;

/// The script the TypeScript gasho-daemon's `service install` writes (0.41.0, 4rtofl/Gasho.Legacy#386), on current's
/// package: /bin/sh -c TS_SERVICE_SCRIPT gasho-daemon <node> <package> native/<machine>/gasho-daemon run.
pub const TS_SERVICE_SCRIPT =
    \\n=$1 d=$2 b=$2/$3; shift 3; [ -x "$b" ] && exec "$b" "$@"; exec "$n" "$d/lib/cli.js" "$@"
;

/// What the service set up by `gasho-daemon install` runs (before "run") through SERVICE_SCRIPT, with `node` for a
/// version without gasho-daemon (the TypeScript one).
pub fn managedArgv(arena: Allocator, node: []const u8, layout: Layout) Allocator.Error![]const []const u8 {
    return arena.dupe([]const u8, &.{ "/bin/sh", "-c", SERVICE_SCRIPT, PROGRAM, node, layout.current });
}

/// What launchd starts (before "run") on macOS for a version `gasho-daemon install` set up: the copy itself.
pub fn copyArgv(arena: Allocator, layout: Layout) Allocator.Error![]const []const u8 {
    return arena.dupe([]const u8, &.{layout.service_copy});
}

/// std::env::consts::OS.
pub const os_name: []const u8 = switch (builtin.os.tag) {
    .macos => "macos",
    else => @tagName(builtin.os.tag),
};

pub const Command = struct { argv: []const []const u8, cwd: []const u8 };

/// What the service runs (before "run") and in which folder: the version that `current` links to (on macOS through the
/// copy, elsewhere through SERVICE_SCRIPT), or the program built from a clone.
pub fn serviceCommand(arena: Allocator, i: Install, node: []const u8, home: []const u8, layout: Layout) Allocator.Error!Command {
    return serviceCommandOn(arena, os_name, i, node, home, layout);
}

/// serviceCommand on the system `os` names (std::env::consts::OS).
pub fn serviceCommandOn(arena: Allocator, os: []const u8, i: Install, node: []const u8, home: []const u8, layout: Layout) Allocator.Error!Command {
    const argv = switch (i) {
        .repo => |program| try arena.dupe([]const u8, &.{program}),
        .managed => if (std.mem.eql(u8, os, "macos")) try copyArgv(arena, layout) else try managedArgv(arena, node, layout),
    };
    return .{ .argv = argv, .cwd = home };
}

// ---- tests (install.rs) ---------------------------------------------------------------------------------------------

const testing = std.testing;

const T = struct {
    arena: std.heap.ArenaAllocator,
    fn init() T {
        return .{ .arena = .init(testing.allocator) };
    }
};

test "versions as version re" {
    try testing.expect(isVersion("0.41.0"));
    try testing.expect(isVersion("123456789.0.1"));
    for ([_][]const u8{ "1234567890.0.1", "0.41", "0.41.0-rc.1", "a.b.c", ".1.2" }) |s| try testing.expect(!isVersion(s));
}

test "the layout is the typescript ones and a release lies flat in its folder" {
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    const l = try layoutIn(a, "/h/.local/share/gasho/daemon");
    try testing.expectEqualStrings("/h/.local/share/gasho/daemon/current", l.current);
    try testing.expectEqualStrings("/h/.local/share/gasho/daemon/trial.json", l.trial_file);
    try testing.expectEqualStrings("/h/.local/share/gasho/daemon/last-error.json", l.last_error_file);
    try testing.expectEqualStrings(
        "/h/.local/share/gasho/daemon/versions/0.41.0/node_modules/@4rtofl/gasho-daemon/lib/cli.js",
        try cliIn(a, try versionDir(a, l, "0.41.0")),
    );
    try testing.expectEqualStrings("/h/.local/share/gasho/daemon/versions/1.0.0/gasho-daemon", try binaryIn(a, try versionDir(a, l, "1.0.0")));
    try testing.expectEqualStrings("/h/.local/share/gasho/daemon/gasho-daemon", l.service_copy);
}

test "the services copy is told by its real path" {
    const io = testing.io;
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-install-");
    defer dir.deinit();
    const real = try dir.join(a, "real");
    try Dir.cwd().createDirPath(io, real);
    // GASHO_DAEMON_HOME through a link: the program's path is the real one.
    const link = try dir.join(a, "link");
    try Dir.cwd().symLink(io, real, link, .{});
    const l = try layoutIn(a, link);
    const binary = try binaryIn(a, try versionDir(a, l, "1.54.0"));
    try Dir.cwd().createDirPath(io, std.fs.path.dirname(binary).?);
    try fs.write(io, binary, "#!/bin/sh\n", .{});
    const v = try fs.canonicalize(a, io, binary);
    const copy = (try placeServiceCopy(a, io, v, l)).?;
    try testing.expect(isServiceCopy(a, io, try fs.canonicalize(a, io, copy), l));
    try testing.expect(isServiceCopy(a, io, l.service_copy, l));
    try testing.expect(!isServiceCopy(a, io, v, l));
}

test "this machine is named as node names it" {
    const m = machine();
    if (builtin.os.tag == .linux and builtin.cpu.arch == .x86_64) try testing.expectEqualStrings("linux-x64", m);
    if (builtin.os.tag == .macos and builtin.cpu.arch == .aarch64) try testing.expectEqualStrings("darwin-arm64", m);
    try testing.expect(m.len > 0);
}

test "how it was installed from where it runs" {
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    const l = try layoutIn(a, "/h/d");
    const dirs = [_][]const u8{ l.versions, "/real/d/versions" };
    const managed = try binaryIn(a, try versionDir(a, l, "1.0.0"));
    try testing.expectEqualStrings("1.0.0", installOf(managed, &dirs).managed);
    // Through the real path of the versions folder.
    try testing.expectEqualStrings("1.0.1", installOf("/real/d/versions/1.0.1/gasho-daemon", &dirs).managed);
    // Not the release's gasho-daemon: some other program in a version's folder, or one deeper in it.
    for ([_][]const u8{
        "/h/d/versions/1.0.0/gasho-terminal-host",
        "/h/d/versions/1.0.0/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon",
        "/h/d/versions/.1.0.0-12-abc/gasho-daemon",
    }) |other| try testing.expect(installOf(other, &dirs) == .repo);
    // Where install.sh unpacked it, and built from a clone.
    try testing.expect(installOf("/tmp/gasho-daemon.XXXX/gasho-daemon", &dirs) == .repo);
    const built = "/src/Gasho.Daemon/target/release/gasho-daemon";
    try testing.expectEqualStrings(built, commandOf(installOf(built, &dirs)));
    try testing.expectEqualStrings("gasho-daemon", commandOf(.{ .managed = "1.0.0" }));
    // The hooks' command outlives the version's folder: an update removes it.
    try testing.expectEqualStrings("/h/d/current/gasho-daemon", try lastingProgramOf(a, installOf(managed, &dirs), l));
    try testing.expectEqualStrings(built, try lastingProgramOf(a, installOf(built, &dirs), l));
}

fn expectArgv(expected: []const []const u8, found: []const []const u8) !void {
    try testing.expectEqual(expected.len, found.len);
    for (expected, found) |e, f| try testing.expectEqualStrings(e, f);
}

test "the service runs current through the script" {
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    const l = try layoutIn(a, "/h/d");
    try expectArgv(&.{ "/bin/sh", "-c", SERVICE_SCRIPT, "gasho-daemon", "/usr/bin/node", "/h/d/current" }, try managedArgv(a, "/usr/bin/node", l));
    const built: Install = .{ .repo = "/src/target/release/gasho-daemon" };
    const c = try serviceCommand(a, built, "/opt/node/bin/node", "/h", l);
    try expectArgv(&.{"/src/target/release/gasho-daemon"}, c.argv);
    try testing.expectEqualStrings("/h", c.cwd);
}

test "on macos the service starts the copy and elsewhere current through the script" {
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    const l = try layoutIn(a, "/h/d");
    const managed: Install = .{ .managed = "1.0.0" };
    const mac = try serviceCommandOn(a, "macos", managed, "/usr/bin/node", "/h", l);
    try expectArgv(&.{"/h/d/gasho-daemon"}, mac.argv);
    try expectArgv(try copyArgv(a, l), mac.argv);
    try testing.expectEqualStrings("/h", mac.cwd);
    const linux = try serviceCommandOn(a, "linux", managed, "/usr/bin/node", "/h", l);
    try expectArgv(try managedArgv(a, "/usr/bin/node", l), linux.argv);
    // Built from a clone: the program itself, on either.
    const built: Install = .{ .repo = "/src/target/release/gasho-daemon" };
    for ([_][]const u8{ "macos", "linux" }) |os| {
        const c = try serviceCommandOn(a, os, built, "/usr/bin/node", "/h", l);
        try expectArgv(&.{"/src/target/release/gasho-daemon"}, c.argv);
    }
}

fn testLink(io: Io, a: Allocator, l: Layout, v: []const u8) !void {
    fs.removeQuietly(io, l.current);
    try Dir.cwd().symLink(io, try join(a, &.{ "versions", v }), l.current, .{});
}

fn testProgram(io: Io, a: Allocator, l: Layout, v: []const u8) ![]const u8 {
    const b = try binaryIn(a, try versionDir(a, l, v));
    try Dir.cwd().createDirPath(io, std.fs.path.dirname(b).?);
    try util.writeProgram(io, b, "#!/bin/sh\n");
    return fs.canonicalize(a, io, b);
}

test "the copy launchd starts runs as it is only when it is of the version current links to" {
    const io = testing.io;
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-install-");
    defer dir.deinit();
    const l = try layoutIn(a, dir.path);
    // Nothing installed yet (no `current`): as it is.
    try testing.expect(try copyStart(a, io, l, "1.2.0") == .run);
    const before = try testProgram(io, a, l, "1.1.0");
    const after = try testProgram(io, a, l, "1.2.0");
    try testLink(io, a, l, "1.2.0");
    try testing.expect(try copyStart(a, io, l, "1.2.0") == .run);
    // An update switched `current` and ended: the copy, still the version before, is replaced with the new one.
    try testing.expectEqualStrings(after, (try copyStart(a, io, l, "1.1.0")).replace);
    // Its trial went back: the copy, now the new version, is replaced with the version before.
    try testLink(io, a, l, "1.1.0");
    try testing.expectEqualStrings(before, (try copyStart(a, io, l, "1.2.0")).replace);
    // The TypeScript gasho-daemon in `current` (gone back to it): Node.js on its lib/cli.js.
    const cli = try cliIn(a, try versionDir(a, l, "0.41.0"));
    try Dir.cwd().createDirPath(io, std.fs.path.dirname(cli).?);
    try fs.write(io, cli, "", .{});
    try testLink(io, a, l, "0.41.0");
    try testing.expectEqualStrings(try cliIn(a, l.current), (try copyStart(a, io, l, "1.2.0")).typescript);
    // A version's folder with neither: as it is.
    try Dir.cwd().createDirPath(io, try versionDir(a, l, "1.3.0"));
    try testLink(io, a, l, "1.3.0");
    try testing.expect(try copyStart(a, io, l, "1.2.0") == .run);
}

test "the script runs current s gasho daemon else the typescript cli js" {
    const io = testing.io;
    var t: T = .init();
    defer t.arena.deinit();
    const a = t.arena.allocator();
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-install-");
    defer dir.deinit();
    const current = try dir.join(a, "current");
    const cli = try cliIn(a, current);
    try Dir.cwd().createDirPath(io, std.fs.path.dirname(cli).?);
    try fs.write(io, cli, "", .{});
    const node = try dir.join(a, "node");
    try util.writeProgram(io, node, "#!/bin/sh\necho node \"$@\"\n");
    const Run = struct {
        fn run(ra: Allocator, rio: Io, n: []const u8, c: []const u8) ![]const u8 {
            var failure: util.RunError = .{};
            return util.run(ra, rio, "/bin/sh", &.{ "-c", SERVICE_SCRIPT, "gasho-daemon", n, c, "run" }, .{}, &failure);
        }
    };
    const by_node = try std.fmt.allocPrint(a, "node {s} run\n", .{cli});
    try testing.expectEqualStrings(by_node, try Run.run(a, io, node, current));
    const binary = try binaryIn(a, current);
    try util.writeProgram(io, binary, "#!/bin/sh\necho binary \"$@\"\n");
    // Not runnable: still cli.js.
    try fs.setMode(io, binary, 0o644);
    try testing.expect(std.mem.startsWith(u8, try Run.run(a, io, node, current), "node "));
    try fs.setMode(io, binary, 0o755);
    try testing.expectEqualStrings("binary run\n", try Run.run(a, io, node, current));
}

test "releases come from gasho 4rtofl org unless told otherwise" {
    // Only reads the variable; the tests do not set it.
    if (util.getenv(RELEASES_ENV) == null) {
        var t: T = .init();
        defer t.arena.deinit();
        try testing.expectEqualStrings("https://gasho.4rtofl.org/daemon", releasesBase());
        try testing.expectEqualStrings("curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh", try installCommand(t.arena.allocator()));
    }
}
