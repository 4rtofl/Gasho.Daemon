// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A Chromium without a window, one per session, in a process group of its own (browser/process.rs). It is spoken to
//! over the file descriptors 3 and 4 (cdp.zig) and listens on no port. Its data folder is the session's, never that of
//! the browser the person uses. It keeps its sandbox: where the working server does not let it have one, it does not
//! start, and the person is told.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const proc = @import("../../base/proc.zig");
const why_zig = @import("../../base/why.zig");
const Why = why_zig.Why;
const util = @import("../../base/util.zig");
const cdp_zig = @import("cdp.zig");
const unique = @import("unique.zig").unique;

const Cdp = cdp_zig.Cdp;

/// How long it may take to answer after it was started.
const start_wait: Io.Duration = .fromSeconds(30);
/// How long it may take to end after it was asked to: it writes its cookies.
const end_wait: Io.Duration = .fromSeconds(3);
/// How many of the last lines it wrote are kept, to tell why it did not start.
const kept_lines = 40;

/// The fineness it draws with. A screen of less is made from it by scaling down; it cannot be raised once it runs
/// (Emulation.setDeviceMetricsOverride's deviceScaleFactor does not reach the screencast).
pub const fineness: f64 = 2.0;

/// Where the machine lets only a program of a package have the sandbox.
pub const install_one = "この working server の設定では、取ってきた Chromium を動かせません（sandbox が使えません）。Chrome をパッケージで入れてから、開き直してください。";

const failed = "Chromium を起動できませんでした";

const args = [_][]const u8{
    "--headless=new",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--no-service-autorun",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-extensions",
    "--disable-sync",
    "--disable-breakpad",
    "--disable-features=MediaRouter,Translate,OptimizationHints",
    // Its own store: neither the person's keyring nor a question about it.
    "--password-store=basic",
    "--use-mock-keychain",
    "--hide-crash-restore-bubble",
    "--mute-audio",
    // A page that is gone back to is read again: one that was kept would tell nothing of itself anew.
    "--disable-back-forward-cache",
    // A tab that is not in front is watched too, by another view.
    "--disable-renderer-backgrounding",
    "--disable-backgrounding-occluded-windows",
    "--disable-background-timer-throttling",
    "--force-device-scale-factor=2",
    "--window-size=1280,800",
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The last lines it wrote.
const Said = struct {
    gpa: Allocator,
    io: Io,
    refs: std.atomic.Value(usize) = .init(1),
    mutex: Io.Mutex = .init,
    lines: std.ArrayList([]u8) = .empty,
    /// Its stderr ended.
    ended: Io.Event = .unset,

    fn release(s: *Said) void {
        if (s.refs.fetchSub(1, .seq_cst) != 1) return;
        const gpa = s.gpa;
        for (s.lines.items) |l| gpa.free(l);
        s.lines.deinit(gpa);
        gpa.destroy(s);
    }

    /// Read to the end, or it would wait to write. Kept only until it runs: a line may hold a page's address.
    fn read(s: *Said, file: Io.File) Io.Cancelable!void {
        defer {
            file.close(s.io);
            s.ended.set(s.io);
            s.release();
        }
        var lines: proc.LineReader = undefined;
        lines.init(s.gpa, s.io, file);
        defer lines.deinit();
        while (true) {
            const line = (lines.next() catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            }) orelse return;
            const copy = s.gpa.dupe(u8, line) catch continue;
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            if (s.lines.items.len == kept_lines) s.gpa.free(s.lines.orderedRemove(0));
            s.lines.append(s.gpa, copy) catch s.gpa.free(copy);
        }
    }
};

