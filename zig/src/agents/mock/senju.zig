// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Mock Senjus (mock_agents/senju.rs): with the mock agents on, gasho-daemon runs three of them in its own process, to
//! try the screens of the Beta feature senju on a stage without a desktop. Each is a device of the Gasho server as a
//! real gasho-senju is (Gasho.Hub's docs/senju.md): it is registered with a code (POST /api/pair, kind "senju"),
//! connects to /ws/senju, says hello and its status, and answers the screen.request the Gasho server passes on.
//!
//! - MOCKS: one that can be used, one whose stop switch is on, one that waits for the person. Their states do not
//!   change; their policies are the person's, set in Gasho
//! - The one that can be used draws a desktop of its own (a window with a field and a button, and the pointer) and
//!   answers every command, after the operations with a new screenshot. Nothing reaches a real screen
//! - The codes: `gasho-hub pair`, run by the mock (registrationCode), only for a Gasho server on this machine. Their ids
//!   and tokens are kept in senju.json in the mocks' folder; a Senju taken away (4001) is registered again

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const embed = @import("embed");
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const http = @import("../../base/http.zig");
const proc = @import("../../base/proc.zig");
const ws = @import("../../base/ws.zig");
const why_mod = @import("../../base/why.zig");
const Why = why_mod.Why;
const log = @import("../../base/log.zig").log;
const config = @import("../../core/config.zig");
const codec = @import("../../proto/codec.zig");
const protocol = @import("../../proto/protocol.zig");
const mock = @import("mock.zig");
const Command = protocol.ScreenCommand;
const Result = protocol.ScreenResult;
const Image = protocol.ScreenImage;

/// What a mock Senju is like: its name (its device's, which the scenarios name), its desktop, and its state.
pub const Mock = struct {
    name: []const u8,
    platform: protocol.SenjuPlatform,
    stopped: bool,
    needs_human: ?[]const u8,
};

/// The name of the mock Senju that can be used.
pub const READY = "モックの Senju（つながっている）";
/// The name of the one whose stop switch is on.
pub const STOPPED = "モックの Senju（止まっている）";
/// The name of the one that waits for the person.
pub const NEEDS_HUMAN = "モックの Senju（人の操作が要る）";

/// What the one that waits for the person says it waits for.
pub const NEEDS_HUMAN_TEXT = "ロック画面が出ています。その機械でロックを解いてください（モック）。";

pub const MOCKS = [3]Mock{
    .{ .name = READY, .platform = .x11, .stopped = false, .needs_human = null },
    .{ .name = STOPPED, .platform = .macos, .stopped = true, .needs_human = null },
    .{ .name = NEEDS_HUMAN, .platform = .windows, .stopped = false, .needs_human = NEEDS_HUMAN_TEXT },
};

/// The version the mocks say in hello.
pub const VERSION = "0.1.0";

/// The size of the mocks' one screen, and its id.
pub const WIDTH: i64 = 1280;
pub const HEIGHT: i64 = 800;
pub const SCREEN = "main";

/// The file of the mocks' registrations, in the mocks' folder.
const FILE = "senju.json";

/// Where `gasho-hub` is found, besides its place next to gasho-daemon's (registrationCode).
pub const HUB_ENV = "GASHO_MOCK_SENJU_HUB";

/// How long to wait before connecting again: at first, at most, and after a 4003 (the Beta feature senju is off).
const FIRST_WAIT: i64 = 1000;
const MOST_WAIT: i64 = 30_000;
const OFF_WAIT: i64 = 3000;

/// The file in the mocks' folder that says why there are no mock Senjus (none could be started or registered): the
/// mock agents say so when their session has no screen tools (screen.noToolsText).
pub const MISSING_FILE = "senju-missing.txt";

fn missing(arena: Allocator, io: Io, home: []const u8, why: ?[]const u8) Allocator.Error!void {
    const file = try mock.join(arena, home, MISSING_FILE);
    if (why) |w| {
        fs.write(io, file, w, .{ .mode = 0o666 }) catch {};
    } else fs.removeQuietly(io, file);
}

/// Why there are no mock Senjus, as the mocks' folder `home` says.
pub fn missingReason(arena: Allocator, io: Io, home: []const u8) Allocator.Error!?[]const u8 {
    const text = fs.readText(arena, io, try mock.join(arena, home, MISSING_FILE)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return null,
    };
    const t = mock.trim(text);
    return if (t.len > 0) t else null;
}

/// The close codes of /ws/senju (Gasho.Hub's docs/senju.md).
const TAKEN_AWAY: u16 = 4001;
const REPLACED: u16 = 4002;
const SENJU_OFF: u16 = 4003;

/// A mock's registration, as senju.json keeps it.
const Registered = struct {
    name: []const u8,
    device_id: []const u8,
    token: []const u8,
};

fn load(arena: Allocator, io: Io, home: []const u8) Allocator.Error![]const Registered {
    const text = fs.readFile(arena, io, try mock.join(arena, home, FILE)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return &.{},
    };
    const v = json.parse(arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return &.{},
    };
    if (v != .array) return &.{};
    const out = try arena.alloc(Registered, v.array.items.len);
    for (v.array.items, out) |item, *r| r.* = .{
        .name = json.Value.asString(item.get("name")) orelse return &.{},
        .device_id = json.Value.asString(item.get("deviceId")) orelse return &.{},
        .token = json.Value.asString(item.get("token")) orelse return &.{},
    };
    return out;
}

