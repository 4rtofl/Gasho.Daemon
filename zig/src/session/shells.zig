// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The shells of the sessions' folders, in terminals of browsers' panels (shells.rs; 4rtofl/Gasho.Epic#84, #100): one
//! login shell per folder, run by gasho-terminal-host as the sessions' terminals are (terminal.zig), so that it
//! outlives the panels, the browsers and restarts of gasho-daemon. Their sockets are in the state folder's shells/,
//! apart from the sessions' terminals/: the list of sessions, `gasho-daemon attach` and the clean-ups of sessions never
//! see them.
//!
//! The Gasho server names each terminal (one browser's panel) that it opens; the daemon attaches each to the shell of
//! its session's folder with a connection of its own (`attach`), so two browsers on one folder are two viewers of one
//! shell, and the shell takes the size of the one opened last. A terminal's output goes to the Gasho server gathered
//! (output_gather_ns, at most output_chunk a message). While the Gasho server's connection has much waiting to be
//! written (pending_limit), output is dropped, and the screen sent again (`reset`) once it has gone; the Gasho server
//! asks the same for a slow browser (terminal.redraw). Keys are never logged: only that a terminal opened, closed or
//! ended.
//!
//! Each terminal attached is a thread that waits (poll) for its shell's output and for what the Gasho server sends it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Value = json.Value;
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const protocol = @import("../proto/protocol.zig");
const unix = @import("../terminal_host/unix.zig");
const sync = @import("../terminal_host/sync.zig");
const terminal = @import("terminal.zig");

/// The shells that may run on one working server at a time (those that exited and still show their end are not
/// counted).
pub const max_shells = 8;
/// How long output is gathered before it is sent.
const output_gather_ns = 20 * std.time.ns_per_ms;
/// The most text one terminal.output carries.
pub const output_chunk = 64 * 1024;
/// The most keys one terminal.input carries.
pub const input_limit = 64 * 1024;
/// Output is dropped while this much waits to be written to the Gasho server, and drawn again once half of it has gone.
pub const pending_limit = 4 * 1024 * 1024;
/// How often a terminal whose output was dropped looks whether it may draw again.
const pending_check_ns = 100 * std.time.ns_per_ms;
/// How long the shell's host may take to take a terminal: with the 5 s of the `hello` before it, less than the 15 s the
/// Gasho server waits for terminal.opened.
const attach_wait_ns = 8 * std.time.ns_per_s;

pub const no_session = "セッションが見つかりません。";
pub const lost = "シェルの端末との接続が切れました。";
pub const no_answer = "シェルが応答していません。少し待って、もう一度開いてください。";

const not_attached = "シェルの端末につなげませんでした: ";

pub const too_many = std.fmt.comptimePrint("この working server で開けるシェルは {d} つまでです。ほかのフォルダーのシェルを終了してください。", .{max_shells});

/// The sizes the Gasho server lets through: 2 to 500 columns, 1 to 200 rows.
pub fn clampSize(cols: i64, rows: i64) struct { u16, u16 } {
    return .{ @intCast(std.math.clamp(cols, 2, 500)), @intCast(std.math.clamp(rows, 1, 200)) };
}

/// The name of the shell of `cwd`: its terminal's socket and systemd scope.
pub fn shellName(arena: Allocator, cwd: []const u8) Allocator.Error![]const u8 {
    var hash: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(cwd, &hash, .{});
    return std.fmt.allocPrint(arena, "gasho-shell-{x}", .{hash[0..8]});
}

/// The user's login shell: SHELL, else the one the user database names, else /bin/sh.
fn loginShell(arena: Allocator, env: []const terminal.EnvVar) Allocator.Error![]const u8 {
    for (env) |v| if (std.mem.eql(u8, v[0], "SHELL") and std.mem.startsWith(u8, v[1], "/")) return v[1];
    if (std.c.getpwuid(std.c.getuid())) |pw| if (pw.shell) |s| {
        const text = std.mem.span(s);
        if (std.mem.startsWith(u8, text, "/")) return arena.dupe(u8, text);
    };
    return "/bin/sh";
}