pub const Chromium = struct {
    io: Io,
    cdp: *Cdp,
    child: proc.Child,
    group: i32,

    pub fn processGroup(c: *const Chromium) i32 {
        return c.group;
    }

    /// Asks it to end, and ends what is left. When this returns, none of its processes runs.
    pub fn end(c: *Chromium, gpa: Allocator) void {
        const io = c.io;
        // It is ended whatever happens to the task that asks.
        const old = io.swapCancelProtection(.blocked);
        defer _ = io.swapCancelProtection(old);
        {
            var arena: std.heap.ArenaAllocator = .init(gpa);
            defer arena.deinit();
            var why: Why = .{};
            _ = c.cdp.callWithin(arena.allocator(), .fromSeconds(1), null, "Browser.close", json.empty_object, &why) catch {};
        }
        c.cdp.close();
        _ = c.child.waitTimeout(io, end_wait) catch {};
        c.kill();
        _ = c.child.wait(io) catch {};
        // The others of the group are not ours to wait for: they are gone when the group is.
        for (0..50) |_| {
            if (c.group <= 1 or !proc.groupAlive(c.group)) break;
            io.sleep(.fromMilliseconds(20), .awake) catch break;
        }
        c.group = 0;
        c.deinit();
    }

    fn kill(c: *const Chromium) void {
        if (c.group > 1) proc.killGroup(c.group, .KILL);
    }

    /// Kills what runs, at once (Rust's Drop).
    pub fn deinit(c: *Chromium) void {
        c.kill();
        c.cdp.close();
        c.child.deinit(c.io);
        c.cdp.release();
    }
};

/// Starts `program` with its data in `data`, and waits for its first answer. `shim` is a folder that is put first in
/// its PATH, made here. The tasks that serve it run in `group`.
pub fn start(
    gpa: Allocator,
    arena: Allocator,
    io: Io,
    group: *Io.Group,
    program: []const u8,
    data: []const u8,
    shim: []const u8,
    env: []const util.EnvVar,
    why: *Why,
) Error!Chromium {
    const fail = struct {
        fn f(a: Allocator, w: *Why, e: anyerror) Error {
            if (e == error.OutOfMemory) return error.OutOfMemory;
            if (e == error.Canceled) return error.Canceled;
            return w.fail(a, failed ++ "：{s}", .{try why_zig.osError(a, e)});
        }
    }.f;
    Io.Dir.cwd().createDirPath(io, data) catch |e| return fail(arena, why, e);
    var path: []const u8 = "";
    for (env) |v| if (std.mem.eql(u8, v[0], "PATH")) {
        path = v[1];
    };
    path = withShim(arena, io, shim, path) catch |e| return fail(arena, why, e);
    // On Linux the shim is enough, and leaves the page as it is.
    if (builtin.os.tag == .macos) barMail(arena, io, data) catch |e| return fail(arena, why, e);

    const argv = try arena.alloc([]const u8, args.len + 3);
    argv[0] = program;
    @memcpy(argv[1..][0..args.len], &args);
    argv[args.len + 1] = try std.fmt.allocPrint(arena, "--user-data-dir={s}", .{data});
    argv[args.len + 2] = "about:blank";
    const vars = try arena.alloc(proc.EnvVar, env.len + 1);
    for (env, vars[0..env.len]) |v, *o| o.* = .{ .name = v[0], .value = v[1] };
    vars[env.len] = .{ .name = "PATH", .value = path };

    const spawned = spawn(arena, io, argv, vars) catch |e| return fail(arena, why, e);
    var child = spawned.child;
    const said = gpa.create(Said) catch |e| {
        child.deinit(io);
        _ = std.c.close(spawned.socket);
        return e;
    };
    said.* = .{ .gpa = gpa, .io = io };
    defer said.release();
    const stderr = child.stderr.?;
    child.stderr = null;
    _ = said.refs.fetchAdd(1, .seq_cst);
    group.concurrent(io, Said.read, .{ said, stderr }) catch |e| {
        said.release();
        stderr.close(io);
        child.deinit(io);
        _ = std.c.close(spawned.socket);
        return fail(arena, why, e);
    };
    const cdp = Cdp.open(gpa, io, group, spawned.socket) catch |e| {
        child.deinit(io);
        return fail(arena, why, e);
    };
    var chromium: Chromium = .{ .io = io, .cdp = cdp, .child = child, .group = child.pid };
    var hello: Why = .{};
    _ = cdp.callWithin(arena, start_wait, null, "Browser.getVersion", json.empty_object, &hello) catch |e| {
        chromium.deinit();
        if (e != error.Failed) return e;
        // What it wrote last comes as it ends.
        said.ended.waitTimeout(io, .{ .duration = .{ .raw = .fromSeconds(1), .clock = .awake } }) catch |w| switch (w) {
            error.Canceled => return error.Canceled,
            error.Timeout => {},
        };
        said.mutex.lockUncancelable(io);
        defer said.mutex.unlock(io);
        why.text = try whyNot(arena, said.lines.items, hello.text);
        return error.Failed;
    };
    return chromium;
}