fn save(arena: Allocator, io: Io, home: []const u8, all: []const Registered) Allocator.Error!void {
    const file = try mock.join(arena, home, FILE);
    var list: json.Array = .empty;
    for (all) |r| try list.append(arena, try json.from(arena, .{ .name = r.name, .deviceId = r.device_id, .token = r.token }));
    const text = try json.prettyAlloc(arena, .{ .array = list });
    fs.write(io, file, text, .{ .mode = 0o666 }) catch |e|
        log("mock senju: could not write {s}: {s}", .{ file, try why_mod.osError(arena, e) });
}

/// The registrations are read and written by the three at once.
var file_lock: Io.Mutex = .init;

fn registered(arena: Allocator, io: Io, home: []const u8, name: []const u8) Allocator.Error!?Registered {
    file_lock.lockUncancelable(io);
    defer file_lock.unlock(io);
    for (try load(arena, io, home)) |r| if (std.mem.eql(u8, r.name, name)) return r;
    return null;
}

fn keep(arena: Allocator, io: Io, home: []const u8, r: ?Registered, name: []const u8) Allocator.Error!void {
    file_lock.lockUncancelable(io);
    defer file_lock.unlock(io);
    var all: std.ArrayList(Registered) = .empty;
    for (try load(arena, io, home)) |x| if (!std.mem.eql(u8, x.name, name)) try all.append(arena, x);
    if (r) |x| try all.append(arena, x);
    try save(arena, io, home, all.items);
}

/// Whether `server` is on this machine: only such a Gasho server's `gasho-hub pair` can be run here.
pub fn onThisMachine(arena: Allocator, server: []const u8) Allocator.Error!bool {
    var why: Why = .{};
    const origin = config.origin(arena, server, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return false,
    };
    var host = if (std.mem.find(u8, origin, "://")) |i| origin[i + 3 ..] else origin;
    if (std.mem.findScalarLast(u8, host, ':')) |i| {
        const port = host[i + 1 ..];
        for (port) |c| {
            if (!std.ascii.isDigit(c)) break;
        } else host = host[0..i];
    }
    for ([_][]const u8{ "127.0.0.1", "localhost", "[::1]" }) |h| if (std.mem.eql(u8, host, h)) return true;
    return false;
}

/// The program `gasho-hub`: HUB_ENV, else hub/gasho-hub next to the folder of this gasho-daemon (as the stage puts them:
/// /opt/gasho/daemon/gasho-daemon and /opt/gasho/hub/gasho-hub).
pub fn hubProgram(arena: Allocator, io: Io, env: ?[]const u8, exe: ?[]const u8) Allocator.Error!?[]const u8 {
    if (env) |p| if (p.len > 0) return p;
    const parent = std.fs.path.dirname(exe orelse return null) orelse return null;
    const above = std.fs.path.dirname(parent) orelse return null;
    const beside = try mock.join(arena, above, "hub/gasho-hub");
    const stat = Io.Dir.cwd().statFile(io, beside, .{}) catch return null;
    return if (stat.kind == .file) beside else null;
}

/// The code of `gasho-hub pair`'s output ("registration code: …").
pub fn codeOf(output: []const u8) ?[]const u8 {
    var lines = std.mem.splitScalar(u8, output, '\n');
    while (lines.next()) |l| {
        const t = mock.trim(l);
        if (!std.mem.startsWith(u8, t, "registration code:")) continue;
        const code = mock.trim(t["registration code:".len..]);
        return if (code.len > 0) code else null;
    }
    return null;
}

const Error = error{ Failed, OutOfMemory, Canceled };

/// A registration code of the Gasho server, from `gasho-hub pair` (which reads the Gasho server's GASHO_DB, given to
/// gasho-daemon by the stage).
fn registrationCode(arena: Allocator, io: Io, hub: []const u8, why: *Why) Error![]const u8 {
    const r = proc.run(arena, io, .{ .argv = &.{ hub, "pair" }, .timeout = null, .max_buffer = 16 << 20 }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.ConcurrencyUnavailable => return why.fail(arena, "could not run {s}: {s}", .{ hub, @errorName(e) }),
    };
    if (r.spawn_error) |e| return why.fail(arena, "could not run {s}: {s}", .{ hub, try why_mod.osError(arena, e) });
    return codeOf(try util.utf8Lossy(arena, r.stdout)) orelse
        why.fail(arena, "{s} pair gave no code: {s}", .{ hub, mock.trim(try util.utf8Lossy(arena, r.stderr)) });
}

