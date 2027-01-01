// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The terminal of one session that gasho-daemon started (terminal-host/src/main.rs): the same socket protocol
//! (HOST_PROTOCOL in terminal.ts) and the same settings file as the Rust host and the Node.js one. One runs for each
//! session and goes on while gasho-daemon is updated or restarted, so it is reached by the socket protocol alone.
//!
//! Its threads: the main one (SIGTERM, SIGHUP), one reading the program, one waiting for it, one writing into it, one
//! accepting, one for each connection and one for each viewer. All sleep while there is nothing to read or write.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const Value = json.Value;
const sync = @import("sync.zig");
const unix = @import("unix.zig");
const pty = @import("pty.zig");
const screen = @import("screen.zig");
const term_mod = @import("term.zig");
const Term = term_mod.Term;

pub const protocol = 1;
/// How long the last screen of a program that exited stays readable (the daemon logs the end of a failed launch).
const exited_keep_ms = 60_000;
/// How long the program has to end after SIGHUP before it is killed.
const hangup_wait_ns = 3 * std.time.ns_per_s;
/// Lines before the screen that `attach` shows too.
const attach_scrollback = 1000;
pub const scrollback = 5000;
/// Between two keys (KEY_GAP_MS in terminal.ts).
const key_gap_ms = 25;
/// How long the last output of a program that exited may take to be read, before the viewers are told of the end.
const last_output_wait_ns = 500 * std.time.ns_per_ms;

const min_cols: u16 = 2;
const min_rows: u16 = 1;

pub const Config = struct {
    name: []const u8,
    socket: []const u8,
    file: []const u8,
    args: []const []const u8,
    cwd: []const u8,
    env: []const pty.EnvVar,
    cols: u16,
    rows: u16,
};

/// The settings file of a host. On failure `why` says why; all is in `arena`.
pub fn readConfig(arena: Allocator, path: []const u8, why: *[]const u8) error{ Failed, OutOfMemory }!Config {
    const fail = struct {
        fn f(a: Allocator, w: *[]const u8, comptime format: []const u8, args: anytype) error{ Failed, OutOfMemory } {
            w.* = try std.fmt.allocPrint(a, format, args);
            return error.Failed;
        }
    }.f;
    const text = readWhole(arena, path) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => {
            var buf: [256]u8 = undefined;
            return fail(arena, why, "cannot read {s}: {s}", .{ path, unix.lastError(&buf) });
        },
    };
    if (!std.unicode.utf8ValidateSlice(text)) return fail(arena, why, "cannot read {s}: stream did not contain valid UTF-8", .{path});
    var diag: json.Diagnostic = undefined;
    const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return fail(arena, why, "{s} is not JSON: {f}", .{ path, diag }),
    };
    const missing = struct {
        fn f(a: Allocator, w: *[]const u8, p: []const u8, key: []const u8) error{ Failed, OutOfMemory } {
            w.* = try std.fmt.allocPrint(a, "{s} has no {s}", .{ p, key });
            return error.Failed;
        }
    }.f;
    var cfg: Config = undefined;
    cfg.name = Value.asString(v.get("name")) orelse return missing(arena, why, path, "name");
    cfg.socket = Value.asString(v.get("socket")) orelse return missing(arena, why, path, "socket");
    cfg.file = Value.asString(v.get("file")) orelse return missing(arena, why, path, "file");
    var args: std.ArrayList([]const u8) = .empty;
    if (Value.asArray(v.get("args"))) |a| for (a) |x| if (x == .string) try args.append(arena, x.string);
    cfg.args = args.items;
    cfg.cwd = Value.asString(v.get("cwd")) orelse return missing(arena, why, path, "cwd");
    var env: std.ArrayList(pty.EnvVar) = .empty;
    if (Value.asObject(v.get("env"))) |o| for (o.keys(), o.values()) |k, x| {
        if (x == .string) try env.append(arena, .{ .key = k, .value = x.string });
    };
    cfg.env = env.items;
    const sizeOf = struct {
        fn f(x: ?Value) ?u16 {
            const n = Value.asU64(x) orelse return null;
            return std.math.cast(u16, n);
        }
    }.f;
    cfg.cols = sizeOf(v.get("cols")) orelse return missing(arena, why, path, "cols");
    cfg.rows = sizeOf(v.get("rows")) orelse return missing(arena, why, path, "rows");
    return cfg;
}

