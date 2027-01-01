// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The screen tools of Gasho's MCP server (`gasho-daemon mcp --tools …,screen`, senju/tools.rs): how they are listed,
//! how a call becomes a ScreenCommand, how a ScreenResult becomes the tool's answer, and how `gasho-daemon mcp` passes
//! a call to gasho-daemon over the control socket (op screen.call), naming its session by the key it was started with
//! (KEY_ENV). gasho-daemon decides whether the call may go (senju.zig) and sends it to the Gasho server.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Value = json.Value;
const Why = @import("../../base/why.zig").Why;
const osError = @import("../../base/why.zig").osError;
const task = @import("../../base/task.zig");
const util = @import("../../base/util.zig");
const protocol = @import("../../proto/protocol.zig");

/// The variables `gasho-daemon mcp` is started with for the tools gasho-daemon answers (Tools.needsKey): the key that
/// names its session (made anew at each start of the agent), and gasho-daemon's control socket.
pub const KEY_ENV = "GASHO_SCREEN_KEY";
pub const SOCKET_ENV = "GASHO_SCREEN_SOCKET";

/// The control socket's op that calls a screen tool.
pub const CALL_OP = "screen.call";

/// How long a call waits for the person's answer to a question before it says it waits (and the answer, when it comes
/// later, is told to the session in a line).
pub const ANSWER_WAIT: Io.Duration = .fromSeconds(60);
/// How long gasho-daemon waits for screen.result: the Gasho server answers within 30 s.
pub const RESULT_WAIT: Io.Duration = .fromSeconds(35);
/// How long `gasho-daemon mcp` waits for gasho-daemon's answer, and the tool timeout the agents are given (Codex's
/// tool_timeout_sec): 2 × (ANSWER_WAIT + RESULT_WAIT) and more.
pub const TOOL_TIMEOUT: Io.Duration = .fromSeconds(2 * (60 + 35) + 20);
/// wait waits at most this long.
pub const MAX_WAIT_SECONDS: f64 = 30.0;

pub const DEVICES = "screen_devices";
pub const WAIT = "screen_wait";

/// The tools, by the commands they send (ScreenAction), then those that need no leave.
pub const NAMES = [10][]const u8{
    "screen_screenshot",
    "screen_zoom",
    "screen_click",
    "screen_type_text",
    "screen_key",
    "screen_scroll",
    "screen_move",
    "screen_drag",
    DEVICES,
    WAIT,
};

/// The paragraph of the rule on the screen tools.
pub const RULE_TEXT = "画面の道具（screen_*）は、Gasho に登録した端末（Senju）の画面を撮り、押し、文字を打つ。座標は撮った画像の画素のまま渡す。操作の答えには、落ち着いてから撮り直した画面が付く。断られたら、答えの文のとおりにし、同じ呼び出しを繰り返さない。";

/// The arguments of the schemas, as JSON: `json.parse` keeps their order.
const DEVICE_PROP = "{\"type\":\"string\",\"description\":\"端末（Senju）の id。1 つしか無ければ省く\"}";
const SCREEN_PROP = "{\"type\":\"string\",\"description\":\"画面の id（screen_devices）。省けば主の画面\"}";
const SHOT_PROP = "{\"type\":\"boolean\",\"description\":\"false なら、操作のあと撮らない\"}";
const MODIFIERS_PROP = "{\"type\":\"string\",\"description\":\"押したままにするキー（shift、ctrl+alt）\"}";
const BUTTON_PROP = "{\"type\":\"string\",\"enum\":[\"left\",\"right\",\"middle\"]}";
const WAIT_PROP = "{\"type\":\"number\",\"minimum\":0,\"maximum\":30.0,\"description\":\"待つ秒数\"}";

fn intProp(comptime description: []const u8) []const u8 {
    return "{\"type\":\"integer\",\"description\":\"" ++ description ++ "\"}";
}

const PIXEL = intProp("画像の画素");

const Prop = struct { []const u8, []const u8 };

const DEVICE: Prop = .{ "device", DEVICE_PROP };
const SCREEN: Prop = .{ "screen", SCREEN_PROP };
const SHOT: Prop = .{ "screenshot", SHOT_PROP };
const MODIFIERS: Prop = .{ "modifiers", MODIFIERS_PROP };
const BUTTON: Prop = .{ "button", BUTTON_PROP };
const X: Prop = .{ "x", PIXEL };
const Y: Prop = .{ "y", PIXEL };

const Tool = struct {
    name: []const u8,
    title: []const u8,
    description: []const u8,
    props: []const Prop,
    required: []const []const u8 = &.{},
    read_only: bool,
};