/// Registers the mock `name` with the Gasho server at `server` (POST /api/pair, kind senju).
fn register(arena: Allocator, io: Io, server: []const u8, hub: []const u8, name: []const u8, ca: *const std.crypto.Certificate.Bundle, why: *Why) Error!Registered {
    const code = try registrationCode(arena, io, hub, why);
    const base = config.origin(arena, server, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return error.Failed,
    };
    const body: protocol.PairRequest = .{ .code = code, .kind = .senju, .name = name };
    const text = codec.stringify(arena, body) catch |e| return why.fail(arena, "{s}", .{@errorName(e)});
    const res = http.send(arena, io, .{
        .method = .POST,
        .url = try std.fmt.allocPrint(arena, "{s}/api/pair", .{base}),
        .headers = &.{.{ .name = "content-type", .value = "application/json" }},
        .body = text,
        .timeout = .fromSeconds(10),
        .ca = ca,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(arena, "fetch failed: {s}", .{try http.errorText(arena, e)}),
    };
    if (res.ok()) {
        if (codec.parse(protocol.PairResponse, arena, res.body)) |p| {
            if (p.token) |token| return .{ .name = name, .device_id = p.device_id, .token = token };
        } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
    }
    return why.fail(arena, "registration failed ({d}): {s}", .{ res.status, res.body });
}

/// /ws/senju of the Gasho server at `server`.
pub fn senjuUrl(arena: Allocator, server: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    var url: []const u8 = config.daemonUrl(arena, server, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return error.Failed,
    };
    while (std.mem.endsWith(u8, url, "/ws/daemon")) url = url[0 .. url.len - "/ws/daemon".len];
    return std.fmt.allocPrint(arena, "{s}/ws/senju", .{url});
}

/// Starts the mock Senjus for the Gasho server at `server`, keeping their registrations in the mocks' folder `home`.
/// None is started for a Gasho server that is not on this machine, nor without `gasho-hub`: why, in the log.
pub fn start(io: Io, home_given: []const u8, server_given: []const u8) void {
    startThem(io, home_given, server_given) catch log("mock senju: none: out of memory", .{});
}

fn startThem(io: Io, home_given: []const u8, server_given: []const u8) Allocator.Error!void {
    // Kept for as long as gasho-daemon runs, as the three are.
    var kept: std.heap.ArenaAllocator = .init(std.heap.smp_allocator);
    errdefer kept.deinit();
    const a = kept.allocator();
    const home = try a.dupe(u8, home_given);
    const server = try a.dupe(u8, server_given);
    try missing(a, io, home, null);
    if (!try onThisMachine(a, server)) {
        log("mock senju: none, as the Gasho server ({s}) is not on this machine", .{server});
        try missing(a, io, home, "Gasho サーバーがこの機械に無いので、仮の Senju を登録できません");
        kept.deinit();
        return;
    }
    const exe: ?[]const u8 = std.process.executablePathAlloc(io, a) catch null;
    const hub = try hubProgram(a, io, util.getenv(HUB_ENV), exe) orelse {
        log("mock senju: none, as gasho-hub was not found (give it in " ++ HUB_ENV ++ ")", .{});
        try missing(a, io, home, "gasho-hub が見つからないので、仮の Senju を登録できません（GASHO_MOCK_SENJU_HUB で場所を渡せます）");
        kept.deinit();
        return;
    };
    const owned_hub = try a.dupe(u8, hub);
    for (&MOCKS) |*m| {
        const thread = std.Thread.spawn(.{}, run, .{ io, m, home, server, owned_hub }) catch continue;
        thread.detach();
    }
}

fn sleep(io: Io, ms: i64) Io.Cancelable!void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

/// One mock, connected for as long as gasho-daemon runs.
fn run(io: Io, m: *const Mock, home: []const u8, server: []const u8, hub: []const u8) void {
    runLoop(io, m, home, server, hub) catch {};
}

fn runLoop(io: Io, m: *const Mock, home: []const u8, server: []const u8, hub: []const u8) !void {
    const gpa = std.heap.smp_allocator;
    var ca = try http.bundleFromPem(gpa, io, embed.cacert_pem);
    defer ca.deinit(gpa);
    var kept: std.heap.ArenaAllocator = .init(gpa);
    defer kept.deinit();
    var why: Why = .{};
    const url = senjuUrl(kept.allocator(), server, &why) catch return;
    var wait = FIRST_WAIT;
    var desk: Desk = .{};
    var off_said = false;
    while (true) {
        var turn: std.heap.ArenaAllocator = .init(gpa);
        defer turn.deinit();
        const a = turn.allocator();
        const r = try registered(a, io, home, m.name) orelse new: {
            const r = register(a, io, server, hub, m.name, &ca, &why) catch |e| switch (e) {
                error.OutOfMemory, error.Canceled => return,
                error.Failed => {
                    log("mock senju: could not register {s}: {s}", .{ m.name, why.text });
                    try missing(a, io, home, try std.fmt.allocPrint(a, "{s}を Gasho サーバーに登録できませんでした：{s}", .{ m.name, why.text }));
                    try sleep(io, MOST_WAIT);
                    continue;
                },
            };
            log("mock senju: {s} is registered as {s}", .{ m.name, r.device_id });
            try keep(a, io, home, r, m.name);
            break :new r;
        };
        const close = try connect(gpa, io, m, home, r, url, &ca, &desk, &wait);
        if (close) |code| switch (code) {
            TAKEN_AWAY => {
                log("mock senju: {s} was taken away; registering it again", .{m.name});
                try keep(a, io, home, null, m.name);
            },
            REPLACED => return,
            SENJU_OFF => {
                if (!off_said) {
                    log("mock senju: the Gasho server does not take Senjus now (4003: the Beta feature senju is off)", .{});
                    off_said = true;
                }
                try sleep(io, OFF_WAIT);
                continue;
            },
            else => {},
        };
        try sleep(io, wait);
        wait = @min(wait * 2, MOST_WAIT);
    }
}

fn send(arena: Allocator, conn: *ws.Connection, m: protocol.SenjuToHub) bool {
    const text = codec.stringify(arena, m) catch return false;
    conn.send(.text, text) catch return false;
    return true;
}

/// One connection: hello, then the status after welcome, then the answers to the commands. Its close code.
fn connect(
    gpa: Allocator,
    io: Io,
    m: *const Mock,
    home: []const u8,
    r: Registered,
    url: []const u8,
    ca: *std.crypto.Certificate.Bundle,
    desk: *Desk,
    wait: *i64,
) Allocator.Error!?u16 {
    const conn = ws.Connection.open(gpa, io, url, ca) catch return null;
    defer conn.close();
    var frame_arena: std.heap.ArenaAllocator = .init(gpa);
    defer frame_arena.deinit();
    const a = frame_arena.allocator();
    if (!send(a, conn, .{ .hello = .{
        .device_id = r.device_id,
        .platform = m.platform,
        .senju_version = VERSION,
        .token = r.token,
    } })) return null;
    while (true) {
        _ = frame_arena.reset(.retain_capacity);
        const message = conn.read(a) catch return null;
        switch (message orelse continue) {
            .text => |t| {
                const heard = codec.parse(protocol.HubToSenju, a, t) catch continue;
                switch (heard) {
                    .welcome => {
                        wait.* = FIRST_WAIT;
                        log("mock senju: {s} is connected", .{m.name});
                        try missing(a, io, home, null);
                        if (!send(a, conn, status(m))) return null;
                    },
                    .@"screen.request" => |q| {
                        const result = try answer(a, m, desk, q.command);
                        if (!send(a, conn, .{ .@"screen.result" = .{ .request_id = q.request_id, .result = result } })) return null;
                    },
                    else => {},
                }
            },
            .close => |c| {
                if (c) |x| {
                    // The close is answered, as tungstenite does.
                    var code: [2]u8 = undefined;
                    std.mem.writeInt(u16, &code, x.code, .big);
                    conn.send(.close, &code) catch {};
                    return x.code;
                }
                return null;
            },
            .binary => {},
        }
    }
}

const screens = [1]protocol.SenjuScreen{.{
    .height = HEIGHT,
    .id = SCREEN,
    .name = "モックの画面",
    .primary = true,
    .scale = null,
    .width = WIDTH,
}};

fn status(m: *const Mock) protocol.SenjuToHub {
    return .{ .status = .{
        .commands = null,
        .needs_human = m.needs_human,
        .screens = &screens,
        .stopped = m.stopped,
        .update = null,
    } };
}

fn refused(kind: protocol.ScreenRefusalKind, reason: []const u8) Result {
    return .{ .refused = .{ .kind = kind, .reason = reason } };
}

/// What the mock's desktop shows: where the pointer is, whether the button was pressed, and how much was typed.
pub const Desk = struct {
    pointer: [2]i64 = .{ WIDTH / 2, HEIGHT / 2 },
    pressed: bool = false,
    typed: usize = 0,
};

/// (left, top, right, bottom).
const Rect = [4]i64;

/// The window, its field and its button, as the screenshots draw them.
pub const WINDOW: Rect = .{ 200, 120, 1080, 620 };
const TITLE: i64 = 36;
pub const FIELD: Rect = .{ 260, 240, 1020, 290 };
pub const BUTTON: Rect = .{ 860, 520, 1020, 570 };

fn inside(r: Rect, x: i64, y: i64) bool {
    return x >= r[0] and x < r[2] and y >= r[1] and y < r[3];
}

fn screenOf(s: ?[]const u8) bool {
    return s == null or std.mem.eql(u8, s.?, SCREEN);
}

fn on(x: i64, y: i64) bool {
    return x >= 0 and x < WIDTH and y >= 0 and y < HEIGHT;
}

fn outside() Result {
    return refused(.failed, std.fmt.comptimePrint("座標が画面の外です。画面は {d}x{d} 画素です（モック）。", .{ WIDTH, HEIGHT }));
}

fn noScreen() Result {
    return refused(.failed, "その画面はありません。画面は " ++ SCREEN ++ " だけです（モック）。");
}

/// The answer of the mock to a command (as a gasho-senju would answer it): a state that refuses everything refuses it as
/// the Gasho server would have. One mock's desk is used by one connection at a time.
pub fn answer(arena: Allocator, m: *const Mock, d: *Desk, c: Command) Allocator.Error!Result {
    if (m.stopped) return refused(.stopped, "止めるスイッチが入っています（モック）。");
    if (m.needs_human) |h| return refused(.needsHuman, h);
    var text: []const u8 = undefined;
    var shoot = true;
    switch (c) {
        .screenshot => |s| {
            if (!screenOf(s.screen)) return noScreen();
            return .{ .image = try shot(arena, d.*) };
        },
        .zoom => |z| {
            if (!screenOf(z.screen)) return noScreen();
            if (z.width < 1 or z.height < 1 or !on(z.x, z.y) or z.x +| z.width > WIDTH or z.y +| z.height > HEIGHT) return outside();
            return .{ .image = try zoom(arena, d.*, z.x, z.y, z.width, z.height) };
        },
        .click => |k| {
            if (!screenOf(k.screen)) return noScreen();
            if (!on(k.x, k.y)) return outside();
            d.pointer = .{ k.x, k.y };
            const n: i64 = if (k.count) |n| @max(n, 1) else 1;
            const pressed = inside(BUTTON, k.x, k.y);
            if (pressed) d.pressed = true;
            text = try std.fmt.allocPrint(arena, "({d}, {d}) を {d} 回押しました（モック）。{s}", .{
                k.x, k.y, n, if (pressed) "「送る」のボタンが押されました。" else "",
            });
            shoot = k.screenshot orelse true;
        },
        .type_text => |t| {
            d.typed +|= std.unicode.utf8CountCodepoints(t.text) catch t.text.len;
            text = try std.fmt.allocPrint(arena, "「{s}」を打ちました（モック）。", .{t.text});
            shoot = t.screenshot orelse true;
        },
        .key => |k| {
            const n: i64 = if (k.count) |n| @max(n, 1) else 1;
            text = try std.fmt.allocPrint(arena, "{s} を {d} 回押しました（モック）。", .{ k.keys, n });
            shoot = k.screenshot orelse true;
        },
        .scroll => |s| {
            if (!screenOf(s.screen)) return noScreen();
            if (!on(s.x, s.y)) return outside();
            d.pointer = .{ s.x, s.y };
            text = try std.fmt.allocPrint(arena, "({d}, {d}) で {d}, {d} スクロールしました（モック）。", .{ s.x, s.y, s.dx, s.dy });
            shoot = s.screenshot orelse true;
        },
        .move => |v| {
            if (!screenOf(v.screen)) return noScreen();
            if (!on(v.x, v.y)) return outside();
            d.pointer = .{ v.x, v.y };
            text = try std.fmt.allocPrint(arena, "ポインターを ({d}, {d}) に動かしました（モック）。", .{ v.x, v.y });
            shoot = v.screenshot orelse true;
        },
        .drag => |g| {
            if (!screenOf(g.screen)) return noScreen();
            if (!on(g.x, g.y) or !on(g.to_x, g.to_y)) return outside();
            d.pointer = .{ g.to_x, g.to_y };
            text = try std.fmt.allocPrint(arena, "({d}, {d}) から ({d}, {d}) へドラッグしました（モック）。", .{ g.x, g.y, g.to_x, g.to_y });
            shoot = g.screenshot orelse true;
        },
        .unrecognized => return refused(.unsupported, "この命令は分かりません（モック）。"),
    }
    return .{ .image = if (shoot) try shot(arena, d.*) else null, .text = text, .refused = null };
}

const Rgb = [3]u8;

const DESKTOP: Rgb = .{ 0x2f, 0x4f, 0x5f };
const BAR: Rgb = .{ 0x1e, 0x1e, 0x24 };
const PAPER: Rgb = .{ 0xf4, 0xf4, 0xf2 };
const TITLE_BAR: Rgb = .{ 0x3b, 0x6e, 0xa5 };
const EDGE: Rgb = .{ 0x9a, 0x9a, 0x9a };
const WHITE: Rgb = .{ 0xff, 0xff, 0xff };
const INK: Rgb = .{ 0x33, 0x33, 0x33 };
const BLUE: Rgb = .{ 0x2a, 0x7d, 0xe1 };
const GREEN: Rgb = .{ 0x2e, 0x9e, 0x5b };
const BLACK: Rgb = .{ 0, 0, 0 };

/// The colour of the mock's desktop at (x, y).
fn pixel(d: Desk, x: i64, y: i64) Rgb {
    const px = d.pointer[0];
    const py = d.pointer[1];
    // The pointer: a black square in a white frame.
    if (inside(.{ px - 6, py - 6, px + 7, py + 7 }, x, y)) {
        return if (inside(.{ px - 4, py - 4, px + 5, py + 5 }, x, y)) BLACK else WHITE;
    }
    if (y >= HEIGHT - 40) return BAR;
    if (!inside(WINDOW, x, y)) return DESKTOP;
    if (y < WINDOW[1] + TITLE) return TITLE_BAR;
    const fl, const ft, const fr, const fb = FIELD;
    if (inside(FIELD, x, y)) {
        if (x == fl or x == fr - 1 or y == ft or y == fb - 1) return EDGE;
        // What was typed: a bar as long as it is.
        const written: i64 = @intCast(@min(d.typed *| 14, @as(usize, @intCast(fr - fl - 24))));
        if (inside(.{ fl + 12, ft + 16, fl + 12 + written, fb - 16 }, x, y)) return INK;
        return WHITE;
    }
    if (inside(BUTTON, x, y)) return if (d.pressed) GREEN else BLUE;
    return PAPER;
}

extern fn gs_zlib(ptr: [*]const u8, len: usize, out_len: *usize) ?[*]u8;
extern fn gs_free(ptr: ?[*]u8, len: usize) void;

/// The part of the desktop from (left, top), `width` by `height` pixels, each `times` as large.
fn imageOf(arena: Allocator, d: Desk, left: i64, top: i64, width: i64, height: i64, times: i64) Allocator.Error!Image {
    const bytes = try png(arena, d, left, top, width, height, times);
    const encoder = std.base64.standard.Encoder;
    const data = try arena.alloc(u8, encoder.calcSize(bytes.len));
    _ = encoder.encode(data, bytes);
    return .{ .data = data, .height = height, .mime = "image/png", .screen = SCREEN, .width = width };
}

/// A screenshot of the mock's desktop.
pub fn shot(arena: Allocator, d: Desk) Allocator.Error!Image {
    return imageOf(arena, d, 0, 0, WIDTH, HEIGHT, 1);
}

/// Part of it (left, top, width, height), larger: as many times as fits in the screen's size, 4 at most.
pub fn zoom(arena: Allocator, d: Desk, l: i64, t: i64, w: i64, h: i64) Allocator.Error!Image {
    const times = std.math.clamp(@min(@divTrunc(WIDTH, w), @divTrunc(HEIGHT, h)), 1, 4);
    return imageOf(arena, d, l, t, w * times, h * times, times);
}

/// A PNG of 8-bit RGB.
fn png(arena: Allocator, d: Desk, left: i64, top: i64, width: i64, height: i64, times: i64) Allocator.Error![]const u8 {
    const row: usize = @intCast(width * 3 + 1);
    const raw = try arena.alloc(u8, row * @as(usize, @intCast(height)));
    var at: usize = 0;
    var y: i64 = 0;
    while (y < height) : (y += 1) {
        raw[at] = 0;
        at += 1;
        var x: i64 = 0;
        while (x < width) : (x += 1) {
            raw[at..][0..3].* = pixel(d, left + @divTrunc(x, times), top + @divTrunc(y, times));
            at += 3;
        }
    }
    var len: usize = 0;
    const packed_ptr = gs_zlib(raw.ptr, raw.len, &len) orelse return error.OutOfMemory;
    defer gs_free(packed_ptr, len);
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(arena, "\x89PNG\r\n\x1a\n");
    var head: [13]u8 = undefined;
    std.mem.writeInt(u32, head[0..4], @intCast(width), .big);
    std.mem.writeInt(u32, head[4..8], @intCast(height), .big);
    head[8..13].* = .{ 8, 2, 0, 0, 0 };
    try chunk(arena, &out, "IHDR", &head);
    try chunk(arena, &out, "IDAT", packed_ptr[0..len]);
    try chunk(arena, &out, "IEND", "");
    return out.items;
}

fn chunk(arena: Allocator, out: *std.ArrayList(u8), kind: *const [4]u8, body: []const u8) Allocator.Error!void {
    var word: [4]u8 = undefined;
    std.mem.writeInt(u32, &word, @intCast(body.len), .big);
    try out.appendSlice(arena, &word);
    var crc: std.hash.Crc32 = .init();
    crc.update(kind);
    crc.update(body);
    try out.appendSlice(arena, kind);
    try out.appendSlice(arena, body);
    std.mem.writeInt(u32, &word, crc.final(), .big);
    try out.appendSlice(arena, &word);
}

// ---- tests (senju/tests.rs) ----------------------------------------------------------------------------------------

const testing = std.testing;

// The code is read from what `gasho-hub pair` prints (Gasho.Hub's go/internal/app/pair.go): the mocks lean on it.
test "the_code_is_read_from_what_gasho_hub_pair_prints" {
    const printed = "registration code: K7QX-2M9D\nvalid until 12/15/2026, 3:04:05 PM (single use)\n- browser: open the screen (gasho-web, http://<this server>:7740) and enter the code\n- working server: curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server http://<this server>:7742 --code <code>\n";
    try testing.expectEqualStrings("K7QX-2M9D", codeOf(printed).?);
    try testing.expectEqualStrings("ABC123", codeOf("  registration code:   ABC123  \n").?);
    for ([_][]const u8{ "registration code:\n", "error: database is locked\n", "" }) |s| try testing.expect(codeOf(s) == null);
}

test "the_mocks_are_only_for_a_gasho_server_on_this_machine" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "http://127.0.0.1:7742", "http://localhost:7742/", "http://[::1]:7742" }) |s|
        try testing.expect(try onThisMachine(a, s));
    for ([_][]const u8{ "http://192.168.1.10:7742", "https://gasho.example", "not a url" }) |s|
        try testing.expect(!try onThisMachine(a, s));
    var why: Why = .{};
    try testing.expectEqualStrings("ws://127.0.0.1:7742/ws/senju", try senjuUrl(a, "http://127.0.0.1:7742", &why));
    try testing.expectEqualStrings("wss://localhost/ws/senju", try senjuUrl(a, "https://localhost", &why));
}