fn readWhole(arena: Allocator, path: []const u8) error{ Failed, OutOfMemory }![]const u8 {
    const file = try arena.dupeSentinel(u8, path, 0);
    const fd = std.c.open(file, .{ .CLOEXEC = true });
    if (fd < 0) return error.Failed;
    defer unix.close(fd);
    return unix.readToEnd(arena, fd) orelse error.Failed;
}

const Exit = struct {
    code: i32,
    signal: i32,

    fn json_(e: Exit, arena: Allocator) Allocator.Error!Value {
        if (e.signal != 0) return json.from(arena, .{ .code = e.code, .signal = e.signal });
        return json.from(arena, .{ .code = e.code });
    }
};

/// A line that may wait for several viewers.
const Line = struct {
    gpa: Allocator,
    refs: std.atomic.Value(u32) = .init(1),
    text: []const u8,

    /// `value` as one line. The caller has one reference.
    fn create(gpa: Allocator, value: Value) Allocator.Error!*Line {
        const body = try json.stringifyAlloc(gpa, value);
        defer gpa.free(body);
        const text = try std.mem.concat(gpa, u8, &.{ body, "\n" });
        errdefer gpa.free(text);
        const l = try gpa.create(Line);
        l.* = .{ .gpa = gpa, .text = text };
        return l;
    }

    fn ref(l: *Line) *Line {
        _ = l.refs.fetchAdd(1, .monotonic);
        return l;
    }

    fn unref(l: *Line) void {
        if (l.refs.fetchSub(1, .acq_rel) == 1) {
            l.gpa.free(l.text);
            l.gpa.destroy(l);
        }
    }
};

/// The lines for one viewer, written by a thread of its own, so that a slow one holds up nothing else. Referenced by
/// that thread and by the connection that attached.
const Channel = struct {
    const Msg = struct { line: *Line, end: bool };

    gpa: Allocator,
    mutex: sync.Mutex = .{},
    more: sync.Cond = .{},
    items: std.ArrayList(Msg) = .empty,
    /// The connection is over: the writer ends once it has written what is there.
    closed: bool = false,
    /// The writer has ended: nothing more is taken.
    dead: bool = false,
    refs: std.atomic.Value(u32) = .init(2),
    fd: unix.Fd,

    fn send(c: *Channel, line: *Line, end: bool) void {
        c.mutex.lock();
        defer c.mutex.unlock();
        if (c.dead) return;
        c.items.append(c.gpa, .{ .line = line, .end = end }) catch return;
        _ = line.ref();
        c.more.signal();
    }

    fn close(c: *Channel) void {
        c.mutex.lock();
        c.closed = true;
        c.more.signal();
        c.mutex.unlock();
    }

    fn unref(c: *Channel) void {
        if (c.refs.fetchSub(1, .acq_rel) == 1) {
            for (c.items.items) |m| m.line.unref();
            c.items.deinit(c.gpa);
            unix.close(c.fd);
            c.gpa.destroy(c);
        }
    }

    fn write(c: *Channel) void {
        defer c.unref();
        while (true) {
            c.mutex.lock();
            while (c.items.items.len == 0 and !c.closed) c.more.wait(&c.mutex);
            if (c.items.items.len == 0) {
                c.dead = true;
                c.mutex.unlock();
                return;
            }
            const m = c.items.orderedRemove(0);
            c.mutex.unlock();
            const ok = unix.writeAll(c.fd, m.line.text);
            m.line.unref();
            if (m.end) unix.shutdownWrite(c.fd);
            if (!ok or m.end) {
                c.mutex.lock();
                c.dead = true;
                c.mutex.unlock();
                return;
            }
        }
    }
};