const LIST = [_]Tool{
    .{ .name = NAMES[0], .title = "画面を撮る", .description = "端末の画面を撮る。", .props = &.{ DEVICE, SCREEN }, .read_only = true },
    .{
        .name = NAMES[1],
        .title = "画面の一部を拡大する",
        .description = "画面の一部を拡大して撮る。小さな字を読むとき。",
        .props = &.{ DEVICE, SCREEN, X, Y, .{ "width", PIXEL }, .{ "height", PIXEL } },
        .required = &.{ "x", "y", "width", "height" },
        .read_only = true,
    },
    .{
        .name = NAMES[2],
        .title = "押す",
        .description = "(x, y) を押す。",
        .props = &.{ DEVICE, SCREEN, X, Y, BUTTON, .{ "count", intProp("2 でダブルクリック") }, MODIFIERS, SHOT },
        .required = &.{ "x", "y" },
        .read_only = false,
    },
    .{
        .name = NAMES[3],
        .title = "文字を打つ",
        .description = "キーボードのフォーカスのある所に文字を打つ。先に欄を押す。",
        .props = &.{ DEVICE, .{ "text", "{\"type\":\"string\",\"description\":\"日本語も、そのまま打つ\"}" }, SHOT },
        .required = &.{"text"},
        .read_only = false,
    },
    .{
        .name = NAMES[4],
        .title = "キーを押す",
        .description = "キーを同時に押す。",
        .props = &.{ DEVICE, .{ "keys", "{\"type\":\"string\",\"description\":\"ctrl+s、Return、alt+Tab など\"}" }, .{ "count", intProp("押す回数") }, SHOT },
        .required = &.{"keys"},
        .read_only = false,
    },
    .{
        .name = NAMES[5],
        .title = "スクロールする",
        .description = "(x, y) でスクロールする。",
        .props = &.{ DEVICE, SCREEN, X, Y, .{ "dx", intProp("右が正（ノッチ）") }, .{ "dy", intProp("下が正（ノッチ）") }, MODIFIERS, SHOT },
        .required = &.{ "x", "y", "dx", "dy" },
        .read_only = false,
    },
    .{
        .name = NAMES[6],
        .title = "ポインターを動かす",
        .description = "押さずに (x, y) へ動かす。",
        .props = &.{ DEVICE, SCREEN, X, Y, SHOT },
        .required = &.{ "x", "y" },
        .read_only = false,
    },
    .{
        .name = NAMES[7],
        .title = "ドラッグする",
        .description = "(x, y) で押して (toX, toY) で離す。",
        .props = &.{ DEVICE, SCREEN, X, Y, .{ "toX", PIXEL }, .{ "toY", PIXEL }, BUTTON, MODIFIERS, SHOT },
        .required = &.{ "x", "y", "toX", "toY" },
        .read_only = false,
    },
    .{
        .name = DEVICES,
        .title = "端末の一覧",
        .description = "画面を見せる端末（Senju）と画面、このセッションの許可の一覧。画像は無い。",
        .props = &.{},
        .read_only = true,
    },
    .{ .name = WAIT, .title = "待つ", .description = "アプリを待つ（30 秒まで）。撮らない。", .props = &.{.{ "seconds", WAIT_PROP }}, .read_only = true },
};

/// The tools, as tools/list says them (senju/tools.rs `list`). The descriptions are short: every session that has
/// them carries them.
pub fn list(arena: Allocator) Allocator.Error![]const Value {
    const out = try arena.alloc(Value, LIST.len);
    for (LIST, out) |t, *o| {
        var props: json.Object = .empty;
        for (t.props) |p| {
            try props.put(arena, p[0], json.parse(arena, p[1]) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Syntax => unreachable,
            });
        }
        o.* = try json.from(arena, .{
            .name = t.name,
            .title = t.title,
            .description = t.description,
            .inputSchema = .{ .type = @as([]const u8, "object"), .properties = Value{ .object = props }, .required = t.required },
            .annotations = .{ .readOnlyHint = t.read_only, .destructiveHint = !t.read_only, .openWorldHint = true },
        });
    }
    return out;
}

pub const Call = struct { device: ?[]const u8, command: protocol.ScreenCommand };