// gasho-hub is the one HUB_ENV names, else the stage's: hub/gasho-hub beside the folder of gasho-daemon.
test "gasho_hub_is_found_by_the_variable_or_beside_gasho_daemons_folder_as_the_stage_puts_them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    const exe = try t.join(a, "daemon/gasho-daemon");
    try testing.expect(try hubProgram(a, io, null, exe) == null);
    try testing.expectEqualStrings("/x/gasho-hub", (try hubProgram(a, io, "/x/gasho-hub", exe)).?);
    const hub = try t.join(a, "hub/gasho-hub");
    try fs.makeDirs(io, try t.join(a, "hub"), 0o777);
    try fs.write(io, hub, "", .{});
    try testing.expectEqualStrings(hub, (try hubProgram(a, io, null, exe)).?);
    try testing.expectEqualStrings(hub, (try hubProgram(a, io, "", exe)).?);
    try testing.expect(try hubProgram(a, io, null, null) == null);
}

// The names say they are mocks, and the three states are those of the scenarios.
test "the_three_mocks_can_be_used_are_stopped_and_wait_for_the_person_and_say_they_are_mocks" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const names = [_][]const u8{ READY, STOPPED, NEEDS_HUMAN };
    for (names, MOCKS) |n, m| {
        try testing.expectEqualStrings(n, m.name);
        try testing.expect(std.mem.startsWith(u8, n, "モックの Senju"));
    }
    var desk: Desk = .{};
    const look: Command = .{ .screenshot = .{ .screen = null } };
    try testing.expectEqual(protocol.ScreenRefusalKind.stopped, (try answer(a, &MOCKS[1], &desk, look)).refused.?.kind);
    const human = (try answer(a, &MOCKS[2], &desk, look)).refused.?;
    try testing.expectEqual(protocol.ScreenRefusalKind.needsHuman, human.kind);
    try testing.expectEqualStrings(NEEDS_HUMAN_TEXT, human.reason);
    const s = status(&MOCKS[2]).status;
    try testing.expect(!s.stopped);
    try testing.expectEqualStrings(NEEDS_HUMAN_TEXT, s.needs_human.?);
    try testing.expectEqual(WIDTH, s.screens[0].width);
    try testing.expectEqual(HEIGHT, s.screens[0].height);
    try testing.expect(status(&MOCKS[1]).status.stopped);
}