/// Sends to the Gasho server.
pub const Send = struct {
    context: *anyopaque,
    call: *const fn (*anyopaque, protocol.DaemonToHub) void,
};

/// The bytes waiting to be written to the Gasho server (Hub.pending).
pub const Pending = struct {
    context: *anyopaque,
    call: *const fn (*anyopaque) usize,
};

const ToConn = union(enum) {
    /// A line for the shell's host, "\n" included (owned).
    line: []u8,
    redraw,
    close,
};

const Conn = struct {
    shells: *Shells,
    terminal: []u8,
    shell: []u8,
    socket: unix.Fd,
    /// What the host sent after its first line, not read yet.
    early: std.ArrayList(u8) = .empty,
    /// Told of `commands`.
    wake: [2]std.c.fd_t,
    /// Under Shells.mutex.
    commands: std.ArrayList(ToConn) = .empty,

    fn destroy(c: *Conn) void {
        const gpa = c.shells.gpa;
        for (c.commands.items) |m| if (m == .line) gpa.free(m.line);
        c.commands.deinit(gpa);
        c.early.deinit(gpa);
        unix.close(c.socket);
        unix.close(c.wake[0]);
        unix.close(c.wake[1]);
        gpa.free(c.terminal);
        gpa.free(c.shell);
        gpa.destroy(c);
    }

    /// Under Shells.mutex.
    fn tell(c: *Conn, m: ToConn) void {
        c.commands.append(c.shells.gpa, m) catch {
            if (m == .line) c.shells.gpa.free(m.line);
            return;
        };
        _ = std.c.write(c.wake[1], "w", 1);
    }
};

/// A terminal being opened (Shells.begin). `open_begun` takes it.
pub const Opening = struct {
    terminal: []u8,
    /// Tells it from another opening of the same id.
    token: u64,
};

