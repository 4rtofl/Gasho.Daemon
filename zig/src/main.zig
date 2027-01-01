// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-daemon (main.rs): the commands. `run` is core/daemon.zig; the others are here or in the files they are of.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const env_file = @import("base/env_file.zig");
const fs = @import("base/fs.zig");
const http = @import("base/http.zig");
const js = @import("base/js.zig");
const json = @import("base/json.zig");
const log = @import("base/log.zig").log;
const util = @import("base/util.zig");
const Why = @import("base/why.zig").Why;
const osError = @import("base/why.zig").osError;
const agy_hooks = @import("agents/agy_hooks.zig");
const embed = @import("embed");
const config = @import("core/config.zig");
const control = @import("core/control.zig");
const daemon = @import("core/daemon.zig");
const hooks = @import("core/hooks.zig");
const settings = @import("core/settings.zig");
const attach_mod = @import("session/attach.zig");
const install_cli = @import("system/install_cli.zig");

const usage_text = @embedFile("core/usage.txt");

/// A panic of a version on trial is recorded first, for the version before to show (system/update_area.zig).
pub const panic = std.debug.FullPanic(onPanic);

fn onPanic(message: []const u8, first_trace_addr: ?usize) noreturn {
    @import("system/update_area.zig").onPanic(message);
    std.debug.defaultPanic(message, first_trace_addr);
}

/// What every command gets.
const Command = struct {
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    args: []const []const u8,
    /// What says why it failed, printed to stderr.
    why: Why = .{},
    /// The registration code of the environment, for `register` and `install`.
    env_code: ?[]const u8 = null,

    fn fail(c: *Command, comptime format: []const u8, args: anytype) error{ Failed, OutOfMemory } {
        return c.why.fail(c.arena, format, args);
    }

    fn usage(c: *Command) error{ Failed, OutOfMemory } {
        // How this copy was installed (built from a clone, or by `gasho-daemon install`).
        const install = @import("system/install.zig");
        const here = try install.thisInstall(c.arena, c.io, try install.layoutOf(c.arena));
        const name = install.commandOf(here);
        var text = try std.mem.replaceOwned(u8, c.arena, std.mem.trimEnd(u8, usage_text, "\n"), "{command}", name);
        text = try std.mem.replaceOwned(u8, c.arena, text, "{path}", try config.credentialsPath(c.arena));
        c.why.text = text;
        return error.Failed;
    }

    fn option(c: *const Command, name: []const u8) ?[]const u8 {
        for (c.args, 0..) |a, i| if (std.mem.eql(u8, a, name)) {
            return if (i + 1 < c.args.len) c.args[i + 1] else null;
        };
        return null;
    }

    fn flag(c: *const Command, name: []const u8) bool {
        for (c.args) |a| if (std.mem.eql(u8, a, name)) return true;
        return false;
    }

    /// The state folder: beside the registration.
    fn stateDir(c: *Command) ![]const u8 {
        return std.fs.path.dirname(try config.credentialsPath(c.arena)) orelse "";
    }

    fn print(c: *Command, comptime format: []const u8, args: anytype) !void {
        try writeAll(1, try std.fmt.allocPrint(c.arena, format, args));
    }
};

fn writeAll(fd: std.c.fd_t, bytes: []const u8) error{Failed}!void {
    var left = bytes;
    while (left.len > 0) {
        const n = std.c.write(fd, left.ptr, left.len);
        if (n <= 0) return error.Failed;
        left = left[@intCast(n)..];
    }
}

pub fn main(init: std.process.Init) !u8 {
    const arena = init.arena.allocator();
    const all = try init.minimal.args.toSlice(arena);
    var c: Command = .{ .arena = arena, .gpa = init.gpa, .io = init.io, .args = if (all.len > 0) all[1..] else all };
    var rest: ?Io.Threaded = null;
    defer if (rest) |*t| t.deinit();
    return dispatch(&c, init, &rest) catch |e| {
        const text: []const u8 = switch (e) {
            error.OutOfMemory => "out of memory",
            else => if (c.why.text.len > 0) c.why.text else @errorName(e),
        };
        writeAll(2, text) catch {};
        writeAll(2, "\n") catch {};
        return 1;
    };
}