const Pixels = struct {
    width: u32,
    height: u32,
    raw: []const u8,

    fn at(p: Pixels, x: usize, y: usize) Rgb {
        const i = y * (p.width * 3 + 1) + 1 + x * 3;
        return p.raw[i..][0..3].*;
    }
};

/// The pixels of a PNG that `png` wrote: its width, height and RGB rows.
fn pixels(a: Allocator, image: Image) !Pixels {
    const decoder = std.base64.standard.Decoder;
    const bytes = try a.alloc(u8, try decoder.calcSizeForSlice(image.data));
    try decoder.decode(bytes, image.data);
    try testing.expectEqualStrings("\x89PNG\r\n\x1a\n", bytes[0..8]);
    var at: usize = 8;
    var idat: std.ArrayList(u8) = .empty;
    var size: [2]u32 = .{ 0, 0 };
    while (at < bytes.len) {
        const len = std.mem.readInt(u32, bytes[at..][0..4], .big);
        const kind = bytes[at + 4 .. at + 8];
        const body = bytes[at + 8 .. at + 8 + len];
        try testing.expectEqual(std.hash.Crc32.hash(bytes[at + 4 .. at + 8 + len]), std.mem.readInt(u32, bytes[at + 8 + len ..][0..4], .big));
        if (std.mem.eql(u8, kind, "IHDR")) {
            size = .{ std.mem.readInt(u32, body[0..4], .big), std.mem.readInt(u32, body[4..8], .big) };
            try testing.expectEqualSlices(u8, &.{ 8, 2, 0, 0, 0 }, body[8..]);
        } else if (std.mem.eql(u8, kind, "IDAT")) try idat.appendSlice(a, body);
        at += 12 + len;
    }
    var input: Io.Reader = .fixed(idat.items);
    const window = try a.alloc(u8, std.compress.flate.max_window_len);
    var z: std.compress.flate.Decompress = .init(&input, .zlib, window);
    const raw = try z.reader.allocRemaining(a, .unlimited);
    try testing.expectEqual(size[1] * (size[0] * 3 + 1), raw.len);
    return .{ .width = size[0], .height = size[1], .raw = raw };
}

