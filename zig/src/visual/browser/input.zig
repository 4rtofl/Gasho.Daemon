// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What is done to a tab with the mouse and the keys, in the DevTools Protocol's words (browser/input.rs). Each tab
//! has a queue that is taken one after the other, so that everything reaches the page in the order it was sent, whoever
//! sent it. While the page is slow, the moves of the mouse and the scrolls that wait in a row become one.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Why = @import("../../base/why.zig").Why;
const clone = @import("../../base/clone.zig").clone;
const protocol = @import("../../proto/protocol.zig");
const Cdp = @import("cdp.zig").Cdp;
const Mailbox = @import("mailbox.zig").Mailbox;

const BrowserInput = protocol.BrowserInput;
const Modifier = protocol.BrowserModifier;
const Action = protocol.BrowserInputAction;
const MouseButton = protocol.MouseButton;

/// How long a page may take over one input before the next is sent after it all the same.
const wait: Io.Duration = .fromSeconds(1);

/// An input that waits, and the memory its texts are in.
pub const Item = struct {
    input: BrowserInput,
    arena: ?*std.heap.ArenaAllocator = null,

    pub fn deinit(i: Item) void {
        const arena = i.arena orelse return;
        const gpa = arena.child_allocator;
        arena.deinit();
        gpa.destroy(arena);
    }
};

/// The queue of one tab's session. It ends when it is closed and all that waits has been sent.
pub const Queue = struct {
    gpa: Allocator,
    io: Io,
    cdp: *Cdp,
    session: []u8,
    inbox: Mailbox(Item) = .{},
    /// Kept by the tab and by the task.
    refs: std.atomic.Value(usize) = .init(1),

    pub fn start(gpa: Allocator, io: Io, group: *Io.Group, cdp: *Cdp, session: []const u8) Allocator.Error!*Queue {
        const q = try gpa.create(Queue);
        errdefer gpa.destroy(q);
        q.* = .{ .gpa = gpa, .io = io, .cdp = cdp, .session = try gpa.dupe(u8, session) };
        cdp.retain();
        _ = q.refs.fetchAdd(1, .seq_cst);
        group.concurrent(io, run, .{q}) catch {
            // Without a task, nothing is sent.
            q.inbox.close(io);
            q.release();
        };
        return q;
    }

    /// Puts a copy of `input` at the end.
    pub fn send(q: *Queue, input: BrowserInput) void {
        const arena = q.gpa.create(std.heap.ArenaAllocator) catch return;
        arena.* = .init(q.gpa);
        var item: Item = .{ .input = .unrecognized, .arena = arena };
        item.input = clone(arena.allocator(), input) catch return item.deinit();
        if (!q.inbox.put(q.io, q.gpa, item)) item.deinit();
    }

    /// The tab lets it go.
    pub fn close(q: *Queue) void {
        q.inbox.close(q.io);
        q.release();
    }

    fn release(q: *Queue) void {
        if (q.refs.fetchSub(1, .seq_cst) != 1) return;
        while (q.inbox.tryGet(q.io)) |i| i.deinit();
        q.inbox.deinit(q.gpa);
        q.cdp.release();
        q.gpa.free(q.session);
        q.gpa.destroy(q);
    }

    fn run(q: *Queue) Io.Cancelable!void {
        defer q.release();
        var hand: Hand = .{};
        var waiting: std.ArrayList(Item) = .empty;
        defer {
            for (waiting.items) |i| i.deinit();
            waiting.deinit(q.gpa);
        }
        while (true) {
            if (waiting.items.len == 0) {
                const first = try q.inbox.get(q.io, null) orelse return;
                waiting.append(q.gpa, first) catch first.deinit();
            }
            while (q.inbox.tryGet(q.io)) |i| add(q.gpa, &waiting, i);
            if (waiting.items.len == 0) continue;
            const next = waiting.orderedRemove(0);
            defer next.deinit();
            var arena: std.heap.ArenaAllocator = .init(q.gpa);
            defer arena.deinit();
            const a = arena.allocator();
            const commands = hand.commands(a, next.input) catch continue;
            for (commands) |c| {
                var why: Why = .{};
                _ = q.cdp.callWithin(a, wait, q.session, c.method, c.params, &why) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => {},
                };
            }
        }
    }
};