fn dispatch(c: *Command, init: std.process.Init, rest: *?Io.Threaded) anyerror!u8 {
    const name: []const u8 = if (c.args.len > 0) c.args[0] else "run";
    // agy runs it at each write of a file, and lets the write through if it fails: before anything that could.
    if (std.mem.eql(u8, name, "antigravity-hook")) {
        agy_hooks.hookMain(c.io, c.arena, c.args);
        return 0;
    }
    // The daemon's own settings, read by every command; a value set in the shell wins.
    {
        const file = try std.fs.path.join(c.arena, &.{ try c.stateDir(), "daemon.env" });
        var why: Why = .{};
        env_file.load(c.arena, c.io, file, &why) catch |e| switch (e) {
            error.OutOfMemory => return e,
            error.Failed => {
                writeAll(2, try std.fmt.allocPrint(c.arena, "could not read {s}: {s}\n", .{ file, why.text })) catch {};
            },
        };
    }
    c.env_code = try config.takeCode(c.arena);
    // `init.io` keeps the environment as it was at the start (its length too): after unsetenv it has a null in it, and a
    // child that is given no environment of its own would crash this process, or miss what daemon.env set. The Rust
    // reads the environment at each start of a child: so does an `io` made from what it is now.
    rest.* = .init(init.gpa, .{
        .argv0 = .init(init.minimal.args),
        .environ = .{ .block = .{ .slice = std.mem.span(std.c.environ) } },
    });
    c.io = rest.*.?.io();

    const commands = .{
        .{ "register", register },
        .{ "wasm-check", wasmCheck },
        .{ "run", run },
        .{ "hooks", hooksCommand },
        .{ "session", session },
        .{ "worktree", worktree },
        .{ "account", account },
        .{ "automation", automation },
        .{ "setting", setting },
        .{ "attach", attachCommand },
        .{ "install", installCommand },
        .{ "doctor", doctorCommand },
        .{ "service", serviceCommand },
        .{ "update", updateCommand },
        .{ "mcp", mcpCommand },
        .{ "antigravity-hooks", antigravityHooks },
        .{ "acp-relay", acpRelayCommand },
        .{ "mock-agent", mockAgent },
        .{ "version", version },
        .{ "--version", version },
    };
    inline for (commands) |entry| if (std.mem.eql(u8, name, entry[0])) return entry[1](c);
    return c.usage();
}

/// `antigravity-hooks print|install|uninstall` (main.rs).
fn antigravityHooks(c: *Command) !u8 {
    const action: []const u8 = if (c.args.len > 1) c.args[1] else "";
    const file = try agy_hooks.defaultFile(c.arena);
    const off = try std.fs.path.join(c.arena, &.{ try c.stateDir(), agy_hooks.OFF_FILE });
    const program = try @import("system/install.zig").lastingProgram(c.arena, c.io);
    var changed: agy_hooks.Changed = .kept;
    var done: []const u8 = undefined;
    var already: []const u8 = undefined;
    if (std.mem.eql(u8, action, "print")) {
        var entry = json.empty_object;
        try json.put(c.arena, &entry, agy_hooks.HOOK_NAME, try agy_hooks.hookEntry(c.arena, program));
        try c.print("{s}\n", .{try js.stringifyPretty(c.arena, entry)});
        return 0;
    } else if (std.mem.eql(u8, action, "install")) {
        // A command of no program would let every write through.
        if (program.len == 0) return c.fail("could not tell where this gasho-daemon is, to write it into the hook", .{});
        changed = try agy_hooks.install(c.arena, c.io, file, program, true, &c.why);
        Io.Dir.cwd().deleteFile(c.io, off) catch |e| switch (e) {
            error.FileNotFound => {},
            else => return c.fail("{s}: {s}", .{ off, try osError(c.arena, e) }),
        };
        done = "installed Gasho's hook of Antigravity into";
        already = "Gasho's hook of Antigravity is in";
    } else if (std.mem.eql(u8, action, "uninstall")) {
        changed = try agy_hooks.uninstall(c.arena, c.io, file, &c.why);
        if (std.fs.path.dirname(off)) |dir| {
            fs.makeDirs(c.io, dir, 0o777) catch |e| return c.fail("{s}: {s}", .{ dir, try osError(c.arena, e) });
        }
        fs.write(c.io, off, "", .{ .mode = 0o666 }) catch |e| return c.fail("{s}: {s}", .{ off, try osError(c.arena, e) });
        done = "took Gasho's hook of Antigravity out of";
        already = "Gasho's hook of Antigravity is not in";
    } else return c.usage();
    switch (changed) {
        .written => |backup| if (backup) |b|
            try c.print("{s} {s} (backup: {s})\n", .{ done, file, b })
        else
            try c.print("{s} {s}\n", .{ done, file }),
        else => try c.print("{s} {s}\n", .{ already, file }),
    }
    if (std.mem.eql(u8, action, "uninstall")) try c.print("the daemon will not put it back; antigravity-hooks install does\n", .{});
    return 0;
}

