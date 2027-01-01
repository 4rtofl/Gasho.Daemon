// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What is read of a page, by page.js in the page's own world of it (browser/page.rs): elements, their places, the
//! text selected. Nothing here changes the page but `reveal`, which scrolls it, and `choose`, which chooses in a
//! <select>.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const Why = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const Cdp = @import("cdp.zig").Cdp;

pub const script = @import("embed").page_js;
/// The world's name.
pub const world_name = "gasho";
/// The function that page.js tells of the title and the text fields with.
pub const tell_name = "gashoTell";

/// The apps give up after 5 s.
const wait: Io.Duration = .fromSeconds(4);
/// The marks hold the picture up.
const marks_wait: Io.Duration = .fromSeconds(1);
/// The most UTF-16 units of the text selected.
const selection_units = 100_000;
const role_chars = 100;
const name_chars = 300;

const Error = error{ Failed, OutOfMemory, Canceled };

/// The document a tab shows: where its world is. It keeps the connection until `deinit`.
pub const Page = struct {
    gpa: Allocator,
    cdp: *Cdp,
    session: []u8,
    world: i64,

    pub fn init(gpa: Allocator, cdp: *Cdp, session: []const u8, world: i64) Allocator.Error!Page {
        const s = try gpa.dupe(u8, session);
        cdp.retain();
        return .{ .gpa = gpa, .cdp = cdp, .session = s, .world = world };
    }

    pub fn deinit(p: Page) void {
        p.cdp.release();
        p.gpa.free(p.session);
    }

    pub fn copy(p: Page) Allocator.Error!Page {
        return init(p.gpa, p.cdp, p.session, p.world);
    }

    fn call(p: Page, a: Allocator, within: Io.Duration, method: []const u8, params: json.Value, why: *Why) Error!json.Value {
        return p.cdp.callWithin(a, within, p.session, method, params, why);
    }

    fn evaluate(p: Page, a: Allocator, within: Io.Duration, expression: []const u8, by_value: bool, why: *Why) Error!json.Value {
        const params = try json.from(a, .{ .expression = expression, .contextId = p.world, .returnByValue = by_value });
        const r = try p.call(a, within, "Runtime.evaluate", params, why);
        if (r.get("exceptionDetails") != null) {
            why.text = "ページを読めませんでした。";
            return error.Failed;
        }
        return r.get("result") orelse .null;
    }

    /// The element at a place of the page of the address `url`; null where there is none. All is in `a`.
    pub fn element(p: Page, a: Allocator, x: f64, y: f64, url: []const u8, why: *Why) Error!?protocol.BrowserElement {
        const expression = try std.fmt.allocPrint(a, "gasho.at({d}, {d})", .{ x, y });
        const found = try p.evaluate(a, wait, expression, false, why);
        const object = json.Value.asString(found.get("objectId")) orelse return null;
        // Rust asks the two at once, each with `wait`: one after the other, the second has what is left of it.
        const asked = Io.Clock.awake.now(p.cdp.io);
        const described = p.call(a, wait, "Runtime.callFunctionOn", try json.from(a, .{
            .functionDeclaration = "function () { return gasho.describe(this); }",
            .objectId = object,
            .returnByValue = true,
        }), why);
        var tree_why: Why = .{};
        const left: Io.Duration = .fromNanoseconds(@max(0, wait.nanoseconds - asked.durationTo(Io.Clock.awake.now(p.cdp.io)).nanoseconds));
        const tree = p.call(a, left, "Accessibility.getPartialAXTree", try json.from(a, .{
            .objectId = object,
            .fetchRelatives = false,
        }), &tree_why);
        p.cdp.tell(p.session, "Runtime.releaseObject", try json.from(a, .{ .objectId = object }));
        const told = get(get(try described, "result"), "value");
        // Without the accessibility tree, the element is told all the same.
        const whole = tree catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => json.Value.null,
        };
        const nodes = json.Value.asArray(whole.get("nodes")) orelse &.{};
        const node: json.Value = if (nodes.len > 0) nodes[0] else .null;
        var name: ?[]const u8 = null;
        if (json.Value.asBool(told.get("named")) == true) name = text(get(get(node, "name"), "value"), name_chars);
        if (name == null) name = text(get(told, "name"), name_chars);
        var role = text(get(get(node, "role"), "value"), role_chars);
        if (role) |r| if (std.mem.eql(u8, r, "none") or std.mem.eql(u8, r, "generic")) {
            role = null;
        };
        const selector = strings(a, get(told, "selector")) catch return error.OutOfMemory;
        const where = rect(get(told, "rect")) orelse return null;
        return .{
            .label = text(get(told, "label"), role_chars) orelse "",
            .name = name,
            .rect = where,
            .role = role,
            .selector = selector orelse return null,
            .url = url,
        };
    }

    pub fn reveal(p: Page, a: Allocator, selector: []const []const u8) Error!void {
        const list = try json.stringifyAlloc(a, try json.from(a, selector));
        var why: Why = .{};
        _ = p.evaluate(a, wait, try std.fmt.allocPrint(a, "void gasho.reveal({s})", .{list}), true, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
    }

    pub const Selected = struct { text: []const u8, truncated: bool };

    /// The text selected, and whether there was more.
    pub fn selection(p: Page, a: Allocator, why: *Why) Error!Selected {
        const expression = std.fmt.comptimePrint("gasho.selection({d})", .{selection_units});
        const r = try p.evaluate(a, wait, expression, true, why);
        const v = get(r, "value");
        const truncated = json.Value.asBool(v.get("truncated")) == true;
        if (json.Value.asString(v.get("text"))) |s| return .{ .text = s, .truncated = truncated };
        return .{ .text = "", .truncated = false };
    }

    /// Ends the list `n` of a <select>, with a choice or none. False: that cannot be chosen any more.
    pub fn choose(p: Page, n: i64, choice: ?usize) Io.Cancelable!bool {
        var arena: std.heap.ArenaAllocator = .init(p.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const expression = (if (choice) |c|
            std.fmt.allocPrint(a, "gasho.choose({d}, {d})", .{ n, c })
        else
            std.fmt.allocPrint(a, "gasho.choose({d}, null)", .{n})) catch return false;
        var why: Why = .{};
        const r = p.evaluate(a, wait, expression, true, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return false,
        };
        return json.Value.asBool(r.get("value")) == true;
    }

    /// Where the marks are, in a picture of the page that was taken when it was scrolled to `scroll`.
    pub fn marks(p: Page, a: Allocator, list: []const protocol.BrowserMark, scroll: [2]f64) Error![]const protocol.BrowserMarkRect {
        const wanted = protocol.stringify(a, list) catch return error.OutOfMemory;
        var why: Why = .{};
        const r = p.evaluate(a, marks_wait, try std.fmt.allocPrint(a, "gasho.rects({s})", .{wanted}), true, &why) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => json.Value.null,
        };
        const v = get(r, "value");
        const dx = (json.Value.asFloat(v.get("x")) orelse scroll[0]) - scroll[0];
        const dy = (json.Value.asFloat(v.get("y")) orelse scroll[1]) - scroll[1];
        const rects = json.Value.asArray(v.get("rects")) orelse &.{};
        const out = try a.alloc(protocol.BrowserMarkRect, list.len);
        for (list, out, 0..) |m, *o, i| {
            var where = rect(if (i < rects.len) get(rects[i], "rect") else .null);
            if (where) |*w| {
                w.x += dx;
                w.y += dy;
            }
            o.* = .{ .id = m.id, .rect = where };
        }
        return out;
    }
};