fn sameModifiers(a: ?[]const Modifier, b: ?[]const Modifier) bool {
    const x = a orelse return b == null;
    const y = b orelse return false;
    return std.mem.eql(Modifier, x, y);
}

/// Puts `new` at the end of the queue, as one with a move or a scroll that already waits there. It takes `new`.
pub fn add(gpa: Allocator, waiting: *std.ArrayList(Item), new: Item) void {
    if (waiting.items.len > 0) {
        const last = &waiting.items[waiting.items.len - 1];
        switch (last.input) {
            .mouse => |m| if (m.action == .move and new.input == .mouse and new.input.mouse.action == .move) {
                last.deinit();
                last.* = new;
                return;
            },
            .wheel => |*w| if (new.input == .wheel and sameModifiers(w.modifiers, new.input.wheel.modifiers)) {
                const more = new.input.wheel;
                w.dx += more.dx;
                w.dy += more.dy;
                w.x = more.x;
                w.y = more.y;
                new.deinit();
                return;
            },
            else => {},
        }
    }
    waiting.append(gpa, new) catch new.deinit();
}

/// The bits of the modifiers, as the protocol has them.
fn bits(held: ?[]const Modifier) u8 {
    var b: u8 = 0;
    for (held orelse &.{}) |m| b |= switch (m) {
        .alt => 1,
        .ctrl => 2,
        .meta => 4,
        .shift => 8,
        .unrecognized => 0,
    };
    return b;
}

pub const Command = struct { method: []const u8, params: json.Value };

/// The buttons that are down, which each event of the mouse tells.
pub const Hand = struct {
    down: u8 = 0,

    pub fn commands(h: *Hand, a: Allocator, input: BrowserInput) Allocator.Error![]const Command {
        var out: std.ArrayList(Command) = .empty;
        switch (input) {
            .mouse => |m| try h.mouse(a, &out, m.action, m.button, m.clicks orelse 1, bits(m.modifiers), m.x, m.y),
            .wheel => |w| try out.append(a, .{ .method = "Input.dispatchMouseEvent", .params = try json.from(a, .{
                .type = "mouseWheel",
                .x = w.x,
                .y = w.y,
                .deltaX = w.dx,
                .deltaY = w.dy,
                .buttons = h.down,
                .modifiers = bits(w.modifiers),
            }) }),
            .key => |k| {
                const held = bits(k.modifiers);
                switch (k.action) {
                    .down => try keyDown(a, &out, k.key, k.code, k.text, k.repeat == true, held),
                    .up => try out.append(a, .{ .method = "Input.dispatchKeyEvent", .params = try keyEvent(a, "keyUp", k.key, k.code, held) }),
                    else => {},
                }
            },
            .text => |t| try out.append(a, .{ .method = "Input.insertText", .params = try json.from(a, .{ .text = t.text }) }),
            .compose => |c| try out.append(a, .{ .method = "Input.imeSetComposition", .params = try json.from(a, .{
                .text = c.text,
                .selectionStart = c.selection_start,
                .selectionEnd = c.selection_end,
            }) }),
            .unrecognized => {},
        }
        return out.items;
    }

    fn mouse(h: *Hand, a: Allocator, out: *std.ArrayList(Command), action: Action, button: ?MouseButton, clicks_: i64, held: u8, x: f64, y: f64) Allocator.Error!void {
        const name: []const u8, const bit: u8 = switch (button orelse .left) {
            .right => .{ "right", 2 },
            .middle => .{ "middle", 4 },
            else => .{ "left", 1 },
        };
        // The one a drag is made with.
        const dragging: []const u8 = if (h.down & 1 != 0) "left" else if (h.down & 2 != 0) "right" else if (h.down & 4 != 0) "middle" else "none";
        const clicks: i64 = std.math.clamp(clicks_, 1, 3);
        var kind: []const u8 = undefined;
        var button_name = name;
        var count = clicks;
        var at_x = x;
        var at_y = y;
        switch (action) {
            .down => {
                h.down |= bit;
                kind = "mousePressed";
            },
            .up => {
                h.down &= ~bit;
                kind = "mouseReleased";
            },
            .move => {
                kind = "mouseMoved";
                button_name = dragging;
                count = 0;
            },
            // Out of the page: what is under the mouse is told that it left.
            .leave => {
                kind = "mouseMoved";
                button_name = dragging;
                count = 0;
                at_x = -1.0;
                at_y = -1.0;
            },
            .unrecognized => return,
        }
        try out.append(a, .{ .method = "Input.dispatchMouseEvent", .params = try json.from(a, .{
            .type = kind,
            .x = at_x,
            .y = at_y,
            .button = button_name,
            .buttons = h.down,
            .clickCount = count,
            .modifiers = held,
            .pointerType = "mouse",
        }) });
    }
};