fn mcpCommand(c: *Command) !u8 {
    return @import("visual/mcp.zig").main(c.gpa, c.io, c.args[1..]);
}

fn acpRelayCommand(c: *Command) !u8 {
    return @import("codex/acp_relay.zig").main(c.gpa, c.io, c.args[1..]);
}

/// A mock agent, which gasho-daemon runs in place of an agent's CLI when the mocks are on (mock_agents.rs).
fn mockAgent(c: *Command) !u8 {
    const code = @import("agents/mock/mock.zig").main(c.gpa, c.io, c.args[1..]);
    return @intCast(std.math.clamp(code, 0, 255));
}

fn version(c: *Command) !u8 {
    try c.print("{s}\n", .{daemon.version});
    return 0;
}

fn attachCommand(c: *Command) !u8 {
    const name: ?[]const u8 = if (c.args.len > 1) c.args[1] else null;
    return attach_mod.command(c.arena, c.gpa, c.io, try c.stateDir(), name, &c.why);
}

fn wasmCheck(c: *Command) !u8 {
    const said = try @import("plugins/daemon/check_command.zig").run(c.gpa, c.io, c.arena, c.args[1..], &c.why);
    try c.print("{s}\n", .{said});
    return 0;
}

fn setting(c: *Command) !u8 {
    const said = try settings.command(c.arena, c.io, try c.stateDir(), c.args[1..], &c.why);
    try c.print("{s}\n", .{said});
    return 0;
}

fn hostname(arena: Allocator) ![]const u8 {
    var buf: [256]u8 = @splat(0);
    if (std.c.gethostname(&buf, buf.len) != 0) return "";
    const end = std.mem.findScalar(u8, &buf, 0) orelse buf.len;
    return util.utf8Lossy(arena, try arena.dupe(u8, buf[0..end]));
}

fn installing(c: *Command) install_cli.Ctx {
    return .{ .arena = c.arena, .io = c.io, .why = &c.why };
}

/// The usage with the link in ~/.local/bin as the command, as `install`'s messages give it.
fn installUsage(c: *Command) ![]const u8 {
    var text = try std.mem.replaceOwned(u8, c.arena, std.mem.trimEnd(u8, usage_text, "\n"), "{command}", "gasho-daemon");
    text = try std.mem.replaceOwned(u8, c.arena, text, "{path}", try config.credentialsPath(c.arena));
    return text;
}

fn installCommand(c: *Command) !u8 {
    return install_cli.installRelease(installing(c), c.args[1..], c.env_code, try installUsage(c));
}

fn doctorCommand(c: *Command) !u8 {
    return install_cli.doctor(installing(c));
}

fn serviceCommand(c: *Command) !u8 {
    const action: []const u8 = if (c.args.len > 1) c.args[1] else "";
    if (!std.mem.eql(u8, action, "install") and !std.mem.eql(u8, action, "print")) return c.usage();
    return install_cli.service(installing(c), c.args[1..], "");
}

fn updateCommand(c: *Command) !u8 {
    return install_cli.update(installing(c), c.args[1..]);
}

fn register(c: *Command) !u8 {
    const server = c.option("--server") orelse return c.usage();
    const code = c.option("--code") orelse c.env_code orelse return c.usage();
    try install_cli.registerWith(installing(c), server, code, c.option("--name"), c.flag("--allow-http"));
    try install_cli.startInstalledService(installing(c));
    return 0;
}