const Viewer = struct { id: u64, cols: u16, rows: u16, channel: *Channel };

/// What is typed into the program, in order.
const Typed = struct {
    mutex: sync.Mutex = .{},
    more: sync.Cond = .{},
    items: std.ArrayList([]u8) = .empty,
};

const State = struct {
    term: Term,
    /// The program's side of the terminal is closed, and everything it wrote has been read.
    drained: bool = false,
    viewers: std.ArrayList(Viewer) = .empty,
    next_viewer: u64 = 0,
    closing: bool = false,
};

pub const Host = struct {
    gpa: Allocator,
    cfg: Config,
    config_file: []const u8,
    started_at: i64,
    pid: std.c.pid_t,
    master: unix.Fd,
    typed: Typed = .{},
    /// Set once the program has exited. This and `viewers` are apart from `state`, which is held while much output is
    /// drawn: `hello` is answered without waiting for it (gasho-daemon asks it whether the terminal is there).
    exited: std.atomic.Value(u8) = .init(0),
    exit: Exit = .{ .code = 0, .signal = 0 },
    /// How many `state.viewers` there are.
    viewers: std.atomic.Value(usize) = .init(0),
    mutex: sync.Mutex = .{},
    changed: sync.Cond = .{},
    state: State,

    /// The host of the program `program`, which runs already.
    pub fn create(gpa: Allocator, cfg: Config, config_file: []const u8, started_at: i64, program: pty.Spawned) Allocator.Error!*Host {
        const h = try gpa.create(Host);
        h.* = .{
            .gpa = gpa,
            .cfg = cfg,
            .config_file = config_file,
            .started_at = started_at,
            .pid = program.pid,
            .master = program.master,
            .state = .{ .term = undefined },
        };
        h.state.term = .init(cfg.cols, cfg.rows, scrollback, answer, h);
        return h;
    }

    /// Frees it (tests only: a host that runs ends by leaving the process).
    pub fn destroy(h: *Host) void {
        h.state.term.deinit();
        h.state.viewers.deinit(h.gpa);
        for (h.typed.items.items) |b| h.gpa.free(b);
        h.typed.items.deinit(h.gpa);
        h.gpa.destroy(h);
    }

    /// A line of the host's log, on stdout. One that cannot be written (the log is on a full disk) is dropped.
    pub fn log(h: *Host, comptime format: []const u8, args: anytype) void {
        var t: [32]u8 = undefined;
        // Whole: the arguments of a session's program may be long.
        const what = std.fmt.allocPrint(h.gpa, format, args) catch return;
        defer h.gpa.free(what);
        const line = std.fmt.allocPrint(h.gpa, "{s} [terminal {s}] {s}\n", .{ util.isoTime(&t, util.nowMs()), h.cfg.name, what }) catch return;
        defer h.gpa.free(line);
        _ = unix.writeAll(1, line);
    }

    fn hasExited(h: *Host) bool {
        return h.exited.load(.acquire) != 0;
    }

    fn hello(h: *Host, arena: Allocator) Allocator.Error!Value {
        var v = try json.from(arena, .{
            .ok = true,
            .version = protocol,
            .name = h.cfg.name,
            .pid = h.pid,
            .hostPid = std.c.getpid(),
            .cwd = h.cfg.cwd,
            .startedAt = h.started_at,
            .viewers = h.viewers.load(.seq_cst),
        });
        if (h.hasExited()) try json.put(arena, &v, "exited", try h.exit.json_(arena));
        return v;
    }

    /// The viewers are others now: how many `hello` tells, and the size of the terminal. The lock is held.
    fn viewersChanged(h: *Host) void {
        h.viewers.store(h.state.viewers.items.len, .seq_cst);
        h.resizeToViewers();
    }

    /// The size of the newest viewer, or the terminal's own when nobody is attached. The lock is held.
    fn resizeToViewers(h: *Host) void {
        const last = h.state.viewers.getLastOrNull();
        const cols = if (last) |v| v.cols else h.cfg.cols;
        const rows = if (last) |v| v.rows else h.cfg.rows;
        const info = h.state.term.info();
        if (cols == info.cols and rows == info.rows) return;
        h.state.term.resize(cols, rows);
        if (!h.hasExited()) pty.resize(h.master, cols, rows);
    }

    fn typeIn(h: *Host, bytes: []const u8) void {
        const copy = h.gpa.dupe(u8, bytes) catch return;
        h.typed.mutex.lock();
        defer h.typed.mutex.unlock();
        h.typed.items.append(h.gpa, copy) catch return h.gpa.free(copy);
        h.typed.more.signal();
    }

    /// The terminal's answers to the program's questions (device attributes, cursor position, …) go to the program.
    fn answer(ctx: ?*anyopaque, ptr: [*]const u8, len: usize) callconv(.c) void {
        const h: *Host = @ptrCast(@alignCast(ctx.?));
        // Where Alacritty's answers differ from xterm.js's (the Node.js host's), xterm.js's: a program that tells
        // terminals apart by them sees the same one on both hosts.
        const text = xtermAnswer(ptr[0..len]) orelse return;
        h.typeIn(text);
    }

    fn lineOf(h: *Host, value: Value) ?*Line {
        return Line.create(h.gpa, value) catch null;
    }

    /// What is on the screen now, with the lines above it and the modes the program set, drawn from a cleared screen.
    /// The lock is held.
    fn screenLine(h: *Host, reset: bool) ?*Line {
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const drawn = screen.serialize(a, h.state.term, attach_scrollback) catch return null;
        const text = std.mem.concat(a, u8, &.{ "\x1b[H\x1b[2J", drawn }) catch return null;
        const value = if (reset)
            json.from(a, .{ .out = text, .reset = true }) catch return null
        else
            json.from(a, .{ .out = text }) catch return null;
        return h.lineOf(value);
    }

    fn send(channel: *Channel, line: ?*Line, last: bool) void {
        const l = line orelse return;
        defer l.unref();
        channel.send(l, last);
    }

    fn exitLine(h: *Host, arena: Allocator) ?*Line {
        const exit: Value = if (h.hasExited())
            h.exit.json_(arena) catch return null
        else
            json.from(arena, .{ .code = -1 }) catch return null;
        return h.lineOf(json.from(arena, .{ .exit = exit }) catch return null);
    }

    const Attached = struct { id: u64, channel: *Channel };

    fn attach(h: *Host, c: unix.Fd, m: Value) ?Attached {
        const fd = std.c.dup(c);
        if (fd < 0) return null;
        _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        const channel = h.gpa.create(Channel) catch {
            unix.close(fd);
            return null;
        };
        channel.* = .{ .gpa = h.gpa, .fd = fd };
        sync.spawn(Channel.write, .{channel}) catch {
            channel.refs.store(1, .release);
            channel.unref();
            return null;
        };
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        h.mutex.lock();
        defer h.mutex.unlock();
        const id = h.state.next_viewer;
        h.state.next_viewer += 1;
        h.state.viewers.append(h.gpa, .{
            .id = id,
            .cols = size(m.get("cols"), min_cols, h.cfg.cols),
            .rows = size(m.get("rows"), min_rows, h.cfg.rows),
            .channel = channel,
        }) catch {
            channel.close();
            channel.unref();
            return null;
        };
        h.viewersChanged();
        send(channel, h.lineOf(json.from(a, .{ .ok = true }) catch .null), false);
        // The screen now; the program redraws its part on the resize too.
        send(channel, h.screenLine(false), false);
        if (h.hasExited()) send(channel, h.exitLine(a), true);
        return .{ .id = id, .channel = channel };
    }

    fn viewerInput(h: *Host, id: u64, m: Value) void {
        // The viewer dropped output it could not pass on (gasho-daemon, for a slow browser): the screen again, marked
        // `reset`, after what was sent before it. Its size stays where it is among the viewers, unlike attaching again.
        if (Value.asBool(m.get("redraw")) == true) {
            h.mutex.lock();
            defer h.mutex.unlock();
            for (h.state.viewers.items) |v| if (v.id == id) {
                send(v.channel, h.screenLine(true), false);
                break;
            };
        }
        if (Value.asString(m.get("in"))) |text| h.typeIn(text);
        if (Value.asArray(m.get("resize"))) |r| {
            h.mutex.lock();
            defer h.mutex.unlock();
            const cols = size(if (r.len > 0) r[0] else null, min_cols, h.cfg.cols);
            const rows = size(if (r.len > 1) r[1] else null, min_rows, h.cfg.rows);
            for (h.state.viewers.items) |*v| if (v.id == id) {
                v.cols = cols;
                v.rows = rows;
                break;
            };
            h.resizeToViewers();
        }
    }

    const Answer = union(enum) { line: Value, sent, refused: []const u8 };

    /// Answers one request.
    fn handle(h: *Host, arena: Allocator, c: unix.Fd, m: Value) Allocator.Error!Answer {
        const op = m.get("op");
        const name = Value.asString(op) orelse "";
        if (std.mem.eql(u8, name, "hello")) return .{ .line = try h.hello(arena) };
        if (std.mem.eql(u8, name, "screen")) {
            h.mutex.lock();
            defer h.mutex.unlock();
            const ansi = try screen.dumpScreen(arena, h.state.term);
            return .{ .line = try json.from(arena, .{ .ok = true, .ansi = ansi }) };
        }
        if (std.mem.eql(u8, name, "keys")) {
            if (h.hasExited()) return .{ .refused = "the program has exited" };
            var keys: std.ArrayList([]const u8) = .empty;
            if (Value.asArray(m.get("keys"))) |a| for (a) |k| try keys.append(arena, try jsString(arena, k));
            var buf: [4]u8 = undefined;
            // Every name is checked before the first key is pressed: no half of a request is typed.
            for (keys.items) |k| {
                if (screen.keyBytes(k, false, &buf) == null) return .{ .refused = try screen.unknownKey(arena, k) };
            }
            for (keys.items) |k| {
                h.mutex.lock();
                const app_cursor = h.state.term.info().mode & term_mod.mode.app_cursor != 0;
                h.mutex.unlock();
                h.typeIn(screen.keyBytes(k, app_cursor, &buf).?);
                sync.sleepMs(key_gap_ms);
            }
            return .{ .line = try json.from(arena, .{ .ok = true }) };
        }
        if (std.mem.eql(u8, name, "paste")) {
            if (h.hasExited()) return .{ .refused = "the program has exited" };
            const text: []const u8 = switch (m.get("text") orelse .null) {
                .null => "",
                else => |v| try jsString(arena, v),
            };
            h.mutex.lock();
            const bracketed = h.state.term.info().mode & term_mod.mode.bracketed_paste != 0;
            h.mutex.unlock();
            h.typeIn(try screen.pasteBytes(arena, text, bracketed));
            return .{ .line = try json.from(arena, .{ .ok = true }) };
        }
        if (std.mem.eql(u8, name, "kill")) {
            _ = unix.writeAll(c, "{\"ok\":true}\n");
            unix.shutdownWrite(c);
            h.shutdown("asked to");
            return .sent;
        }
        const said = if (op) |v| try jsString(arena, v) else "undefined";
        return .{ .refused = try std.fmt.allocPrint(arena, "unknown request: {s}", .{said}) };
    }

    /// Serves one connection until it ends; closes it.
    pub fn serve(h: *Host, c: unix.Fd) void {
        defer unix.close(c);
        var viewer: ?Attached = null;
        var buf: std.ArrayList(u8) = .empty;
        defer buf.deinit(h.gpa);
        var chunk: [8192]u8 = undefined;
        var from: usize = 0;
        // One request at a time per connection, in order.
        var open = true;
        while (open) {
            const n = unix.read(c, &chunk) orelse break;
            if (n == 0) open = false;
            buf.appendSlice(h.gpa, chunk[0..n]) catch break;
            while (true) {
                const rest = buf.items[from..];
                const at = std.mem.findScalar(u8, rest, '\n') orelse if (!open and rest.len > 0) rest.len else break;
                h.request(c, &viewer, rest[0..at]);
                from += @min(at + 1, rest.len);
            }
            buf.replaceRange(h.gpa, 0, from, &.{}) catch break;
            from = 0;
        }
        if (viewer) |v| {
            h.mutex.lock();
            for (h.state.viewers.items, 0..) |x, i| if (x.id == v.id) {
                _ = h.state.viewers.orderedRemove(i);
                break;
            };
            h.viewersChanged();
            h.mutex.unlock();
            v.channel.close();
            v.channel.unref();
        }
    }

    fn request(h: *Host, c: unix.Fd, viewer: *?Attached, raw: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(h.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = util.utf8Lossy(a, raw) catch return;
        if (js.trim(text).len == 0) return;
        const m = json.parse(a, text) catch {
            const refused = "{\"ok\":false,\"error\":\"not JSON\"}\n";
            if (viewer.*) |v| {
                send(v.channel, h.lineOf(json.from(a, .{ .ok = false, .@"error" = @as([]const u8, "not JSON") }) catch .null), false);
            } else _ = unix.writeAll(c, refused);
            return;
        };
        if (viewer.*) |v| return h.viewerInput(v.id, m);
        if (std.mem.eql(u8, Value.asString(m.get("op")) orelse "", "attach")) {
            viewer.* = h.attach(c, m);
            return;
        }
        const answered = h.handle(a, c, m) catch return;
        const value: Value = switch (answered) {
            .line => |v| v,
            .sent => return,
            .refused => |e| json.from(a, .{ .ok = false, .@"error" = e }) catch return,
        };
        const line = h.lineOf(value) orelse return;
        defer line.unref();
        _ = unix.writeAll(c, line.text);
    }

    pub fn readProgram(h: *Host) void {
        const buf = h.gpa.alloc(u8, 64 * 1024) catch return;
        defer h.gpa.free(buf);
        var carry: std.ArrayList(u8) = .empty;
        defer carry.deinit(h.gpa);
        while (true) {
            // EIO: the program's side is closed (Linux).
            const n = unix.read(h.master, buf) orelse break;
            if (n == 0) break;
            var arena: std.heap.ArenaAllocator = .init(h.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            const text = decode(a, h.gpa, &carry, buf[0..n]) catch continue;
            h.mutex.lock();
            defer h.mutex.unlock();
            h.state.term.process(buf[0..n]);
            if (text.len == 0 or h.state.viewers.items.len == 0) continue;
            const line = h.lineOf(json.from(a, .{ .out = text }) catch continue) orelse continue;
            defer line.unref();
            for (h.state.viewers.items) |v| v.channel.send(line, false);
        }
        h.mutex.lock();
        h.state.drained = true;
        h.mutex.unlock();
        h.changed.broadcast();
    }

    pub fn writeProgram(h: *Host) void {
        while (true) {
            h.typed.mutex.lock();
            while (h.typed.items.items.len == 0) h.typed.more.wait(&h.typed.mutex);
            const bytes = h.typed.items.orderedRemove(0);
            h.typed.mutex.unlock();
            defer h.gpa.free(bytes);
            if (h.hasExited()) continue;
            _ = unix.writeAll(h.master, bytes);
        }
    }

    pub fn waitProgram(h: *Host) void {
        var status: c_int = 0;
        while (true) {
            const r = std.c.waitpid(h.pid, &status, 0);
            if (r == h.pid) break;
            if (r < 0 and std.c._errno().* != @backingInt(std.c.E.INTR)) break;
        }
        const s: u32 = @bitCast(status);
        h.exit = if (std.c.W.IFSIGNALED(s))
            .{ .code = 0, .signal = @intCast(@intFromEnum(std.c.W.TERMSIG(s))) }
        else
            .{ .code = std.c.W.EXITSTATUS(s), .signal = 0 };
        h.exited.store(1, .release);
        // shutdown looks at `exited` with the lock held, then waits to be told: it is not told between the two.
        h.mutex.lock();
        h.mutex.unlock();
        h.changed.broadcast();
        if (h.exit.signal != 0)
            h.log("the program exited (signal {d})", .{h.exit.signal})
        else
            h.log("the program exited (code {d})", .{h.exit.code});
        {
            // Its last output reaches the viewers first.
            h.mutex.lock();
            defer h.mutex.unlock();
            const deadline = sync.nowNs() + last_output_wait_ns;
            while (!h.state.drained) if (!h.changed.waitUntil(&h.mutex, deadline)) break;
            var arena: std.heap.ArenaAllocator = .init(h.gpa);
            defer arena.deinit();
            if (h.exitLine(arena.allocator())) |farewell| {
                defer farewell.unref();
                for (h.state.viewers.items) |v| v.channel.send(farewell, true);
            }
        }
        sync.sleepMs(exited_keep_ms);
        h.shutdown("the program exited a while ago");
    }

    /// Ends the program (SIGHUP, then SIGKILL) and the host, and removes the socket, the settings and the log.
    pub fn shutdown(h: *Host, reason: []const u8) void {
        {
            h.mutex.lock();
            defer h.mutex.unlock();
            if (h.state.closing) return;
            h.state.closing = true;
            h.log("closing: {s}", .{reason});
            var arena: std.heap.ArenaAllocator = .init(h.gpa);
            defer arena.deinit();
            if (h.exitLine(arena.allocator())) |farewell| {
                defer farewell.unref();
                for (h.state.viewers.items) |v| v.channel.send(farewell, true);
            }
        }
        // The log is kept only when the host dies without closing (its end tells why).
        removeFile(h.gpa, h.cfg.socket);
        removeFile(h.gpa, h.config_file);
        if (logFileOf(h.gpa, h.config_file, h.cfg.name)) |file| {
            removeFile(h.gpa, file);
            h.gpa.free(file);
        } else |_| {}
        if (h.hasExited()) leave();
        _ = std.c.kill(h.pid, .HUP);
        {
            h.mutex.lock();
            defer h.mutex.unlock();
            const deadline = sync.nowNs() + hangup_wait_ns;
            while (!h.hasExited()) if (!h.changed.waitUntil(&h.mutex, deadline)) break;
        }
        if (h.hasExited()) leave();
        _ = std.c.kill(h.pid, .KILL);
        std.c.exit(0);
    }

    /// A moment for the last answers to leave.
    fn leave() noreturn {
        sync.sleepMs(100);
        std.c.exit(0);
    }

    /// Takes connections on the socket, each on a thread of its own.
    pub fn listen(h: *Host) void {
        // A socket left behind by a host that died: gasho-daemon starts no terminal under a name that a host listens on.
        removeFile(h.gpa, h.cfg.socket);
        const listener = unix.listen(h.cfg.socket) catch {
            var buf: [256]u8 = undefined;
            // What std's UnixListener says of a path that no address holds.
            h.log("cannot listen: {s}", .{if (h.cfg.socket.len >= unix.path_max) "path must be shorter than SUN_LEN" else unix.lastError(&buf)});
            h.shutdown("cannot listen");
            return;
        };
        if (h.gpa.dupeSentinel(u8, h.cfg.socket, 0)) |path| {
            _ = std.c.chmod(path, 0o600);
            h.gpa.free(path);
        } else |_| {}
        h.log("listening on {s}", .{h.cfg.socket});
        sync.spawn(acceptLoop, .{ h, listener }) catch {};
    }

    fn acceptLoop(h: *Host, listener: unix.Fd) void {
        while (unix.accept(listener)) |c| {
            sync.spawn(serve, .{ h, c }) catch unix.close(c);
        }
    }
};

fn removeFile(gpa: Allocator, path: []const u8) void {
    const z = gpa.dupeSentinel(u8, path, 0) catch return;
    defer gpa.free(z);
    _ = std.c.unlink(z);
}

/// `config_file.with_file_name("<name>.log")`.
fn logFileOf(gpa: Allocator, config_file: []const u8, name: []const u8) Allocator.Error![]u8 {
    const dir = std.fs.path.dirname(config_file) orelse return std.fmt.allocPrint(gpa, "{s}.log", .{name});
    return std.fmt.allocPrint(gpa, "{s}/{s}.log", .{ std.mem.trimEnd(u8, dir, "/"), name });
}

fn xtermAnswer(text: []const u8) ?[]const u8 {
    if (std.mem.eql(u8, text, "\x1b[?6c")) return "\x1b[?1;2c";
    if (std.mem.startsWith(u8, text, "\x1b[>0;") and std.mem.endsWith(u8, text, "c")) return "\x1b[>0;276;0c";
    // The size of the text area, which xterm.js does not tell.
    if (std.mem.startsWith(u8, text, "\x1b[8;") and std.mem.endsWith(u8, text, "t")) return null;
    return text;
}

/// A size from a viewer: a whole number from `min` to 1000, or `fallback`. The least that Alacritty takes: 2 columns,
/// 1 row (a terminal of a browser's panel may be that small).
fn size(v: ?Value, min: u16, fallback: u16) u16 {
    const n = Value.asFloat(v) orelse return fallback;
    if (n == @trunc(n) and n >= @as(f64, @floatFromInt(min)) and n <= 1000) return @intFromFloat(n);
    return fallback;
}

/// What JavaScript's String() makes of a value read from a request.
fn jsString(arena: Allocator, v: Value) Allocator.Error![]const u8 {
    if (v == .string) return v.string;
    return json.stringifyAlloc(arena, v);
}

/// UTF-8 for the viewers, from bytes that may end inside a character (kept in `carry` for the next read), what is not
/// UTF-8 as U+FFFD (one for each maximal part of a character, as Rust's from_utf8 tells them). The text is in `arena`.
pub fn decode(arena: Allocator, gpa: Allocator, carry: *std.ArrayList(u8), bytes: []const u8) Allocator.Error![]const u8 {
    try carry.appendSlice(gpa, bytes);
    var out: std.ArrayList(u8) = .empty;
    const b = carry.items;
    var i: usize = 0;
    while (i < b.len) {
        const lead = b[i];
        if (lead < 0x80) {
            try out.append(arena, lead);
            i += 1;
            continue;
        }
        const need: usize = switch (lead) {
            0xc2...0xdf => 1,
            0xe0...0xef => 2,
            0xf0...0xf4 => 3,
            else => 0,
        };
        var bad: usize = if (need == 0) 1 else 0;
        var k: usize = 1;
        while (bad == 0 and k <= need) : (k += 1) {
            if (i + k >= b.len) break;
            const lo: u8 = if (k == 1 and lead == 0xe0) 0xa0 else if (k == 1 and lead == 0xf0) 0x90 else 0x80;
            const hi: u8 = if (k == 1 and lead == 0xed) 0x9f else if (k == 1 and lead == 0xf4) 0x8f else 0xbf;
            if (b[i + k] < lo or b[i + k] > hi) bad = k;
        }
        if (bad != 0) {
            try out.appendSlice(arena, "\u{fffd}");
            i += bad;
            continue;
        }
        // Cut inside a character: the rest comes with the next read.
        if (i + need >= b.len) break;
        try out.appendSlice(arena, b[i .. i + need + 1]);
        i += need + 1;
    }
    carry.replaceRange(gpa, 0, i, &.{}) catch unreachable;
    return out.items;
}