fn keyEvent(a: Allocator, kind: []const u8, key: []const u8, code: []const u8, held: u8) Allocator.Error!json.Value {
    const vk = keyCode(key, code);
    const sided = !std.mem.startsWith(u8, code, "Arrow") and !std.mem.startsWith(u8, code, "Bracket");
    const location: u8 = if (std.mem.startsWith(u8, code, "Numpad"))
        3
    else if (std.mem.endsWith(u8, code, "Left") and sided)
        1
    else if (std.mem.endsWith(u8, code, "Right") and sided)
        2
    else
        0;
    // Without nativeVirtualKeyCode: with it, what the page leaves goes on to Chromium's own shortcuts, and Ctrl+W ends it.
    return json.from(a, .{
        .type = kind,
        .key = key,
        .code = code,
        .windowsVirtualKeyCode = vk,
        .modifiers = held,
        .location = location,
        .isKeypad = location == 3,
    });
}

/// The UTF-16 units of a text.
fn utf16Len(s: []const u8) usize {
    var n: usize = 0;
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (it.nextCodepoint()) |c| n += if (c >= 0x10000) 2 else 1;
    return n;
}

fn keyDown(a: Allocator, out: *std.ArrayList(Command), key: []const u8, code: []const u8, typed: ?[]const u8, repeat: bool, held: u8) Allocator.Error!void {
    const shortcut = held & (2 | 4) != 0;
    // A form is sent, and a line broken, by a carriage return.
    const text: []const u8 = if (std.mem.eql(u8, key, "Enter") and !shortcut) "\r" else typed orelse "";
    // One key's text holds three UTF-16 units at most; more goes as text.
    const of_key = utf16Len(text) <= 3;
    var e = try keyEvent(a, if (text.len == 0 or !of_key) "rawKeyDown" else "keyDown", key, code, held);
    try json.put(a, &e, "autoRepeat", .{ .bool = repeat });
    if (text.len > 0 and of_key) try json.put(a, &e, "text", .{ .string = text });
    if (editing(key, held, builtin.os.tag == .macos)) |c| try json.put(a, &e, "commands", try json.from(a, .{c}));
    try out.append(a, .{ .method = "Input.dispatchKeyEvent", .params = e });
    if (!of_key) try out.append(a, .{ .method = "Input.insertText", .params = try json.from(a, .{ .text = text }) });
}