const Spawned = struct { child: proc.Child, socket: std.c.fd_t };

/// fork and exec, with the other end of a socket as 3 and 4: std.process.spawn gives no descriptors of one's own.
/// Only async-signal-safe calls in the child.
fn spawn(arena: Allocator, io: Io, argv: []const []const u8, env: []const proc.EnvVar) !Spawned {
    const map = try proc.environMap(arena, env, &.{}, true);
    const path = map.get("PATH") orelse "/bin:/usr/bin";
    const program = try proc.which(arena, io, argv[0], path);
    const c_argv = try arena.allocSentinel(?[*:0]const u8, argv.len, null);
    for (argv, c_argv[0..argv.len]) |arg, *slot| slot.* = try arena.dupeSentinel(u8, arg, 0);
    const block = try map.createPosixBlock(arena, .{});
    const exe = try arena.dupeSentinel(u8, program, 0);

    const dev_null = try Io.Dir.cwd().openFile(io, "/dev/null", .{ .mode = .read_write });
    defer dev_null.close(io);
    // [0] stays, [1] is Chromium's.
    var socket: [2]std.c.fd_t = undefined;
    if (std.c.socketpair(std.c.AF.UNIX, std.c.SOCK.STREAM, 0, &socket) != 0) return error.SystemResources;
    for (socket) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    defer _ = std.c.close(socket[1]);
    errdefer _ = std.c.close(socket[0]);
    var stderr: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&stderr) != 0) return error.SystemResources;
    for (stderr) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    defer _ = std.c.close(stderr[1]);
    errdefer _ = std.c.close(stderr[0]);
    // The child writes its errno here; close-on-exec closes it when the exec works.
    var err_pipe: [2]std.c.fd_t = undefined;
    if (std.c.pipe(&err_pipe) != 0) return error.SystemResources;
    for (err_pipe) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
    defer _ = std.c.close(err_pipe[0]);

    const pid = std.c.fork();
    if (pid < 0) {
        _ = std.c.close(err_pipe[1]);
        return error.SystemResources;
    }
    if (pid == 0) {
        child: {
            _ = std.c.setpgid(0, 0);
            // Out of the way first: they may be 3 or 4 themselves.
            const high = std.c.fcntl(socket[1], std.c.F.DUPFD_CLOEXEC, @as(c_int, 10));
            const report = std.c.fcntl(err_pipe[1], std.c.F.DUPFD_CLOEXEC, @as(c_int, 10));
            const said = std.c.fcntl(stderr[1], std.c.F.DUPFD_CLOEXEC, @as(c_int, 10));
            if (high < 0 or report < 0 or said < 0) break :child;
            err_pipe[1] = report;
            if (std.c.dup2(dev_null.handle, 0) < 0 or std.c.dup2(dev_null.handle, 1) < 0) break :child;
            if (std.c.dup2(said, 2) < 0) break :child;
            // It reads from 3 and writes to 4, both ends of one socket.
            if (std.c.dup2(high, 3) < 0 or std.c.dup2(high, 4) < 0) break :child;
            _ = std.c.execve(exe, c_argv.ptr, block.slice.ptr);
        }
        var errno: c_int = std.c._errno().*;
        _ = std.c.write(err_pipe[1], std.mem.asBytes(&errno), @sizeOf(c_int));
        std.c._exit(127);
    }
    _ = std.c.close(err_pipe[1]);
    var errno: c_int = 0;
    while (true) {
        const n = std.c.read(err_pipe[0], std.mem.asBytes(&errno), @sizeOf(c_int));
        if (n < 0 and std.c.errno(n) == .INTR) continue;
        if (n != @sizeOf(c_int)) break;
        var status: c_int = 0;
        while (std.c.waitpid(pid, &status, 0) < 0 and std.c._errno().* == @backingInt(std.c.E.INTR)) {}
        return switch (@as(std.c.E, @fromBackingInt(@intCast(errno)))) {
            .NOENT => error.FileNotFound,
            .ACCES => error.AccessDenied,
            .PERM => error.PermissionDenied,
            .NOTDIR => error.NotDir,
            else => error.Unexpected,
        };
    }
    return .{
        .socket = socket[0],
        .child = .{
            .pid = pid,
            .group = true,
            .stdin = null,
            .stdout = null,
            .stderr = .{ .handle = stderr[0], .flags = .{ .nonblocking = false } },
        },
    };
}