/// The command of a call of the tool `name` (one of NAMES' first eight), and the Senju it names. error.Failed: what
/// is wrong with the arguments, for the agent. The errors of the arguments are worded as serde words them.
pub fn commandOf(arena: Allocator, name: []const u8, args: Value, why: *Why) error{ Failed, OutOfMemory }!Call {
    const action: []const u8 = action: {
        for (NAMES[0..8]) |n| {
            if (std.mem.eql(u8, n, name)) break :action n["screen_".len..];
        }
        return why.fail(arena, "画面の命令ではありません：{s}", .{name});
    };
    var o: json.Object = switch (args) {
        .object => |x| try x.clone(arena),
        .null => .empty,
        else => return why.fail(arena, "引数はオブジェクトで渡します。", .{}),
    };
    var device: ?[]const u8 = null;
    // serde_json's remove with preserve_order is swap_remove: the order of the rest, which the errors follow, too.
    if (o.fetchSwapRemove("device")) |d| switch (d.value) {
        .null => {},
        .string => |s| device = s,
        else => return why.fail(arena, "device は文字列で渡します。", .{}),
    };
    inline for (@typeInfo(protocol.ScreenCommand).@"union".field_names, @typeInfo(protocol.ScreenCommand).@"union".field_types) |variant, F| {
        if (F != void) {
            if (std.mem.eql(u8, variant, action)) {
                return .{ .device = device, .command = @unionInit(protocol.ScreenCommand, variant, try fields(F, arena, o, why)) };
            }
        }
    }
    unreachable;
}

fn keysOf(comptime T: type) []const []const u8 {
    if (@hasDecl(T, "json_keys")) return &T.json_keys;
    const names = @typeInfo(T).@"struct".field_names;
    var out: [names.len][]const u8 = undefined;
    for (&out, names) |*k, n| k.* = n;
    const final = out;
    return &final;
}

fn invalid(arena: Allocator, why: *Why, comptime fmt: []const u8, args: anytype) error{ Failed, OutOfMemory } {
    return why.fail(arena, "引数が違います：" ++ fmt, args);
}

/// The fields of the variant T from `o` (its "type" aside), as serde reads them: each key in turn (an unknown one and a
/// value of the wrong kind fail at once), then what is missing.
fn fields(comptime T: type, arena: Allocator, o: json.Object, why: *Why) error{ Failed, OutOfMemory }!T {
    const s = @typeInfo(T).@"struct";
    const keys = comptime keysOf(T);
    var out: T = undefined;
    var seen: [s.field_names.len]bool = @splat(false);
    inline for (s.field_names, s.field_types) |name, F| {
        if (@typeInfo(F) == .optional) @field(out, name) = null;
    }
    next: for (o.keys(), o.values()) |key, value| {
        if (std.mem.eql(u8, key, "type")) continue;
        inline for (s.field_names, s.field_types, 0..) |name, F, i| {
            if (std.mem.eql(u8, key, keys[i])) {
                @field(out, name) = try read(F, arena, value, why);
                seen[i] = true;
                continue :next;
            }
        }
        return invalid(arena, why, "unknown field `{s}`, {s}", .{ key, comptime expected(keys) });
    }
    inline for (s.field_types, 0..) |F, i| {
        if (@typeInfo(F) != .optional and !seen[i]) return invalid(arena, why, "missing field `{s}`", .{keys[i]});
    }
    return out;
}

/// serde's OneOf.
fn expected(comptime keys: []const []const u8) []const u8 {
    if (keys.len == 1) return "expected `" ++ keys[0] ++ "`";
    if (keys.len == 2) return "expected `" ++ keys[0] ++ "` or `" ++ keys[1] ++ "`";
    var out: []const u8 = "expected one of ";
    for (keys, 0..) |k, i| out = out ++ (if (i > 0) ", `" else "`") ++ k ++ "`";
    return out;
}

fn read(comptime T: type, arena: Allocator, v: Value, why: *Why) error{ Failed, OutOfMemory }!T {
    if (@typeInfo(T) == .optional) {
        if (v == .null) return null;
        return try read(@typeInfo(T).optional.child, arena, v, why);
    }
    if (T == []const u8) return switch (v) {
        .string => |s| s,
        else => wrongType(arena, why, v, "a string"),
    };
    if (T == bool) return switch (v) {
        .bool => |b| b,
        else => wrongType(arena, why, v, "a boolean"),
    };
    if (T == protocol.Int) return switch (v) {
        .int => |i| i,
        // Above i64 by what it is.
        .uint => |u| invalid(arena, why, "{d} is out of the range of i64", .{u}),
        .float => |f| int: {
            const r = @round(f);
            const min: f64 = @floatFromInt(std.math.minInt(i64));
            const max: f64 = 9223372036854775808.0;
            if (std.math.isFinite(r) and r >= min and r < max) break :int @intFromFloat(r);
            break :int invalid(arena, why, "{d} is out of the range of i64", .{f});
        },
        else => wrongType(arena, why, v, "an integer (a finite number is rounded)"),
    };
    // MouseButton: a unit enum with `#[serde(other)]`.
    switch (v) {
        .string => |s| return std.meta.stringToEnum(T, s) orelse .unrecognized,
        .object => |m| {
            if (m.count() != 1) return invalid(arena, why, "invalid value: map, expected map with a single key", .{});
            if (m.values()[0] != .null) return wrongType(arena, why, m.values()[0], "unit");
            return std.meta.stringToEnum(T, m.keys()[0]) orelse .unrecognized;
        },
        else => return wrongType(arena, why, v, "string or map"),
    }
}