/// The editing command of a shortcut that Chromium does not do by itself on the system it runs on, as the app may be on
/// another: a Mac's keys everywhere, and those with Ctrl on a Mac (`mac`). Chromium does one only where text is
/// edited; elsewhere the key does what it does without. Pasting is not one: the app sends what is pasted as text.
pub fn editing(key: []const u8, held: u8, mac: bool) ?[]const u8 {
    const alt = 1;
    const ctrl = 2;
    const meta = 4;
    const shift = held & 8 != 0;
    const with = held & ~@as(u8, 8);
    const eql = struct {
        fn f(k: []const u8, v: []const u8) bool {
            return std.mem.eql(u8, k, v);
        }
    }.f;
    if (with == meta or (mac and with == ctrl)) {
        if (key.len == 1) switch (std.ascii.toLower(key[0])) {
            'a' => if (!shift) return "selectAll",
            'c' => if (!shift) return "copy",
            'x' => if (!shift) return "cut",
            'z' => return if (shift) "redo" else "undo",
            'y' => if (!shift) return "redo",
            else => {},
        };
    }
    var goes: []const u8 = undefined;
    var selects: []const u8 = undefined;
    const pick = struct {
        fn f(g: *[]const u8, s: *[]const u8, a: []const u8, b: []const u8) void {
            g.* = a;
            s.* = b;
        }
    }.f;
    if (with == meta and eql(key, "ArrowLeft")) {
        pick(&goes, &selects, "moveToLeftEndOfLine", "moveToLeftEndOfLineAndModifySelection");
    } else if (with == meta and eql(key, "ArrowRight")) {
        pick(&goes, &selects, "moveToRightEndOfLine", "moveToRightEndOfLineAndModifySelection");
    } else if (with == meta and eql(key, "ArrowUp")) {
        pick(&goes, &selects, "moveToBeginningOfDocument", "moveToBeginningOfDocumentAndModifySelection");
    } else if (with == meta and eql(key, "ArrowDown")) {
        pick(&goes, &selects, "moveToEndOfDocument", "moveToEndOfDocumentAndModifySelection");
    } else if (with == meta and eql(key, "Backspace")) {
        pick(&goes, &selects, "deleteToBeginningOfLine", "deleteToBeginningOfLine");
    } else if (with == meta and eql(key, "Delete")) {
        pick(&goes, &selects, "deleteToEndOfLine", "deleteToEndOfLine");
    } else if (with == ctrl and eql(key, "Home") and mac) {
        pick(&goes, &selects, "moveToBeginningOfDocument", "moveToBeginningOfDocumentAndModifySelection");
    } else if (with == ctrl and eql(key, "End") and mac) {
        pick(&goes, &selects, "moveToEndOfDocument", "moveToEndOfDocumentAndModifySelection");
    } else if ((with == alt or with == ctrl) and (with == alt or mac)) {
        if (eql(key, "ArrowLeft")) {
            pick(&goes, &selects, "moveWordLeft", "moveWordLeftAndModifySelection");
        } else if (eql(key, "ArrowRight")) {
            pick(&goes, &selects, "moveWordRight", "moveWordRightAndModifySelection");
        } else if (eql(key, "Backspace")) {
            pick(&goes, &selects, "deleteWordBackward", "deleteWordBackward");
        } else if (eql(key, "Delete")) {
            pick(&goes, &selects, "deleteWordForward", "deleteWordForward");
        } else return null;
    } else return null;
    return if (shift) selects else goes;
}

/// `str::parse::<u32>`.
fn number(s: []const u8) ?u32 {
    const d = if (std.mem.startsWith(u8, s, "+")) s[1..] else s;
    if (d.len == 0) return null;
    var n: u32 = 0;
    for (d) |c| {
        if (c < '0' or c > '9') return null;
        n = std.math.add(u32, std.math.mul(u32, n, 10) catch return null, c - '0') catch return null;
    }
    return n;
}

const named_keys = std.StaticStringMap(u32).initComptime(.{
    .{ "Backspace", 8 },    .{ "Tab", 9 },          .{ "Clear", 12 },       .{ "Enter", 13 },
    .{ "Shift", 16 },       .{ "Control", 17 },     .{ "Alt", 18 },         .{ "Pause", 19 },
    .{ "CapsLock", 20 },    .{ "Escape", 27 },      .{ "Convert", 28 },     .{ "NonConvert", 29 },
    .{ " ", 32 },           .{ "PageUp", 33 },      .{ "PageDown", 34 },    .{ "End", 35 },
    .{ "Home", 36 },        .{ "ArrowLeft", 37 },   .{ "ArrowUp", 38 },     .{ "ArrowRight", 39 },
    .{ "ArrowDown", 40 },   .{ "PrintScreen", 44 }, .{ "Insert", 45 },      .{ "Delete", 46 },
    .{ "ContextMenu", 93 }, .{ "NumLock", 144 },    .{ "ScrollLock", 145 },
});

const placed_codes = std.StaticStringMap(u32).initComptime(.{
    .{ "Semicolon", 186 },     .{ "Equal", 187 },          .{ "Comma", 188 },     .{ "Minus", 189 },
    .{ "Period", 190 },        .{ "Slash", 191 },          .{ "Backquote", 192 }, .{ "BracketLeft", 219 },
    .{ "Backslash", 220 },     .{ "BracketRight", 221 },   .{ "Quote", 222 },     .{ "IntlBackslash", 226 },
    .{ "IntlRo", 226 },        .{ "NumpadMultiply", 106 }, .{ "NumpadAdd", 107 }, .{ "NumpadSubtract", 109 },
    .{ "NumpadDecimal", 110 }, .{ "NumpadDivide", 111 },
});

