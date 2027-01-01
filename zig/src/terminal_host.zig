// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-terminal-host: keeps the program of one terminal (terminal_host/host.zig), and is the status line command and
//! the hooks of the sessions gasho-daemon starts (terminal_host/relay.zig, hooks.zig).

const std = @import("std");
const Io = std.Io;
const util = @import("base/util.zig");
const host = @import("terminal_host/host.zig");
const pty = @import("terminal_host/pty.zig");
const sync = @import("terminal_host/sync.zig");
const unix = @import("terminal_host/unix.zig");
const relay = @import("terminal_host/relay.zig");
const hooks = @import("terminal_host/hooks.zig");

/// The version the Rust one says (its Cargo.toml's) and the protocol of its socket.
pub const version = "0.1.0";
pub const protocol = host.protocol;

const usage = "usage: gasho-terminal-host <config.json> | statusline-relay | worktree-guard-hook | question-hook <socket> | prompt-hook <socket> | chat-read-hook <attachments>\n";

extern "c" fn signal(sig: c_int, handler: usize) usize;

pub fn main(init: std.process.Init.Minimal) u8 {
    // A write to a connection that was closed, or to a log on a full disk, only fails (Rust's std does the same).
    _ = signal(@intFromEnum(std.c.SIG.PIPE), 1); // SIG_IGN
    const gpa = std.heap.c_allocator;
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var args = init.args.iterate();
    _ = args.next();
    const arg = args.next() orelse "";
    const second = args.next() orelse "";

    if (std.mem.eql(u8, arg, "--version")) {
        var buf: [64]u8 = undefined;
        const line = std.fmt.bufPrint(&buf, "gasho-terminal-host {s} (protocol {d})\n", .{ version, protocol }) catch unreachable;
        _ = unix.writeAll(1, line);
        return 0;
    }
    if (std.mem.eql(u8, arg, "statusline-relay") or std.mem.eql(u8, arg, "chat-read-hook")) {
        var threaded: Io.Threaded = .init(gpa, .{ .environ = init.environ });
        defer threaded.deinit();
        if (std.mem.eql(u8, arg, "statusline-relay")) return relay.run(arena, threaded.io());
        hooks.chatRead(arena, threaded.io(), second);
        return 0;
    }
    if (std.mem.eql(u8, arg, "worktree-guard-hook")) {
        hooks.worktreeGuard(arena);
        return 0;
    }
    if (std.mem.eql(u8, arg, "question-hook")) {
        hooks.questionHook(arena, second);
        return 0;
    }
    if (std.mem.eql(u8, arg, "prompt-hook")) {
        hooks.promptHook(arena, second);
        return 0;
    }
    if (arg.len == 0) {
        _ = unix.writeAll(2, usage);
        return 2;
    }
    return runHost(gpa, arena, arg);
}

extern "c" fn sigwait(set: *const std.c.sigset_t, sig: *c_int) c_int;
extern "c" fn pthread_sigmask(how: c_int, set: *const std.c.sigset_t, old: ?*std.c.sigset_t) c_int;

fn say(comptime format: []const u8, args: anytype) void {
    const line = std.fmt.allocPrint(std.heap.c_allocator, format ++ "\n", args) catch return;
    defer std.heap.c_allocator.free(line);
    _ = unix.writeAll(2, line);
}

fn runHost(gpa: std.mem.Allocator, arena: std.mem.Allocator, config_file: []const u8) u8 {
    var why: []const u8 = "";
    const cfg = host.readConfig(arena, config_file, &why) catch {
        say("{s}", .{why});
        return 1;
    };
    const started_at = util.nowMs();
    // Before any thread starts: the child between fork and exec may then use what was set up.
    const spawned = pty.spawn(arena, .{
        .file = cfg.file,
        .args = cfg.args,
        .cwd = cfg.cwd,
        .env = cfg.env,
        .cols = cfg.cols,
        .rows = cfg.rows,
    }, &why) catch {
        say("cannot start {s}: {s}", .{ cfg.file, why });
        return 1;
    };

    // SIGTERM ends the session; SIGHUP does nothing (the host has no terminal of its own: gasho-daemon starts it in a
    // session of its own). Both are taken by sigwait below, so they are blocked in every thread from here.
    var signals: std.c.sigset_t = undefined;
    _ = std.c.sigemptyset(&signals);
    _ = std.c.sigaddset(&signals, .TERM);
    _ = std.c.sigaddset(&signals, .HUP);
    const sig_block: c_int = if (@import("builtin").os.tag.isDarwin()) 1 else 0;
    _ = pthread_sigmask(sig_block, &signals, null);

    const h = host.Host.create(gpa, cfg, config_file, started_at, spawned) catch return 1;
    const joined = std.mem.join(arena, " ", cfg.args) catch "";
    h.log("started {s} {s} (pid {d}) in {s}", .{ cfg.file, joined, h.pid, cfg.cwd });
    sync.spawn(host.Host.readProgram, .{h}) catch return 1;
    sync.spawn(host.Host.waitProgram, .{h}) catch return 1;
    sync.spawn(host.Host.writeProgram, .{h}) catch return 1;
    h.listen();

    while (true) {
        var sig: c_int = 0;
        if (sigwait(&signals, &sig) == 0 and sig == @intFromEnum(std.c.SIG.TERM)) h.shutdown("SIGTERM");
    }
}