fn run(c: *Command) !u8 {
    var why: Why = .{};
    if (util.raiseOpenFiles(c.arena, &why)) |raised| {
        if (raised) |r| log("raised the limit of open files from {d} to {d}", .{ r.from, r.to });
    } else |e| switch (e) {
        error.OutOfMemory => return e,
        error.Failed => log("could not raise the limit of open files: {s}", .{why.text}),
    }
    // A stop by the service manager, kill or Ctrl+C is taken from before the start is counted, so that one right after
    // it is not taken for a failure.
    const signals = daemon.watchSignals();
    const start = try install_cli.beforeRun(installing(c), if (c.args.len > 0) c.args else &.{}) orelse
        return @import("system/self_update.zig").update_exit_code;
    const creds = config.loadCredentials(c.arena, c.io, try config.credentialsPath(c.arena), &c.why) catch |e| {
        start.failed(installing(c), c.why.text);
        return e;
    };
    var cfg = config.loadConfig(c.arena, creds, &c.why) catch |e| {
        start.failed(installing(c), c.why.text);
        return e;
    };
    // The mock agents in place of the real ones, when asked for (mock_agents.rs).
    const mock = @import("agents/mock/mock.zig");
    if (mock.enabled(util.getenv(mock.ENABLE_ENV), c.args)) {
        const folder = mock.sampleFolder();
        const program = try @import("system/install.zig").lastingProgram(c.arena, c.io);
        const home = try mock.prepare(c.arena, c.io, &cfg, program, folder, util.getenv(mock.DELAY_ENV), &c.why);
        log("mock agents are on: Claude Code, Codex and Antigravity are mocks in {s}; their samples are in {s}", .{ home, folder });
        // The mock Senjus, for the screen tools (mock_agents/senju.rs).
        @import("agents/mock/senju.zig").start(c.io, home, creds.server);
    }
    var ca = try http.bundleFromPem(c.gpa, c.io, embed.cacert_pem);
    defer ca.deinit(c.gpa);
    const d = try daemon.Daemon.create(c.gpa, c.io, cfg);
    defer d.destroy();
    d.system.update.setup = start.setup;
    const code = try d.run(&ca, signals);
    install_cli.afterRun(installing(c), start, code);
    return code;
}

fn hooksCommand(c: *Command) !u8 {
    const action: []const u8 = if (c.args.len > 1) c.args[1] else "";
    const secret = if (util.getenv(hooks.secret_env)) |s| (if (s.len > 0) s else null) else null;
    // Claude Code runs this at each hook and reads what it prints as the hook's answer.
    if (std.mem.eql(u8, action, "relay")) {
        if (c.args.len < 3) return c.usage();
        var buf: [4096]u8 = undefined;
        var stdin = Io.File.stdin().readerStreaming(c.io, &buf);
        const input = stdin.interface.allocRemaining(c.arena, .unlimited) catch "";
        const socket = try hooks.relaySocket(c.arena, c.args[2], util.getenv(hooks.socket_env), try c.stateDir());
        if (socket) |s| if (hooks.relay(c.arena, c.io, s, input, secret)) |reply| writeAll(1, reply) catch {};
        return 0;
    }
    const port = try config.hookPort(c.arena, &c.why);
    const program = try @import("system/install.zig").lastingProgram(c.arena, c.io);
    // A command of no program would fail at every hook.
    if (program.len == 0) return c.fail("could not tell where this gasho-daemon is, to write it into the hooks", .{});
    if (std.mem.eql(u8, action, "print")) {
        const value = try json.from(c.arena, .{ .hooks = try hooks.hooksConfig(c.arena, program, port) });
        try c.print("{s}\n", .{try js.stringifyPretty(c.arena, value)});
    } else if (std.mem.eql(u8, action, "install")) {
        const file = if (c.option("--settings")) |f|
            try util.resolve(c.arena, f)
        else
            try std.fs.path.join(c.arena, &.{ util.homeDir(), ".claude", "settings.json" });
        const backup = try hooks.installHooks(c.arena, c.io, file, program, port, &c.why);
        const said = if (backup.len == 0) "" else try std.fmt.allocPrint(c.arena, " (backup: {s})", .{backup});
        try c.print("installed Gasho hooks into {s}{s}\n", .{ file, said });
        // The hooks send the secret they find when they run, as a rule in daemon.env: Claude Code's environment seldom
        // has it.
        const env = try std.fs.path.join(c.arena, &.{ try c.stateDir(), "daemon.env" });
        if (secret) |s| {
            const there = try env_file.valueIn(c.arena, c.io, env, hooks.secret_env);
            if (there == null or !std.mem.eql(u8, there.?, s))
                try c.print("note: the hooks send the {s} of {s} when they run, and it is not there; write it there\n", .{ hooks.secret_env, env });
        } else try c.print("note: {s} is not set, so the hooks send no secret\n", .{hooks.secret_env});
    } else return c.usage();
    return 0;
}

// ---- `session` and `worktree`: what they need of this process ---------------------------------------------------