/// The Windows virtual key code of a key: KeyboardEvent.keyCode, which pages still read.
fn keyCode(key: []const u8, code: []const u8) u32 {
    if (std.mem.eql(u8, key, "Meta")) return if (std.mem.eql(u8, code, "MetaRight")) 92 else 91;
    if (named_keys.get(key)) |n| return n;
    if (std.mem.startsWith(u8, key, "F")) if (number(key[1..])) |n| if (n >= 1 and n <= 24) return 111 + n;
    // By its place on the keyboard: a letter is the same key with Shift and in another layout's script.
    for ([_][]const u8{ "Key", "Digit" }) |p| {
        if (std.mem.startsWith(u8, code, p)) {
            if (code.len > p.len) return code[p.len];
            break;
        }
    }
    if (placed_codes.get(code)) |n| return n;
    if (std.mem.startsWith(u8, code, "Numpad")) if (number(code["Numpad".len..])) |n| if (n <= 9) return 96 + n;
    return 0;
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn parsed(a: Allocator, text: []const u8) !BrowserInput {
    return protocol.parse(BrowserInput, a, text);
}

fn shown(a: Allocator, items: []const Item) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (items) |i| {
        try out.appendSlice(a, try protocol.stringify(a, i.input));
        try out.append(a, '\n');
    }
    return out.items;
}

test "moves and scrolls in a row become one and nothing passes another" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const mouse = struct {
        fn f(al: Allocator, action: []const u8, x: i32) !BrowserInput {
            return parsed(al, try std.fmt.allocPrint(al, "{{\"type\":\"mouse\",\"action\":\"{s}\",\"x\":{d},\"y\":0,\"button\":\"left\"}}", .{ action, x }));
        }
    }.f;
    const wheel = struct {
        fn f(al: Allocator, dy: i32, y: i32) !BrowserInput {
            return parsed(al, try std.fmt.allocPrint(al, "{{\"type\":\"wheel\",\"x\":1,\"y\":{d},\"dx\":0,\"dy\":{d}}}", .{ y, dy }));
        }
    }.f;
    var q: std.ArrayList(Item) = .empty;
    for ([_]BrowserInput{
        try mouse(a, "move", 1), try mouse(a, "move", 2), try mouse(a, "down", 2), try mouse(a, "move", 3),
        try mouse(a, "move", 4), try mouse(a, "up", 4),   try wheel(a, 10, 5),     try wheel(a, -3, 6),
        try mouse(a, "move", 5), try wheel(a, 1, 7),
    }) |i| add(a, &q, .{ .input = i });
    var want: [7]Item = undefined;
    for ([_]BrowserInput{
        try mouse(a, "move", 2), try mouse(a, "down", 2), try mouse(a, "move", 4), try mouse(a, "up", 4),
        try wheel(a, 7, 6),      try mouse(a, "move", 5), try wheel(a, 1, 7),
    }, &want) |i, *w| w.* = .{ .input = i };
    try testing.expectEqualStrings(try shown(a, &want), try shown(a, q.items));
}

fn one(a: Allocator, hand: *Hand, text: []const u8) !json.Value {
    const c = try hand.commands(a, try parsed(a, text));
    try testing.expectEqual(@as(usize, 1), c.len);
    return c[0].params;
}

fn expectField(a: Allocator, want: []const u8, v: json.Value, key: []const u8) !void {
    try testing.expectEqualStrings(want, try json.stringifyAlloc(a, v.get(key) orelse .null));
}

test "the button that is down is told while it drags" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var hand: Hand = .{};
    const down = try one(a, &hand, "{\"type\":\"mouse\",\"action\":\"down\",\"x\":5,\"y\":6,\"button\":\"left\",\"clicks\":2}");
    try expectField(a, "\"mousePressed\"", down, "type");
    try expectField(a, "1", down, "buttons");
    try expectField(a, "2", down, "clickCount");
    const moved = try one(a, &hand, "{\"type\":\"mouse\",\"action\":\"move\",\"x\":7,\"y\":8}");
    try expectField(a, "\"left\"", moved, "button");
    try expectField(a, "1", moved, "buttons");
    const up = try one(a, &hand, "{\"type\":\"mouse\",\"action\":\"up\",\"x\":5,\"y\":6,\"button\":\"left\",\"clicks\":2}");
    try expectField(a, "0", up, "buttons");
    const left = try one(a, &hand, "{\"type\":\"mouse\",\"action\":\"leave\",\"x\":5,\"y\":6,\"button\":\"left\",\"clicks\":2}");
    try expectField(a, "-1.0", left, "x");
    try expectField(a, "\"none\"", left, "button");
}