/// The member `key`, or null.
fn get(v: json.Value, key: []const u8) json.Value {
    return v.get(key) orelse .null;
}

/// The strings of an array of strings; null for anything else.
fn strings(a: Allocator, v: json.Value) Allocator.Error!?[]const []const u8 {
    const items = json.Value.asArray(v) orelse return null;
    const out = try a.alloc([]const u8, items.len);
    for (items, out) |i, *o| o.* = json.Value.asString(i) orelse return null;
    return out;
}

/// `char::is_whitespace` (White_Space).
fn isSpace(c: u21) bool {
    return switch (c) {
        0x9...0xd, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// The first `most` characters of a string; null when it is blank (or no string).
fn text(v: json.Value, most: usize) ?[]const u8 {
    const s = json.Value.asString(v) orelse return null;
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    var n: usize = 0;
    var blank = true;
    while (n < most) : (n += 1) {
        const c = it.nextCodepoint() orelse break;
        if (!isSpace(c)) blank = false;
    }
    return if (blank) null else s[0..it.i];
}

pub fn rect(v: json.Value) ?protocol.BrowserRect {
    return .{
        .height = json.Value.asFloat(v.get("height")) orelse return null,
        .width = json.Value.asFloat(v.get("width")) orelse return null,
        .x = json.Value.asFloat(v.get("x")) orelse return null,
        .y = json.Value.asFloat(v.get("y")) orelse return null,
    };
}