// The one that can be used answers with screenshots of its own desktop: a click moves the pointer and presses the
// button, typing fills the field, and a zoom is part of it, larger.
test "the_mock_that_can_be_used_draws_its_desktop_and_operations_change_it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var desk: Desk = .{};
    const ready = &MOCKS[0];
    const image = (try answer(a, ready, &desk, .{ .screenshot = .{ .screen = null } })).image.?;
    try testing.expectEqual(WIDTH, image.width);
    try testing.expectEqual(HEIGHT, image.height);
    try testing.expectEqualStrings("image/png", image.mime);
    const first = try pixels(a, image);
    try testing.expectEqual(1280, first.width);
    try testing.expectEqual(800, first.height);
    const bx: usize = @intCast(BUTTON[0] + 20);
    const by: usize = @intCast(BUTTON[1] + 10);
    try testing.expectEqual(BLUE, first.at(bx, by));
    try testing.expectEqual(DESKTOP, first.at(10, 10));
    // A click on the button: pressed, and the pointer is there.
    const r = try answer(a, ready, &desk, .{ .click = .{ .x = 940, .y = 545 } });
    try testing.expect(std.mem.find(u8, r.text.?, "「送る」のボタンが押されました") != null);
    const clicked = try pixels(a, r.image.?);
    try testing.expectEqual(GREEN, clicked.at(bx, by));
    try testing.expectEqual(BLACK, clicked.at(940, 545));
    // Typing fills the field; no screenshot when it is not wanted.
    const typed = try answer(a, ready, &desk, .{ .type_text = .{ .screenshot = false, .text = "こんにちは" } });
    try testing.expect(typed.image == null);
    try testing.expectEqualStrings("「こんにちは」を打ちました（モック）。", typed.text.?);
    try testing.expectEqual(5, desk.typed);
    const filled = try pixels(a, try shot(a, desk));
    try testing.expectEqual(INK, filled.at(@intCast(FIELD[0] + 14), @intCast(FIELD[1] + 25)));
    // A zoom of 320 x 200 is 4 times as large (as much as fits in the screen's size), with the screen's colours.
    const z = (try answer(a, ready, &desk, .{ .zoom = .{ .height = 200, .screen = SCREEN, .width = 320, .x = 0, .y = 0 } })).image.?;
    try testing.expectEqual(1280, z.width);
    try testing.expectEqual(800, z.height);
    try testing.expectEqual(DESKTOP, (try pixels(a, z)).at(20, 20));
    // Out of the screen, or another screen: refused, with why.
    const out = try answer(a, ready, &desk, .{ .move = .{ .x = WIDTH, .y = 0 } });
    try testing.expectEqual(protocol.ScreenRefusalKind.failed, out.refused.?.kind);
    const other = try answer(a, ready, &desk, .{ .screenshot = .{ .screen = "2" } });
    try testing.expect(std.mem.find(u8, other.refused.?.reason, SCREEN) != null);
}