/// serde's invalid_type, with serde_json's words for what was there.
fn wrongType(arena: Allocator, why: *Why, v: Value, comptime wanted: []const u8) error{ Failed, OutOfMemory } {
    const got: []const u8 = switch (v) {
        .null => "null",
        .bool => |b| try std.fmt.allocPrint(arena, "boolean `{}`", .{b}),
        .int => |i| try std.fmt.allocPrint(arena, "integer `{d}`", .{i}),
        .uint => |u| try std.fmt.allocPrint(arena, "integer `{d}`", .{u}),
        .float => try std.fmt.allocPrint(arena, "floating point `{s}`", .{try json.stringifyAlloc(arena, v)}),
        .string => |s| try std.fmt.allocPrint(arena, "string {s}", .{try debugString(arena, s)}),
        .array => "sequence",
        .object => "map",
    };
    return invalid(arena, why, "invalid type: {s}, expected " ++ wanted, .{got});
}

/// Rust's `{:?}` of a string (control characters escaped; other characters as they are).
fn debugString(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.append(arena, '"');
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (it.nextCodepointSlice()) |bytes| {
        const c = std.unicode.utf8Decode(bytes) catch 0xfffd;
        switch (c) {
            '"' => try out.appendSlice(arena, "\\\""),
            '\\' => try out.appendSlice(arena, "\\\\"),
            '\t' => try out.appendSlice(arena, "\\t"),
            '\r' => try out.appendSlice(arena, "\\r"),
            '\n' => try out.appendSlice(arena, "\\n"),
            0 => try out.appendSlice(arena, "\\0"),
            1...8, 11, 12, 14...31, 0x7f...0x9f, 0xad, 0x200b...0x200f, 0x2028...0x202e, 0xfeff => try out.appendSlice(arena, try std.fmt.allocPrint(arena, "\\u{{{x}}}", .{c})),
            else => try out.appendSlice(arena, bytes),
        }
    }
    try out.append(arena, '"');
    return out.items;
}

/// A tool's answer: text, an error.
pub fn textAnswer(arena: Allocator, text: []const u8, is_error: bool) Allocator.Error!Value {
    return json.from(arena, .{ .content = .{.{ .type = @as([]const u8, "text"), .text = text }}, .isError = is_error });
}

/// The answer to a command that went: its image, with what its pixels are, and Senju's text; or why it was refused.
pub fn answerOf(arena: Allocator, command: protocol.ScreenCommand, device_name: []const u8, r: protocol.ScreenResult) Allocator.Error!Value {
    if (r.refused) |f| return textAnswer(arena, f.reason, true);
    var content: json.Array = .empty;
    var text: std.ArrayList([]const u8) = .empty;
    if (r.image) |i| {
        try content.append(arena, try json.from(arena, .{ .type = @as([]const u8, "image"), .data = i.data, .mimeType = i.mime }));
        const on = if (i.screen) |x| try std.fmt.allocPrint(arena, "（画面 {s}）", .{x}) else "";
        switch (command) {
            .zoom => |z| try text.append(arena, try std.fmt.allocPrint(
                arena,
                "{s}の画面の x={d}〜{d}、y={d}〜{d} を拡大した {d}x{d} の画像{s}。この画像の画素は画面の画素ではない。押すときは、画面の座標（この画像の (px, py) は ({d} + px×{d}/{d}, {d} + py×{d}/{d})）で渡す。",
                .{ device_name, z.x, z.x +% z.width, z.y, z.y +% z.height, i.width, i.height, on, z.x, z.width, i.width, z.y, z.height, i.height },
            )),
            else => try text.append(arena, try std.fmt.allocPrint(
                arena,
                "{s}の画面 {d}x{d} 画素{s}。座標は、この画像の画素のまま渡す（左上が原点）。",
                .{ device_name, i.width, i.height, on },
            )),
        }
    }
    if (r.text) |t| if (t.len > 0) try text.append(arena, t);
    if (text.items.len == 0) try text.append(arena, "済みました。");
    try content.append(arena, try json.from(arena, .{ .type = @as([]const u8, "text"), .text = try std.mem.join(arena, "\n", text.items) }));
    return json.from(arena, .{ .content = Value{ .array = content }, .isError = false });
}