pub const Shells = struct {
    gpa: Allocator,
    io: Io,
    terminals: terminal.Terminals,
    send: Send,
    pending: Pending,
    mutex: sync.Mutex = .{},
    /// The terminals attached, by the Gasho server's id (the key is the Conn's).
    conns: std.array_hash_map.String(*Conn) = .empty,
    /// Those being opened, by the same ids (keys owned): one closed meanwhile is taken out, and then not attached.
    opening: std.array_hash_map.String(u64) = .empty,
    tokens: u64 = 0,
    /// One shell starts at a time: two opens of one folder start one shell, and the limit is not passed.
    starting: Io.Mutex = .init,
    /// The threads of the terminals attached that have not ended.
    threads: usize = 0,
    ended: sync.Cond = .{},

    /// `dir`: where the shells' sockets are (the state folder's shells/). `env`: what the shells run with (the
    /// sessions' terminals' clean_env, nothing of gasho-daemon's settings). `scopes: false` never puts them in a
    /// systemd scope (for tests).
    pub fn create(gpa: Allocator, io: Io, dir: []const u8, env: []const terminal.EnvVar, host: []const u8, scopes: bool, send: Send, pending: Pending) Allocator.Error!*Shells {
        const s = try gpa.create(Shells);
        errdefer gpa.destroy(s);
        s.* = .{ .gpa = gpa, .io = io, .terminals = try terminal.Terminals.init(gpa, io, dir, env, host, scopes), .send = send, .pending = pending };
        return s;
    }

    /// Detaches every terminal, waits for their threads, and frees.
    pub fn destroy(s: *Shells) void {
        s.closeAll();
        s.mutex.lock();
        while (s.threads > 0) s.ended.wait(&s.mutex);
        s.mutex.unlock();
        for (s.opening.keys()) |k| s.gpa.free(k);
        s.opening.deinit(s.gpa);
        s.conns.deinit(s.gpa);
        s.terminals.deinit();
        s.gpa.destroy(s);
    }

    fn opened(s: *Shells, id: []const u8, err: ?[]const u8) void {
        s.send.call(s.send.context, .{ .@"terminal.opened" = .{ .terminal = id, .@"error" = err } });
    }

    /// terminal.open, as soon as it comes: from now on a close finds the terminal, though its session is still to be
    /// looked for and its shell to be started (openBegun).
    pub fn begin(s: *Shells, id: []const u8) Allocator.Error!Opening {
        // The same id again: the terminal before it is detached first.
        _ = s.closeQuietly(id);
        const own = try s.gpa.dupe(u8, id);
        errdefer s.gpa.free(own);
        s.mutex.lock();
        defer s.mutex.unlock();
        s.tokens += 1;
        const got = try s.opening.getOrPut(s.gpa, own);
        if (!got.found_existing) got.key_ptr.* = try s.gpa.dupe(u8, id);
        got.value_ptr.* = s.tokens;
        return .{ .terminal = own, .token = s.tokens };
    }

    /// Whether the terminal is still to be opened: neither closed meanwhile, nor opened again.
    fn stillOpening(s: *Shells, o: Opening) bool {
        s.mutex.lock();
        defer s.mutex.unlock();
        return if (s.opening.get(o.terminal)) |t| t == o.token else false;
    }

    /// Ends the opening, under `mutex`: whether the terminal was still to be opened. Only then is terminal.open
    /// answered.
    fn endOpeningLocked(s: *Shells, o: Opening) bool {
        const still = if (s.opening.get(o.terminal)) |t| t == o.token else false;
        if (still) {
            const e = s.opening.fetchSwapRemove(o.terminal).?;
            s.gpa.free(e.key);
        }
        return still;
    }

    fn refuse(s: *Shells, o: Opening, err: []const u8) void {
        s.mutex.lock();
        const still = s.endOpeningLocked(o);
        s.mutex.unlock();
        if (still) s.opened(o.terminal, err);
    }

    /// Attaches the terminal of terminal.open to the shell of `cwd` (the folder of the session it names; null when
    /// there is no such session), starting the shell if there is none. Answered with terminal.opened, then the screen;
    /// one closed meanwhile is not attached, and gets no answer. Frees `o`.
    pub fn openBegun(s: *Shells, o: Opening, cwd: ?[]const u8, cols: i64, rows: i64) terminal.Error!void {
        defer s.gpa.free(o.terminal);
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const folder = cwd orelse return s.refuse(o, no_session);
        if (!s.stillOpening(o)) return;
        const c, const r = clampSize(cols, rows);
        const name = try shellName(a, folder);
        if (try s.ensureShell(a, name, folder, c, r)) |why| {
            log("terminal {s}: could not open the shell of {s}: {s}", .{ o.terminal, folder, why });
            return s.refuse(o, why);
        }
        // Attached, it would give the shell its size.
        if (!s.stillOpening(o)) return;
        if (try s.attach(a, o, name, c, r)) |outcome| switch (outcome) {
            .attached => log("terminal {s}: opened the shell of {s}", .{ o.terminal, folder }),
            .failed => |why| {
                log("terminal {s}: could not attach to the shell of {s}: {s}", .{ o.terminal, folder, why });
                s.refuse(o, why);
            },
        };
    }

    /// The shell `name` runs: one that answers is kept, one that exited is closed and started again. One that does not
    /// answer may run on (4rtofl/Gasho.Epic#1366): it is kept too, and the terminal refused. Returns why not.
    fn ensureShell(s: *Shells, a: Allocator, name: []const u8, cwd: []const u8, cols: u16, rows: u16) terminal.Error!?[]const u8 {
        // Asked before `starting` is taken: the wait for a slow host holds up no other terminal.
        switch (try s.ask(a, name)) {
            .silent => return no_answer,
            .host => |h| if (h.exited == null) return null,
            .none => {},
        }
        try s.starting.lock(s.io);
        defer s.starting.unlock(s.io);
        // Another terminal may have started it meanwhile.
        switch (try s.ask(a, name)) {
            .silent => return no_answer,
            .host => |h| {
                if (h.exited == null) return null;
                try s.closeHost(a, name);
            },
            .none => {},
        }
        if (try s.terminals.running(a) >= max_shells) return too_many;
        if (!isDir(s.io, cwd)) return try std.fmt.allocPrint(a, "セッションのフォルダーがありません: {s}", .{cwd});
        var why: Why = .{};
        const env = s.terminals.env;
        _ = s.terminals.startSized(a, .{
            .name = name,
            .cwd = cwd,
            .file = try loginShell(a, env),
            .args = &.{"-l"},
            .env = env,
        }, cols, rows, &why) catch |e| switch (e) {
            error.Failed => return try std.fmt.allocPrint(a, "シェルを起動できませんでした: {s}", .{why.text}),
            else => |other| return other,
        };
        return null;
    }

    const Asked = union(enum) { host: terminal.HostHello, none, silent };

    /// What the host of the shell `name` says about itself; `none` when there is none.
    fn ask(s: *Shells, a: Allocator, name: []const u8) Allocator.Error!Asked {
        var fail: terminal.Fail = .{};
        const h = s.terminals.hello(a, name, &fail) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return if (fail.gone) .none else .silent,
        };
        return .{ .host = h };
    }

    /// Closes the host of the shell `name`, and waits for its socket to go (a host that closes removes it).
    fn closeHost(s: *Shells, a: Allocator, name: []const u8) terminal.Error!void {
        try s.terminals.killTerminal(a, name);
        const socket = try a.dupeSentinel(u8, try s.terminals.socketOf(a, name), 0);
        const until = sync.nowNs() + 2 * std.time.ns_per_s;
        while (std.c.access(socket, 0) == 0 and sync.nowNs() < until) try s.io.sleep(.fromMilliseconds(20), .awake);
    }

    const Attached = union(enum) { attached, failed: []const u8 };

    /// Attaches the terminal to the shell `name`, and passes on what both say; null when it was closed meanwhile (the
    /// connection to the shell's host then ends here).
    fn attach(s: *Shells, a: Allocator, o: Opening, name: []const u8, cols: u16, rows: u16) Allocator.Error!?Attached {
        var buf: [256]u8 = undefined;
        const socket = try s.terminals.socketOf(a, name);
        const deadline = sync.nowNs() + attach_wait_ns;
        const c = unix.connect(socket, attach_wait_ns) catch |e| return .{ .failed = if (e == error.TimedOut)
            no_answer
        else
            try std.fmt.allocPrint(a, not_attached ++ "{s}", .{unix.lastError(&buf)}) };
        var keep = false;
        defer if (!keep) unix.close(c);
        const request = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, try json.from(a, .{ .op = @as([]const u8, "attach"), .cols = cols, .rows = rows }))});
        if (!unix.writeAll(c, request)) return .{ .failed = try std.fmt.allocPrint(a, not_attached ++ "{s}", .{unix.lastError(&buf)}) };
        var got: std.ArrayList(u8) = .empty;
        var chunk: [4096]u8 = undefined;
        while (std.mem.findScalar(u8, got.items, '\n') == null) {
            const left = deadline - sync.nowNs();
            if (left <= 0) return .{ .failed = no_answer };
            unix.setTimeout(c, .read, left);
            const n = unix.read(c, &chunk) orelse {
                if (std.c._errno().* == @backingInt(std.c.E.AGAIN)) return .{ .failed = no_answer };
                return .{ .failed = try std.fmt.allocPrint(a, not_attached ++ "{s}", .{unix.lastError(&buf)}) };
            };
            if (n == 0) return .{ .failed = not_attached ++ "the shell's terminal closed the connection" };
            try got.appendSlice(a, chunk[0..n]);
        }
        unix.setTimeout(c, .read, null);
        const at = std.mem.findScalar(u8, got.items, '\n').?;
        const m = json.parse(a, got.items[0..at]) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return .{ .failed = not_attached ++ "a bad answer" },
        };
        if (Value.asBool(m.get("ok")) != true) {
            return .{ .failed = try std.fmt.allocPrint(a, not_attached ++ "{s}", .{Value.asString(m.get("error")) orelse "refused"}) };
        }

        const conn = try s.gpa.create(Conn);
        conn.* = .{ .shells = s, .terminal = &.{}, .shell = &.{}, .socket = c, .wake = undefined };
        if (std.c.pipe(&conn.wake) != 0) {
            s.gpa.destroy(conn);
            return .{ .failed = not_attached ++ "no pipe" };
        }
        for (conn.wake) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        keep = true;
        errdefer conn.destroy();
        conn.terminal = try s.gpa.dupe(u8, o.terminal);
        conn.shell = try s.gpa.dupe(u8, name);
        try conn.early.appendSlice(s.gpa, got.items[at + 1 ..]);
        {
            s.mutex.lock();
            defer s.mutex.unlock();
            // While `mutex` is held: a close (closeQuietly) finds the terminal in `opening` or then in `conns`.
            try s.conns.ensureUnusedCapacity(s.gpa, 1);
            if (!s.endOpeningLocked(o)) {
                conn.destroy();
                return null;
            }
            s.conns.putAssumeCapacity(conn.terminal, conn);
            s.threads += 1;
        }
        s.opened(o.terminal, null);
        sync.spawn(run, .{ s, conn }) catch {
            s.finish(conn, .{ .exit = .{ .code = null, .err = lost } });
        };
        return .attached;
    }

    /// The thread of one terminal.
    fn run(s: *Shells, conn: *Conn) void {
        const ended = s.pass(conn);
        _ = std.c.shutdown(conn.socket, std.c.SHUT.WR);
        s.finish(conn, ended);
    }

    fn finish(s: *Shells, conn: *Conn, ended: Ended) void {
        s.mutex.lock();
        // Unless a terminal of the same id took its place meanwhile.
        const ours = if (s.conns.get(conn.terminal)) |c| c == conn else false;
        if (ours) _ = s.conns.swapRemove(conn.terminal);
        s.mutex.unlock();
        if (ours) switch (ended) {
            .closed => {},
            .exit => |e| s.send.call(s.send.context, .{ .@"terminal.exit" = .{ .terminal = conn.terminal, .code = e.code, .@"error" = e.err } }),
        };
        conn.destroy();
        s.mutex.lock();
        s.threads -= 1;
        s.ended.broadcast();
        s.mutex.unlock();
    }

    /// Passes the shell's output to the Gasho server and the terminal's keys, sizes and redraws to the shell, until
    /// either ends.
    fn pass(s: *Shells, conn: *Conn) Ended {
        const gpa = s.gpa;
        // The first output is the screen as it is.
        var out: Output = .{ .gpa = gpa, .terminal = conn.terminal, .send = s.send };
        defer out.buf.deinit(gpa);
        var lines: std.ArrayList(u8) = .empty;
        defer lines.deinit(gpa);
        lines.appendSlice(gpa, conn.early.items) catch {};
        conn.early.clearAndFree(gpa);
        // Output is not passed on until the screen comes again: after a redraw, or while too much waits.
        var st: Waiting = .{};
        var check_at: i64 = 0;
        const lost_end: Ended = .{ .exit = .{ .code = null, .err = lost } };
        while (true) {
            if (s.take(conn, &out, &st, &lines)) |ended| return ended;
            const checking = st.dropped and !st.reset;
            var next: ?i64 = st.flush_at;
            if (checking) next = if (next) |n| @min(n, check_at) else check_at;
            var fds = [_]std.c.pollfd{
                .{ .fd = conn.socket, .events = std.c.POLL.IN, .revents = 0 },
                .{ .fd = conn.wake[0], .events = std.c.POLL.IN, .revents = 0 },
            };
            const wait: c_int = if (next) |n| @intCast(std.math.clamp(@divFloor(n - sync.nowNs() + std.time.ns_per_ms - 1, std.time.ns_per_ms), 0, 60_000)) else -1;
            if (std.c.poll(&fds, fds.len, wait) < 0) continue;
            if (fds[1].revents != 0) {
                var drain: [64]u8 = undefined;
                _ = unix.read(conn.wake[0], &drain);
                s.mutex.lock();
                var commands = conn.commands;
                conn.commands = .empty;
                s.mutex.unlock();
                defer {
                    for (commands.items) |m| if (m == .line) gpa.free(m.line);
                    commands.deinit(gpa);
                }
                for (commands.items) |m| switch (m) {
                    .line => |l| if (!unix.writeAll(conn.socket, l)) return lost_end,
                    .redraw => {
                        out.buf.clearRetainingCapacity();
                        st.flush_at = null;
                        st.reset = true;
                        _ = unix.writeAll(conn.socket, "{\"redraw\":true}\n");
                    },
                    .close => return .closed,
                };
            }
            if (fds[0].revents != 0) {
                var chunk: [16 * 1024]u8 = undefined;
                const n = unix.read(conn.socket, &chunk) orelse 0;
                if (n == 0) {
                    out.flush();
                    return lost_end;
                }
                lines.appendSlice(gpa, chunk[0..n]) catch {
                    out.flush();
                    return lost_end;
                };
            }
            const now = sync.nowNs();
            if (st.flush_at) |at| if (now >= at) {
                out.flush();
                st.flush_at = null;
            };
            if (st.dropped and !st.reset and now >= check_at) {
                check_at = now + pending_check_ns;
                if (s.pending.call(s.pending.context) <= pending_limit / 2) {
                    st.reset = true;
                    _ = unix.writeAll(conn.socket, "{\"redraw\":true}\n");
                }
            }
        }
    }

    const Waiting = struct {
        reset: bool = false,
        dropped: bool = false,
        flush_at: ?i64 = null,
    };

    /// Takes the whole lines the host sent; how it ended, when it did.
    fn take(s: *Shells, conn: *Conn, out: *Output, st: *Waiting, lines: *std.ArrayList(u8)) ?Ended {
        _ = conn;
        var from: usize = 0;
        defer lines.replaceRange(s.gpa, 0, from, &.{}) catch {};
        while (std.mem.findScalarPos(u8, lines.items, from, '\n')) |at| {
            const text_line = lines.items[from..at];
            from = at + 1;
            var arena: std.heap.ArenaAllocator = .init(s.gpa);
            defer arena.deinit();
            const m = json.parse(arena.allocator(), text_line) catch continue;
            if (Value.asString(m.get("out"))) |text| {
                if (Value.asBool(m.get("reset")) == true) {
                    st.reset = false;
                    st.dropped = false;
                    out.buf.clearRetainingCapacity();
                    out.reset = true;
                }
                if (st.reset or st.dropped) continue;
                if (s.pending.call(s.pending.context) > pending_limit) {
                    st.dropped = true;
                    out.buf.clearRetainingCapacity();
                    st.flush_at = null;
                    continue;
                }
                out.buf.appendSlice(s.gpa, text) catch {};
                if (out.buf.items.len >= output_chunk) {
                    out.flush();
                    st.flush_at = null;
                } else if (st.flush_at == null) {
                    st.flush_at = sync.nowNs() + output_gather_ns;
                }
            }
            if (m.get("exit")) |exit| {
                out.flush();
                return exitOf(exit);
            }
        }
        return null;
    }

    fn toConn(s: *Shells, id: []const u8, m: ToConn) void {
        s.mutex.lock();
        defer s.mutex.unlock();
        if (s.conns.get(id)) |c| c.tell(m) else if (m == .line) s.gpa.free(m.line);
    }

    fn line(s: *Shells, id: []const u8, x: anytype) Allocator.Error!void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = try json.stringifyAlloc(a, try json.from(a, x));
        s.toConn(id, .{ .line = try std.mem.concat(s.gpa, u8, &.{ text, "\n" }) });
    }

    /// terminal.input: keys typed into the terminal, passed on as they are (never logged).
    pub fn input(s: *Shells, id: []const u8, data: []const u8) Allocator.Error!void {
        if (data.len <= input_limit) try s.line(id, .{ .in = data });
    }

    /// terminal.resize: the terminal's size, which the shell takes while it is the one opened last.
    pub fn resize(s: *Shells, id: []const u8, cols: i64, rows: i64) Allocator.Error!void {
        const c, const r = clampSize(cols, rows);
        try s.line(id, .{ .resize = [2]u16{ c, r } });
    }

    /// terminal.redraw: the screen again, `reset`.
    pub fn redraw(s: *Shells, id: []const u8) void {
        s.toConn(id, .redraw);
    }

    fn closeQuietly(s: *Shells, id: []const u8) bool {
        s.mutex.lock();
        defer s.mutex.unlock();
        const was_opening = s.opening.fetchSwapRemove(id);
        if (was_opening) |e| s.gpa.free(e.key);
        const conn = s.conns.fetchSwapRemove(id);
        if (conn) |c| c.value.tell(.close);
        return conn != null or was_opening != null;
    }

    /// terminal.close: detaches the terminal; the shell runs on.
    pub fn close(s: *Shells, id: []const u8) void {
        if (s.closeQuietly(id)) log("terminal {s}: closed", .{id});
    }

    /// terminal.end: ends the terminal's shell. Every terminal attached to it hears the end from its host, and gets
    /// terminal.exit.
    pub fn end(s: *Shells, id: []const u8) terminal.Error!void {
        var arena: std.heap.ArenaAllocator = .init(s.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const shell = blk: {
            s.mutex.lock();
            defer s.mutex.unlock();
            const c = s.conns.get(id) orelse return;
            break :blk try a.dupe(u8, c.shell);
        };
        log("terminal {s}: ended its shell", .{id});
        try s.terminals.killTerminal(a, shell);
    }

    /// The connection to the Gasho server is new: the terminals of the one before are gone (the browsers open them
    /// again).
    pub fn closeAll(s: *Shells) void {
        s.mutex.lock();
        defer s.mutex.unlock();
        for (s.opening.keys()) |k| s.gpa.free(k);
        s.opening.clearRetainingCapacity();
        for (s.conns.values()) |c| c.tell(.close);
        s.conns.clearRetainingCapacity();
    }
};