// The registrations are kept by name, one each, and one taken away goes.
test "the_registrations_are_kept_by_name_in_the_mocks_folder" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    const dir = t.path;
    try keep(a, io, dir, .{ .name = READY, .device_id = "a", .token = "t-a" }, READY);
    try keep(a, io, dir, .{ .name = STOPPED, .device_id = "b", .token = "t-b" }, STOPPED);
    try keep(a, io, dir, .{ .name = READY, .device_id = "c", .token = "t-c" }, READY);
    try testing.expectEqualStrings("c", (try registered(a, io, dir, READY)).?.device_id);
    try testing.expectEqualStrings("t-b", (try registered(a, io, dir, STOPPED)).?.token);
    try keep(a, io, dir, null, READY);
    try testing.expect(try registered(a, io, dir, READY) == null);
    try testing.expectEqual(1, (try load(a, io, dir)).len);
    // Why there are none, for the mock agents to say.
    try testing.expect(try missingReason(a, io, dir) == null);
    try missing(a, io, dir, "gasho-hub が見つからない");
    try testing.expectEqualStrings("gasho-hub が見つからない", (try missingReason(a, io, dir)).?);
    try missing(a, io, dir, null);
    try testing.expect(try missingReason(a, io, dir) == null);
}

const Heard = struct {
    arena: Allocator,
    messages: std.ArrayList(json.Value) = .empty,

    fn serve(h: *Heard, io: Io, server: *Io.net.Server) void {
        h.talk(io, server) catch {};
    }

    fn one(h: *Heard, sock: *std.http.Server.WebSocket) !void {
        const got = try sock.readSmallMessage();
        try h.messages.append(h.arena, try json.parse(h.arena, try h.arena.dupe(u8, got.data)));
    }

    fn talk(h: *Heard, io: Io, server: *Io.net.Server) !void {
        var stream = try server.accept(io);
        defer stream.close(io);
        const rb = try h.arena.alloc(u8, 4 << 20);
        var wb: [8192]u8 = undefined;
        var r = stream.reader(io, rb);
        var w = stream.writer(io, &wb);
        var s = std.http.Server.init(&r.interface, &w.interface);
        var request = try s.receiveHead();
        const key = switch (request.upgradeRequested()) {
            .websocket => |k| k.?,
            else => return error.NotWebSocket,
        };
        var sock = try request.respondWebSocket(.{ .key = key });
        try sock.flush();
        try h.one(&sock);
        try sock.writeMessage("{\"type\":\"welcome\"}", .text);
        try sock.flush();
        try h.one(&sock);
        try sock.writeMessage("{\"type\":\"screen.request\",\"requestId\":\"r1\",\"session\":{\"machine\":\"m\",\"sessionId\":\"s\"},\"command\":{\"type\":\"screenshot\"}}", .text);
        try sock.flush();
        try h.one(&sock);
        try sock.writeMessage(&.{ 0x0f, 0xa3, 'o', 'f', 'f' }, .connection_close);
        try sock.flush();
    }
};