/// `path` with `shim` first. In `shim` is an xdg-open that does nothing: a link to another program (mailto:) has
/// Chromium run xdg-open, which would open that program on the working server. (macOS has no such command: barMail.)
pub fn withShim(arena: Allocator, io: Io, shim: []const u8, path: []const u8) ![]const u8 {
    const file = try std.fmt.allocPrint(arena, "{s}/xdg-open", .{shim});
    if (!fs.exists(io, file)) {
        try Io.Dir.cwd().createDirPath(io, shim);
        // Written whole before it has its name: another session's Chromium may start now.
        const new = try std.fmt.allocPrint(arena, "{s}/.xdg-open-{s}", .{ shim, try unique(arena) });
        try fs.write(io, new, "#!/bin/sh\nexit 0\n", .{ .mode = 0o755, .chmod = true });
        try fs.rename(io, new, file);
    }
    return std.fmt.allocPrint(arena, "{s}:{s}", .{ shim, path });
}

/// Has the Chromium with its data in `data` refuse every way to a mail address, before it looks for a program. mailto:
/// is the one scheme it opens a program for without a question (external_protocol_handler.cc: GetBlockState); the
/// question about the others is never answered here. The list is that of the policy URLBlocklist, which it reads from
/// its data folder where no policy of the machine sets one (url_blocklist_manager.cc: GetPrefList). Not while it runs.
pub fn barMail(arena: Allocator, io: Io, data: []const u8) !void {
    const folder = try std.fmt.allocPrint(arena, "{s}/Default", .{data});
    const file = try std.fmt.allocPrint(arena, "{s}/Preferences", .{folder});
    var all: json.Value = .null;
    if (try fs.readFileIfExists(arena, io, file)) |bytes| {
        // One that is broken Chromium would not read either.
        all = json.parse(arena, bytes) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => .null,
        };
    }
    const barred = try json.from(arena, .{"mailto:*"});
    const now = if (all.get("policy")) |p| p.get("url_blocklist") else null;
    if (now) |n| {
        if (std.mem.eql(u8, try json.stringifyAlloc(arena, n), "[\"mailto:*\"]")) return;
    }
    if (all != .object) all = .{ .object = .empty };
    var policy = all.get("policy") orelse .null;
    if (policy != .object) policy = .{ .object = .empty };
    try json.put(arena, &policy, "url_blocklist", barred);
    try json.put(arena, &all, "policy", policy);
    try Io.Dir.cwd().createDirPath(io, folder);
    try @import("unique.zig").replace(arena, io, file, try json.stringifyAlloc(arena, all));
}

/// Why it did not start, for the person, from what it wrote.
pub fn whyNot(a: Allocator, said: []const []const u8, otherwise: []const u8) Allocator.Error![]const u8 {
    const has = struct {
        fn f(lines: []const []const u8, part: []const u8) bool {
            for (lines) |l| if (std.mem.find(u8, l, part) != null) return true;
            return false;
        }
    }.f;
    const library = "error while loading shared libraries: ";
    for (said) |l| {
        const at = std.mem.find(u8, l, library) orelse continue;
        const rest = l[at + library.len ..];
        const lib = rest[0 .. std.mem.findScalar(u8, rest, ':') orelse rest.len];
        return std.fmt.allocPrint(a, failed ++ "。working server に {s} がありません。Chrome か Chromium を入れるか、足りないライブラリを入れてください。", .{lib});
    }
    if (has(said, "without --no-sandbox is not supported")) {
        return failed ++ "。root では動きません。gasho-daemon を、ふつうの利用者で動かしてください。";
    }
    if (has(said, "No usable sandbox") or has(said, "SUID sandbox helper")) return install_one;
    var i = said.len;
    while (i > 0) {
        i -= 1;
        if (std.mem.trim(u8, said[i], " \t\r\n\x0b\x0c").len == 0) continue;
        var it: std.unicode.Utf8Iterator = .{ .bytes = said[i], .i = 0 };
        var n: usize = 0;
        while (n < 300) : (n += 1) _ = it.nextCodepoint() orelse break;
        return std.fmt.allocPrint(a, failed ++ "：{s}", .{said[i][0..it.i]});
    }
    return std.fmt.allocPrint(a, failed ++ "：{s}", .{otherwise});
}