fn isDir(io: Io, path: []const u8) bool {
    const st = Io.Dir.cwd().statFile(io, path, .{}) catch return false;
    return st.kind == .directory;
}

pub const Ended = union(enum) {
    exit: struct { code: ?i64, err: ?[]const u8 },
    closed,
};

/// The end the host tells: the shell's code (128 + the signal that ended it, as shells tell it), none when it was
/// ended (terminal.end: the host tells -1).
pub fn exitOf(exit: Value) Ended {
    const signal = Value.asInt(exit.get("signal"));
    const code: ?i64 = if (signal != null and signal.? != 0)
        128 + signal.?
    else if (Value.asInt(exit.get("code"))) |c| (if (c >= 0) c else null) else null;
    return .{ .exit = .{ .code = code, .err = null } };
}

/// The output gathered for one terminal.
pub const Output = struct {
    gpa: Allocator,
    terminal: []const u8,
    buf: std.ArrayList(u8) = .empty,
    reset: bool = true,
    send: Send,

    pub fn flush(o: *Output) void {
        var rest: []const u8 = o.buf.items;
        while (rest.len > 0) {
            var at = @min(rest.len, output_chunk);
            while (at < rest.len and (rest[at] & 0xc0) == 0x80) at -= 1;
            o.send.call(o.send.context, .{ .@"terminal.output" = .{ .terminal = o.terminal, .data = rest[0..at], .reset = if (o.reset) true else null } });
            o.reset = false;
            rest = rest[at..];
        }
        o.buf.clearRetainingCapacity();
    }
};