// A connection speaks /ws/senju as a gasho-senju does: hello with its device and token, its status after welcome, and
// screen.result for each screen.request; it ends with the close code.
test "a_mock_says_hello_its_status_after_welcome_and_answers_screen_requests" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const io = testing.io;
    const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    var heard: Heard = .{ .arena = a };
    var task = try io.concurrent(Heard.serve, .{ &heard, io, &server });
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-");
    defer t.deinit();
    try missing(a, io, t.path, "まだ");
    var ca = try http.bundleFromPem(testing.allocator, io, embed.cacert_pem);
    defer ca.deinit(testing.allocator);
    const url = try std.fmt.allocPrint(a, "ws://127.0.0.1:{d}/ws/senju", .{server.socket.address.getPort()});
    var desk: Desk = .{};
    var wait = MOST_WAIT;
    const close = try connect(testing.allocator, io, &MOCKS[0], t.path, .{ .name = READY, .device_id = "dev-1", .token = "tok-1" }, url, &ca, &desk, &wait);
    task.await(io);
    try testing.expectEqual(SENJU_OFF, close.?);
    try testing.expectEqual(FIRST_WAIT, wait);
    try testing.expect(try missingReason(a, io, t.path) == null);
    const m = heard.messages.items;
    try testing.expectEqual(3, m.len);
    try testing.expect(m[0].eql(try json.from(a, .{ .type = "hello", .deviceId = "dev-1", .token = "tok-1", .senjuVersion = VERSION, .platform = "x11" })));
    try testing.expectEqualStrings("status", m[1].get("type").?.string);
    try testing.expect(!m[1].get("stopped").?.bool);
    try testing.expectEqualStrings(SCREEN, m[1].get("screens").?.array.items[0].get("id").?.string);
    try testing.expectEqualStrings("screen.result", m[2].get("type").?.string);
    try testing.expectEqualStrings("r1", m[2].get("requestId").?.string);
    const image = m[2].get("result").?.get("image").?;
    try testing.expectEqual(WIDTH, image.get("width").?.int);
    try testing.expectEqualStrings("image/png", image.get("mime").?.string);
}