const KeyCase = struct {
    key: []const u8,
    code: []const u8,
    text: ?[]const u8 = null,
    held: []const []const u8 = &.{},
};

fn keyCommands(a: Allocator, hand: *Hand, k: KeyCase) ![]const Command {
    var v = try json.from(a, .{ .type = "key", .action = "down", .key = k.key, .code = k.code, .modifiers = k.held });
    if (k.text) |t| try json.put(a, &v, "text", .{ .string = t });
    return hand.commands(a, try protocol.fromJson(BrowserInput, a, v));
}

test "keys are told as a keyboard tells them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var h: Hand = .{};
    const big = (try keyCommands(a, &h, .{ .key = "A", .code = "KeyA", .text = "A", .held = &.{"shift"} }))[0].params;
    try expectField(a, "\"keyDown\"", big, "type");
    try expectField(a, "\"A\"", big, "text");
    try expectField(a, "65", big, "windowsVirtualKeyCode");
    try expectField(a, "8", big, "modifiers");
    const left = (try keyCommands(a, &h, .{ .key = "ArrowLeft", .code = "ArrowLeft" }))[0].params;
    try expectField(a, "\"rawKeyDown\"", left, "type");
    try expectField(a, "37", left, "windowsVirtualKeyCode");
    try expectField(a, "0", left, "location");
    try expectField(a, "\"\\r\"", (try keyCommands(a, &h, .{ .key = "Enter", .code = "Enter" }))[0].params, "text");
    try expectField(a, "2", (try keyCommands(a, &h, .{ .key = "Shift", .code = "ShiftRight", .held = &.{"shift"} }))[0].params, "location");
    try expectField(a, "101", (try keyCommands(a, &h, .{ .key = "5", .code = "Numpad5", .text = "5" }))[0].params, "windowsVirtualKeyCode");
    try expectField(a, "116", (try keyCommands(a, &h, .{ .key = "F5", .code = "F5" }))[0].params, "windowsVirtualKeyCode");
    try expectField(a, "[\"selectAll\"]", (try keyCommands(a, &h, .{ .key = "a", .code = "KeyA", .held = &.{"meta"} }))[0].params, "commands");
    try testing.expect((try keyCommands(a, &h, .{ .key = "v", .code = "KeyV", .held = &.{"meta"} }))[0].params.get("commands") == null);
    const up = (try keyCommands(a, &h, .{ .key = "ArrowUp", .code = "ArrowUp", .held = &.{ "meta", "shift" } }))[0].params;
    try expectField(a, "[\"moveToBeginningOfDocumentAndModifySelection\"]", up, "commands");
    const long = try keyCommands(a, &h, .{ .key = "x", .code = "KeyX", .text = "👨‍👩‍👧" });
    try testing.expectEqual(@as(usize, 2), long.len);
    try testing.expectEqualStrings("Input.insertText", long[1].method);
}

// 4rtofl/Gasho.Daemon#429, 19: which keys are given a command on which system
test "the editing keys of the other system are told as commands" {
    const alt = 1;
    const ctrl = 2;
    const meta = 4;
    const shift = 8;
    for ([_]bool{ true, false }) |mac| {
        try testing.expectEqualStrings("moveToLeftEndOfLine", editing("ArrowLeft", meta, mac).?);
        try testing.expectEqualStrings("moveWordRightAndModifySelection", editing("ArrowRight", alt | shift, mac).?);
        try testing.expectEqualStrings("deleteToBeginningOfLine", editing("Backspace", meta, mac).?);
        for ([_]struct { []const u8, u8 }{ .{ "ArrowLeft", 0 }, .{ "ArrowLeft", alt | meta }, .{ "ArrowUp", alt }, .{ "End", 0 } }) |c| {
            try testing.expectEqual(@as(?[]const u8, null), editing(c[0], c[1], mac));
        }
    }
    // Chromium knows these where they are its own.
    for ([_]struct { []const u8, u8, []const u8 }{
        .{ "ArrowLeft", ctrl, "moveWordLeft" },
        .{ "Delete", ctrl, "deleteWordForward" },
        .{ "End", ctrl | shift, "moveToEndOfDocumentAndModifySelection" },
        .{ "a", ctrl, "selectAll" },
    }) |c| {
        try testing.expectEqualStrings(c[2], editing(c[0], c[1], true).?);
        try testing.expectEqual(@as(?[]const u8, null), editing(c[0], c[1], false));
    }
}