/// The variables of the environment `callDaemon` reads.
pub const Env = struct {
    key: ?[]const u8 = null,
    socket: ?[]const u8 = null,

    /// From this process's environment.
    pub fn ofProcess() Env {
        return .{ .key = util.getenv(KEY_ENV), .socket = util.getenv(SOCKET_ENV) };
    }
};

/// Passes a call of a tool that gasho-daemon answers to it, with the control socket's `op` for it (CALL_OP, or
/// orchestration's), and gives its answer, as `gasho-daemon mcp`'s answer to tools/call. In `arena`.
pub fn callDaemon(arena: Allocator, io: Io, op: []const u8, name: []const u8, args: Value, env: Env) error{ OutOfMemory, Canceled }!Value {
    const key = env.key orelse "";
    const socket = env.socket orelse "";
    if (key.len == 0 or socket.len == 0) {
        return textAnswer(arena, "この道具は、Gasho が起動したセッションでだけ使えます。このセッションには使えません。", true);
    }
    const req = try json.from(arena, .{ .op = op, .key = key, .tool = name, .arguments = args });
    var why: Why = .{};
    const r = request(arena, io, socket, req, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => return textAnswer(arena, try std.fmt.allocPrint(
            arena,
            "gasho-daemon に届きませんでした（{s}）。gasho-daemon が動いていないか、更新の途中かもしれません。少し待ってから、もう一度呼びます。",
            .{why.text},
        ), true),
    };
    if (Value.asBool(r.get("ok")) == true) {
        return r.get("result") orelse try textAnswer(arena, "gasho-daemon が答えを返しませんでした。", true);
    }
    return textAnswer(arena, Value.asString(r.get("error")) orelse "gasho-daemon が断りました。", true);
}

const RequestError = error{ Failed, OutOfMemory, Canceled };

fn request(arena: Allocator, io: Io, socket: []const u8, req: Value, why: *Why) RequestError!Value {
    return task.withTimeout(io, TOOL_TIMEOUT, exchange, .{ arena, io, socket, req, why }) catch |e| switch (e) {
        // A read timeout of a socket.
        error.Timeout => why.fail(arena, "Resource temporarily unavailable (os error 11)", .{}),
        error.ConcurrencyUnavailable => why.fail(arena, "{t}", .{e}),
        error.Failed, error.OutOfMemory, error.Canceled => |x| x,
    };
}

fn streamFailure(arena: Allocator, err: anytype, why: *Why) RequestError {
    const e: anyerror = if (err) |x| x else error.Unexpected;
    if (e == error.Canceled) return error.Canceled;
    return why.fail(arena, "{s}", .{try osError(arena, e)});
}

fn exchange(arena: Allocator, io: Io, socket: []const u8, req: Value, why: *Why) RequestError!Value {
    const address = Io.net.UnixAddress.init(socket) catch return why.fail(arena, "path must be shorter than SUN_LEN", .{});
    const stream = address.connect(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return why.fail(arena, "{s}", .{try osError(arena, e)}),
    };
    defer stream.close(io);

    var out_buffer: [4096]u8 = undefined;
    var writer = stream.writer(io, &out_buffer);
    json.write(&writer.interface, req) catch return streamFailure(arena, writer.err, why);
    writer.interface.writeByte('\n') catch return streamFailure(arena, writer.err, why);
    writer.interface.flush() catch return streamFailure(arena, writer.err, why);

    var in_buffer: [4096]u8 = undefined;
    var reader = stream.reader(io, &in_buffer);
    var line: Io.Writer.Allocating = .init(arena);
    _ = reader.interface.streamDelimiterEnding(&line.writer, '\n') catch |e| switch (e) {
        error.ReadFailed => return streamFailure(arena, reader.err, why),
        error.WriteFailed => return error.OutOfMemory,
    };
    if (!std.unicode.utf8ValidateSlice(line.written())) return why.fail(arena, "stream did not contain valid UTF-8", .{});
    var diag: json.Diagnostic = .{};
    return json.parseWith(arena, line.written(), &diag) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Syntax => why.fail(arena, "{f}", .{diag}),
    };
}