const Cli = struct {
    c: *Command,
    socket: []const u8,

    fn of(ctx: *anyopaque) *Cli {
        return @ptrCast(@alignCast(ctx));
    }

    fn request(ctx: *anyopaque, arena: Allocator, req: json.Value, why: *Why) control.Error!json.Value {
        return requestIn(ctx, arena, req, control.request_wait, why);
    }

    fn requestIn(ctx: *anyopaque, arena: Allocator, req: json.Value, timeout: Io.Duration, why: *Why) control.Error!json.Value {
        const cli = of(ctx);
        return control.controlRequest(arena, cli.c.io, cli.socket, req, timeout, why);
    }

    fn readFile(ctx: *anyopaque, arena: Allocator, path: []const u8, why: *Why) control.Error![]const u8 {
        return fs.readText(arena, of(ctx).c.io, path) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            error.InvalidUtf8 => return why.fail(arena, "{s}: stream did not contain valid UTF-8", .{path}),
            else => return why.fail(arena, "{s}: {s}", .{ path, try @import("base/why.zig").osError(arena, e) }),
        };
    }

    fn readStdin(ctx: *anyopaque, arena: Allocator, why: *Why) control.Error![]const u8 {
        var buf: [4096]u8 = undefined;
        var stdin = Io.File.stdin().readerStreaming(of(ctx).c.io, &buf);
        const text = stdin.interface.allocRemaining(arena, .unlimited) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            else => return why.fail(arena, "{t}", .{e}),
        };
        if (!std.unicode.utf8ValidateSlice(text)) return why.fail(arena, "stream did not contain valid UTF-8", .{});
        return text;
    }

    fn out(_: *anyopaque, text: []const u8) void {
        writeAll(1, text) catch {};
        writeAll(1, "\n") catch {};
    }

    fn note(_: *anyopaque, text: []const u8) void {
        writeAll(2, text) catch {};
        writeAll(2, "\n") catch {};
    }

    fn sleep(ctx: *anyopaque, duration: Io.Duration) Io.Cancelable!void {
        return of(ctx).c.io.sleep(duration, .awake);
    }

    fn resolve(_: *anyopaque, arena: Allocator, path: []const u8) Allocator.Error![]const u8 {
        return util.resolve(arena, path);
    }

    fn init(c: *Command) !Cli {
        return .{ .c = c, .socket = try control.controlSocketOf(c.arena, try c.stateDir()) };
    }
};

fn session(c: *Command) !u8 {
    var cli: Cli = try .init(c);
    try control.sessionCommand(c.arena, c.io, c.args[1..], &.{
        .context = &cli,
        .request = Cli.request,
        .read_file = Cli.readFile,
        .read_stdin = Cli.readStdin,
        .out = Cli.out,
        .note = Cli.note,
        .sleep = Cli.sleep,
        .caller_session_id = control.callerSessionId({}, control.processEnv),
        .rename_wait = .fromSeconds(60),
        // session.list no longer waits for `claude agents --json`: the name given is seen as soon as Claude Code writes
        // it in its file.
        .poll = .fromMilliseconds(250),
    }, &c.why);
    return 0;
}

fn account(c: *Command) !u8 {
    var cli: Cli = try .init(c);
    try @import("system/accounts_cli.zig").accountCommand(c.arena, c.args[1..], &.{
        .context = &cli,
        .request = Cli.request,
        .read_file = Cli.readFile,
        .read_stdin = Cli.readStdin,
        .out = Cli.out,
    }, &c.why);
    return 0;
}

fn hereRepo(ctx: *anyopaque, arena: Allocator) control.Error!?[]const u8 {
    const cli = Cli.of(ctx);
    const dir = std.process.currentPathAlloc(cli.c.io, arena) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return null,
    };
    return @import("system/automations_cli.zig").repoHere(arena, cli.c.io, dir);
}

fn automation(c: *Command) !u8 {
    var cli: Cli = try .init(c);
    try @import("system/automations_cli.zig").automationCommand(c.arena, c.args[1..], &.{
        .context = &cli,
        .request = Cli.request,
        .read_file = Cli.readFile,
        .read_stdin = Cli.readStdin,
        .out = Cli.out,
        .resolve = Cli.resolve,
        .here_repo = hereRepo,
    }, &c.why);
    return 0;
}

fn worktree(c: *Command) !u8 {
    var cli: Cli = try .init(c);
    try control.worktreeCommand(c.arena, c.args[1..], &.{
        .context = &cli,
        .request = Cli.requestIn,
        .out = Cli.out,
        .resolve = Cli.resolve,
    }, &c.why);
    return 0;
}
