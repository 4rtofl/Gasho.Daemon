// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of browser/tests.rs, chromium/tests.rs and process/tests.rs. The Chromium is the test (fake.zig): what
//! gasho-daemon asks of it and tells the apps is checked, not what a Chromium or page.js does with it.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const log = @import("../../base/log.zig");
const Why = @import("../../base/why.zig").Why;
const hub = @import("../../core/hub.zig");
const protocol = @import("../../proto/protocol.zig");
const address = @import("address.zig");
const chromium = @import("chromium.zig");
const process = @import("process.zig");
const browser = @import("browser.zig");
const run_zig = @import("run.zig");
const Mailbox = @import("mailbox.zig").Mailbox;
const fake_zig = @import("fake.zig");

const Browsers = browser.Browsers;
const Fake = fake_zig.Fake;
const Conn = fake_zig.Conn;

const testing = std.testing;
const io = testing.io;
const gpa = testing.allocator;

test {
    _ = address;
    _ = chromium;
    _ = process;
    _ = browser;
    _ = run_zig;
    _ = @import("cdp.zig");
    _ = @import("input.zig");
    _ = @import("ports.zig");
    _ = @import("tab.zig");
    _ = @import("view.zig");
    _ = @import("daemon_tests.zig");
}

/// How long what is waited for may take, and how long nothing must come.
const wait_ms = 10_000;
const quiet: Io.Duration = .fromMilliseconds(400);

fn sleep(ms: i64) !void {
    try io.sleep(.fromMilliseconds(ms), .awake);
}

fn str(v: json.Value, key: []const u8) []const u8 {
    return json.Value.asString(v.get(key)) orelse "";
}

fn int(v: json.Value, key: []const u8) i64 {
    return json.Value.asInt(v.get(key)) orelse -1;
}

fn get(v: json.Value, key: []const u8) json.Value {
    return v.get(key) orelse .null;
}

fn items(v: json.Value, key: []const u8) []const json.Value {
    return json.Value.asArray(v.get(key)) orelse &.{};
}

/// The tab that a browser.state shows.
fn shown(state: json.Value) json.Value {
    const tab = str(state, "tab");
    for (items(state, "tabs")) |t| if (std.mem.eql(u8, str(t, "id"), tab)) return t;
    return .null;
}

const Want = struct {
    status: ?[]const u8 = null,
    title: ?[]const u8 = null,
    url: ?[]const u8 = null,
    tabs: ?usize = null,
    error_has: ?[]const u8 = null,
    page_error: ?[]const u8 = null,
    has_tab: ?bool = null,
    can_back: ?bool = null,
    can_forward: ?bool = null,

    fn takes(w: Want, s: json.Value) bool {
        const t = shown(s);
        if (w.status) |x| if (!std.mem.eql(u8, str(s, "status"), x)) return false;
        if (w.title) |x| if (t == .null or !std.mem.eql(u8, str(t, "title"), x)) return false;
        if (w.url) |x| if (t == .null or !std.mem.eql(u8, str(t, "url"), x)) return false;
        if (w.tabs) |x| if (items(s, "tabs").len != x) return false;
        if (w.error_has) |x| if (std.mem.find(u8, str(s, "error"), x) == null) return false;
        if (w.page_error) |x| if (t == .null or !std.mem.eql(u8, str(get(t, "error"), "kind"), x)) return false;
        if (w.has_tab) |x| if ((s.get("tab") != null) != x) return false;
        if (w.can_back) |x| if ((t.get("canBack") != null) != x) return false;
        if (w.can_forward) |x| if ((t.get("canForward") != null) != x) return false;
        return true;
    }
};

/// The browsers, and an app that opens views on them. It acknowledges each picture unless told not to.
const Rig = struct {
    tmp: fs.TempDir,
    fake: *Fake,
    browsers: *Browsers,
    got: Mailbox([]u8) = .{},
    /// What was received and parsed lives as long as the rig.
    arena: std.heap.ArenaAllocator,
    acks: bool = true,
    states: std.array_hash_map.String(json.Value) = .empty,
    /// The pictures that came, of all views.
    frames: std.ArrayList(json.Value) = .empty,
    /// The program that is found; null: none but a downloaded one.
    program: ?[]const u8,
    download: ?chromium.Download = null,
    bars: bool = false,
    changed: std.atomic.Value(u32) = .init(0),

    fn init(r: *Rig) !void {
        const tmp = try fs.TempDir.init(io, gpa, "browser-");
        const f = try Fake.start(gpa, io);
        r.* = .{ .tmp = tmp, .fake = f, .browsers = undefined, .arena = .init(gpa), .program = f.program };
        r.browsers = try r.another();
    }

    /// Browsers on the rig's folder, as a gasho-daemon makes them.
    fn another(r: *Rig) !*Browsers {
        const a = r.arena.allocator();
        const dir = try r.tmp.join(a, "browser");
        const env = [_]util.EnvVar{ .{ "PATH", "/usr/bin:/bin" }, .{ "LANG", "en_US.UTF-8" } };
        return Browsers.createWith(gpa, io, dir, &env, .{
            .ctx = r,
            .find = find,
            .download = r.download,
            .barred = barred,
        }, .{ .ctx = r, .send = send, .pending = pending, .changed = changedHook });
    }

    /// Again, with another source.
    fn over(r: *Rig, program: ?[]const u8, download: ?chromium.Download) !void {
        r.browsers.destroy();
        r.program = program;
        r.download = download;
        r.browsers = try r.another();
    }

    fn deinit(r: *Rig) void {
        r.browsers.destroy();
        r.fake.stop();
        while (r.got.tryGet(io)) |m| gpa.free(m);
        r.got.deinit(gpa);
        r.states.deinit(gpa);
        r.frames.deinit(gpa);
        r.arena.deinit();
        r.tmp.deinit();
    }

    fn find(ctx: ?*anyopaque, a: Allocator, i: Io, dir: []const u8) Allocator.Error!?[]const u8 {
        const r: *Rig = @ptrCast(@alignCast(ctx.?));
        if (r.program) |p| return try a.dupe(u8, p);
        return chromium.downloaded(a, i, dir, r.download orelse return null);
    }

    fn barred(ctx: ?*anyopaque) bool {
        const r: *Rig = @ptrCast(@alignCast(ctx.?));
        return r.bars;
    }

    fn send(ctx: *anyopaque, m: protocol.DaemonToHub) void {
        const r: *Rig = @ptrCast(@alignCast(ctx));
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        const text = protocol.stringify(arena.allocator(), m) catch return;
        const own = gpa.dupe(u8, text) catch return;
        if (!r.got.put(io, gpa, own)) gpa.free(own);
    }

    fn pending(_: *anyopaque) usize {
        return 0;
    }

    fn changedHook(ctx: *anyopaque) void {
        const r: *Rig = @ptrCast(@alignCast(ctx));
        _ = r.changed.fetchAdd(1, .seq_cst);
    }

    /// A message of the Gasho server's.
    fn message(r: *Rig, text: []const u8) !void {
        const in = try gpa.create(hub.Incoming);
        in.* = .{ .arena = .init(gpa), .msg = undefined };
        errdefer in.deinit();
        const a = in.arena.allocator();
        in.msg = try protocol.parse(protocol.HubToDaemon, a, try a.dupe(u8, text));
        r.browsers.onMessage(in);
    }

    /// A message `browser.<kind>` of the view; `more` is its other fields ("" for none).
    fn ask(r: *Rig, view: []const u8, kind: []const u8, comptime more: []const u8, args: anytype) !void {
        const a = r.arena.allocator();
        const rest = try std.fmt.allocPrint(a, more, args);
        try r.message(try std.fmt.allocPrint(a, "{{\"type\":\"browser.{s}\",\"view\":\"{s}\"{s}{s}}}", .{ kind, view, if (rest.len > 0) "," else "", rest }));
    }

    fn tab(r: *Rig, view: []const u8) []const u8 {
        return str(r.states.get(view) orelse .null, "tab");
    }

    fn input(r: *Rig, view: []const u8, comptime text: []const u8, args: anytype) !void {
        const a = r.arena.allocator();
        try r.ask(view, "input", "\"tab\":\"{s}\",\"input\":{s}", .{ r.tab(view), try std.fmt.allocPrint(a, text, args) });
    }

    fn click(r: *Rig, x: i32, y: i32) !void {
        for ([_][]const u8{ "down", "up" }) |action| {
            try r.input("v", "{{\"type\":\"mouse\",\"action\":\"{s}\",\"x\":{d},\"y\":{d},\"button\":\"left\"}}", .{ action, x, y });
        }
    }

    fn key(r: *Rig, k: []const u8, code: []const u8, held: []const u8) !void {
        for ([_][]const u8{ "down", "up" }) |action| {
            try r.input("v", "{{\"type\":\"key\",\"action\":\"{s}\",\"key\":\"{s}\",\"code\":\"{s}\",\"modifiers\":[{s}]}}", .{ action, k, code, held });
        }
    }

    fn note(r: *Rig, text: []u8) !json.Value {
        const a = r.arena.allocator();
        const own = a.dupe(u8, text) catch |e| {
            gpa.free(text);
            return e;
        };
        gpa.free(text);
        const m = try json.parse(a, own);
        const kind = str(m, "type");
        if (std.mem.eql(u8, kind, "browser.frame")) {
            try r.frames.append(gpa, m);
            if (r.acks) try r.ask(str(m, "view"), "frame.ack", "\"seq\":{d}", .{int(m, "seq")});
        } else if (std.mem.eql(u8, kind, "browser.state")) {
            try r.states.put(gpa, str(m, "view"), m);
        }
        return m;
    }

    /// The next message; null when none comes in `within`.
    fn next(r: *Rig, within: Io.Duration) !?json.Value {
        const text = try r.got.get(io, Io.Clock.awake.now(io).addDuration(within)) orelse return null;
        return try r.note(text);
    }

    /// The next message of the type `kind` (of the view, unless "").
    fn until(r: *Rig, kind: []const u8, view: []const u8) !json.Value {
        while (try r.next(.fromMilliseconds(wait_ms))) |m| {
            if (std.mem.eql(u8, str(m, "type"), kind) and (view.len == 0 or std.mem.eql(u8, str(m, "view"), view))) return m;
        }
        std.debug.print("never came: {s} of {s}\n", .{ kind, view });
        return error.TestExpectedEqual;
    }

    /// Waits for a state of the view that `want` takes; the last one counts.
    fn state(r: *Rig, view: []const u8, want: Want) !json.Value {
        if (r.states.get(view)) |s| if (want.takes(s)) return s;
        while (try r.next(.fromMilliseconds(wait_ms))) |_| {
            if (r.states.get(view)) |s| if (want.takes(s)) return s;
        }
        const a = r.arena.allocator();
        std.debug.print("never came: {s}; the state: {s}\n", .{
            try json.stringifyAlloc(a, try json.from(a, .{ .title = want.title, .status = want.status, .url = want.url })),
            try json.stringifyAlloc(a, r.states.get(view) orelse .null),
        });
        return error.TestExpectedEqual;
    }

    /// Takes what comes until nothing has for a while; how many pictures came.
    fn settle(r: *Rig) !usize {
        const before = r.frames.items.len;
        while (try r.next(quiet)) |_| {}
        return r.frames.items.len - before;
    }

    fn picture(r: *Rig, view: []const u8) !json.Value {
        return r.until("browser.frame", view);
    }

    fn open(r: *Rig, view: []const u8, session: []const u8, url: ?[]const u8) !void {
        const o = try r.browsers.begin(view);
        r.browsers.openBegun(o, session, .{ 800, 600, 1.0 }, url);
        const answer = try r.until("browser.opened", view);
        try testing.expectEqualStrings("", str(answer, "error"));
    }

    /// Opens the view `v` of the session `s` at `url`, and waits until the page has come.
    fn page(r: *Rig, url: []const u8, title: []const u8) !void {
        try r.open("v", "s", url);
        _ = try r.state("v", .{ .status = "ready", .title = title });
        _ = try r.settle();
    }

    fn folder(r: *Rig, session: []const u8) []const u8 {
        return r.browsers.sessions.get(session).?.folder;
    }

    fn group(r: *Rig, session: []const u8) i32 {
        const k = r.browsers.sessions.get(session).?.key.?;
        return r.browsers.slots.get(k).?.group.?;
    }

    /// Waits until the process group of the session is told.
    fn running(r: *Rig, session: []const u8) !i32 {
        for (0..2000) |_| {
            const k = r.browsers.sessions.get(session).?.key.?;
            if (r.browsers.slots.get(k).?.group) |g| return g;
            try sleep(5);
        }
        return error.TestExpectedEqual;
    }
};

fn runs(group: i32) bool {
    return @import("../../base/proc.zig").groupAlive(group);
}

extern "c" fn getpgid(pid: std.c.pid_t) std.c.pid_t;

// ---- browser/tests.rs ------------------------------------------------------------------------------------------------

test "a page is shown and changes as it is clicked and typed in" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/form", "form");
    const t = shown(r.states.get("v").?);
    try testing.expectEqualStrings("http://localhost/form", str(t, "url"));
    try r.ask("v", "show", "\"shown\":true", .{});
    const before = try r.picture("v");
    _ = try r.settle();
    // What changes is shown, numbered on.
    r.fake.conn().frame(1);
    const after = try r.picture("v");
    try testing.expect(int(after, "seq") > int(before, "seq"));
    try testing.expect(!std.mem.eql(u8, str(after, "data"), str(before, "data")));

    try r.click(50, 20);
    try r.key("a", "KeyA", "");
    try r.input("v", "{{\"type\":\"compose\",\"text\":\"にほ\",\"selectionStart\":2,\"selectionEnd\":2}}", .{});
    try r.input("v", "{{\"type\":\"text\",\"text\":\"日本\"}}", .{});
    try r.input("v", "{{\"type\":\"compose\",\"text\":\"\",\"selectionStart\":0,\"selectionEnd\":0}}", .{});
    try r.key("Backspace", "Backspace", "");
    try r.fake.wait(2, &.{ "Input.dispatchKeyEvent", "\"key\":\"Backspace\"" });
    // Everything reaches the page in the order it was sent.
    var order: std.ArrayList(u8) = .empty;
    defer order.deinit(gpa);
    for (r.fake.asked.items) |x| {
        inline for (.{ "mousePressed", "mouseReleased", "\"key\":\"a\"", "imeSetComposition", "insertText", "\"key\":\"Backspace\"" }, "PRaCTB") |part, c| {
            if (std.mem.find(u8, x.text, part) != null) try order.append(gpa, c);
        }
    }
    try testing.expectEqualStrings("PRaaCTCBB", order.items);
    for (log.captured.items) |said| {
        try testing.expect(std.mem.find(u8, said, "日本") == null and std.mem.find(u8, said, "http://localhost/form") == null);
    }
}

test "nothing is sent while nobody watches nor while nothing changes" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/moving", "moving");
    const c = r.fake.conn();
    for (0..5) |_| {
        c.frame(1);
        _ = try r.picture("v");
    }
    try r.ask("v", "show", "\"shown\":false", .{});
    // Those on their way.
    _ = try r.settle();
    try r.fake.wait(1, &.{"Page.stopScreencast"});
    c.frame(1);
    try testing.expectEqual(@as(usize, 0), try r.settle());
    try r.ask("v", "navigate", "\"tab\":\"{s}\",\"url\":\"http://localhost/still\"", .{r.tab("v")});
    _ = try r.state("v", .{ .title = "still" });
    try testing.expectEqual(@as(usize, 0), try r.settle());
    // Shown again: one picture, though the page did not change, and then nothing.
    try r.ask("v", "show", "\"shown\":true", .{});
    _ = try r.picture("v");
    _ = try r.settle();
    try testing.expectEqual(@as(usize, 0), try r.settle());
    try r.ask("v", "show", "\"shown\":true", .{});
    _ = try r.picture("v");
    try testing.expectEqual(@as(usize, 0), try r.settle());
    // Closed: nothing more, not even the state.
    try r.ask("v", "close", "", .{});
    try sleep(300);
    while (try r.next(.fromMilliseconds(1))) |_| {}
    c.arrive(1, "http://localhost/other", true);
    try testing.expectEqual(@as(?json.Value, null), try r.next(quiet));
}

test "late acknowledgements thin the pictures and the last one arrives" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.acks = false;
    try r.open("v", "s", "http://localhost/moving");
    _ = try r.state("v", .{ .title = "moving" });
    // The page changes many times; three pictures are sent.
    for (0..30) |_| r.fake.conn().frame(1);
    try r.fake.wait(30, &.{"Page.screencastFrameAck"});
    _ = try r.settle();
    try testing.expectEqual(@as(usize, 3), r.frames.items.len);
    for (r.frames.items, 1..) |f, n| try testing.expectEqual(@as(i64, @intCast(n)), int(f, "seq"));
    // Acknowledged at last: the page as it is now comes, once.
    try r.ask("v", "frame.ack", "\"seq\":3", .{});
    const last = try r.picture("v");
    try testing.expectEqual(@as(usize, 0), try r.settle());
    try testing.expect(!std.mem.eql(u8, str(last, "data"), str(r.frames.items[2], "data")));
    try r.ask("v", "show", "\"shown\":true", .{});
    const again = try r.picture("v");
    try testing.expectEqual(@as(usize, 0), try r.settle());
    try testing.expectEqualStrings(str(last, "data"), str(again, "data"));
}

test "the picture has the size and the fineness asked for" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/form", "form");
    for ([_]struct { i64, i64, f64, i64, i64 }{
        .{ 801, 600, 1.0, 801, 600 },
        .{ 500, 700, 2.0, 1000, 1400 },
        .{ 500, 700, 1.0, 500, 700 },
        .{ 390, 844, 2.0, 780, 1688 },
        // No finer than twice.
        .{ 400, 300, 3.0, 800, 600 },
    }) |x| {
        try r.ask("v", "resize", "\"width\":{d},\"height\":{d},\"scale\":{d}", .{ x[0], x[1], x[2] });
        while (true) {
            const p = try r.picture("v");
            if (int(p, "width") == x[3] and int(p, "height") == x[4] and
                json.Value.asFloat(p.get("cssWidth")).? == @as(f64, @floatFromInt(x[0])) and
                json.Value.asFloat(p.get("cssHeight")).? == @as(f64, @floatFromInt(x[1]))) break;
        }
    }
    // Two views of one tab: the one that looked last has its size, and both get that picture.
    const tab = r.tab("v");
    const o = try r.browsers.begin("w");
    r.browsers.openBegun(o, "s", .{ 640, 480, 1.0 }, null);
    var seen = [2]bool{ false, false };
    while (!seen[0] or !seen[1]) {
        const p = try r.until("browser.frame", "");
        if (json.Value.asFloat(p.get("cssWidth")).? != 640) continue;
        seen[if (std.mem.eql(u8, str(p, "view"), "v")) 0 else 1] = true;
    }
    try testing.expectEqualStrings(tab, r.tab("w"));
}

/// The element that page.js and the accessibility tree tell of.
fn element(c: *Conn, id: i64, _: u32, method: []const u8, params: json.Value) bool {
    if (std.mem.eql(u8, method, "Runtime.evaluate") and std.mem.startsWith(u8, str(params, "expression"), "gasho.at(")) {
        c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"objectId\":\"o\"}}}}}}", .{id});
    } else if (std.mem.eql(u8, method, "Runtime.callFunctionOn")) {
        c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"value\":{{\"label\":\"button.at\",\"name\":\"Go on\",\"named\":true,\"selector\":[\"iframe\",\".at\"],\"rect\":{{\"x\":10,\"y\":10,\"width\":200,\"height\":40}}}}}}}}}}", .{id});
    } else if (std.mem.eql(u8, method, "Accessibility.getPartialAXTree")) {
        c.print("{{\"id\":{d},\"result\":{{\"nodes\":[{{\"name\":{{\"value\":\"Go on!\"}},\"role\":{{\"value\":\"button\"}}}}]}}}}", .{id});
    } else return false;
    return true;
}

test "the element at a place is told by its name and its rectangle" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = element;
    try r.page("http://localhost/form", "form");
    try r.ask("v", "element.get", "\"requestId\":\"e\",\"tab\":\"{s}\",\"x\":50,\"y\":20.5", .{r.tab("v")});
    const m = try r.until("browser.element", "v");
    const e = get(m, "element");
    try testing.expectEqualStrings("button.at", str(e, "label"));
    try testing.expectEqualStrings("Go on!", str(e, "name"));
    try testing.expectEqualStrings("button", str(e, "role"));
    try testing.expectEqual(@as(usize, 2), items(e, "selector").len);
    try testing.expectEqualStrings("http://localhost/form", str(e, "url"));
    try testing.expectEqualStrings("e", str(m, "requestId"));
    try r.fake.wait(1, &.{"gasho.at(50, 20.5)"});
    try r.fake.wait(1, &.{ "Runtime.releaseObject", "\"o\"" });
    // It was only looked at.
    try testing.expectEqualStrings("form", str(shown(r.states.get("v").?), "title"));
    // A tab that is not there.
    try r.ask("v", "element.get", "\"requestId\":\"f\",\"tab\":\"none\",\"x\":1,\"y\":1", .{});
    const none = try r.until("browser.element", "v");
    try testing.expectEqualStrings("そのタブは、もうありません。", str(none, "error"));
}

test "addresses that are not of the web do not open however they are asked for" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/links", "links");
    const tab = r.tab("v");
    // Directly.
    for ([_][]const u8{ "file:///etc/hosts", "chrome://version/", "about:blank", "data:text/html,x" }) |url| {
        try r.ask("v", "navigate", "\"tab\":\"{s}\",\"url\":\"{s}\"", .{ tab, url });
        const m = try r.until("browser.refused", "v");
        try testing.expectEqualStrings("browser.navigate", str(m, "message"));
        try testing.expectEqualStrings(address.only_web, str(m, "error"));
    }
    const o = try r.browsers.begin("x");
    r.browsers.openBegun(o, "s", .{ 800, 600, 1.0 }, "file:///etc/hosts");
    const refused = try r.until("browser.opened", "x");
    try testing.expectEqualStrings("invalid", str(refused, "reason"));
    try testing.expectEqualStrings(address.only_web, str(refused, "error"));
    const c = r.fake.conn();
    // What Chromium asks for of these is failed.
    try r.fake.wait(1, &.{ "Fetch.enable", "file:*", "chrome-untrusted:*", "devtools:*", "ftp:*" });
    c.event(1, "Fetch.requestPaused", "{\"requestId\":\"R\"}");
    try r.fake.wait(1, &.{ "Fetch.failRequest", "\"R\"", "BlockedByClient" });
    // By redirects.
    for ([_][]const u8{ "http://localhost/to-file", "http://localhost/to-chrome" }) |url| {
        c.event(1, "Network.loadingFailed", "{\"type\":\"Document\",\"requestId\":\"L\",\"errorText\":\"net::ERR_UNSAFE_REDIRECT\"}");
        var buf: [256]u8 = undefined;
        c.event(1, "Page.frameNavigated", try std.fmt.bufPrint(&buf, "{{\"frame\":{{\"id\":\"T1\",\"loaderId\":\"L\",\"url\":\"chrome-error://chromewebdata/\",\"unreachableUrl\":\"{s}\"}}}}", .{url}));
        _ = try r.state("v", .{ .url = url, .page_error = "blocked" });
    }
    // By a page that goes there itself.
    c.event(1, "Page.frameNavigated", "{\"frame\":{\"id\":\"T1\",\"loaderId\":\"B\",\"url\":\"blob:http://localhost/1\"}}");
    _ = try r.state("v", .{ .url = "", .page_error = "blocked" });
    try r.fake.wait(1, &.{ "Page.navigate\"", "about:blank", "S1" });
    // A frame within the page changes nothing of the tab.
    c.event(1, "Page.frameNavigated", "{\"frame\":{\"id\":\"F\",\"loaderId\":\"B\",\"url\":\"file:///etc/hosts\"}}");
    _ = try r.settle();
    try testing.expectEqualStrings("", str(shown(r.states.get("v").?), "url"));
}

// 6: in Rust, two tests with a real Chromium. Here: what keeps a mail program from being opened is in place.
test "a page that goes to a mail address opens no program" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/home", "home");
    const a = r.arena.allocator();
    const argv = r.fake.conn().argv;
    var lines = std.mem.splitScalar(u8, argv, '\n');
    var path: []const u8 = "";
    while (lines.next()) |l| path = l;
    const shim = try r.tmp.join(a, "browser/shim");
    try testing.expect(std.mem.startsWith(u8, path, try std.fmt.allocPrint(a, "{s}:", .{shim})));
    var failure: util.RunError = undefined;
    const out = try util.run(a, io, try std.fmt.allocPrint(a, "{s}/xdg-open", .{shim}), &.{"mailto:a@example.com"}, .{}, &failure);
    try testing.expectEqualStrings("", out);
}

test "a chromium that is missing or does not start is told with the reason" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.over(null, null);
    try r.open("v", "s", "http://localhost:9/");
    const s = try r.state("v", .{ .status = "missing" });
    try testing.expectEqualStrings("この working server 用の Chromium は配られていません。Chrome か Chromium を入れてください。", str(s, "error"));
    try testing.expectEqualStrings("http://localhost:9/", str(shown(s), "url"));
    try testing.expectEqual(@as(?protocol.SessionBrowser, null), r.browsers.info("s"));
    // The ports are told all the same.
    try r.ask("v", "ports.get", "\"requestId\":\"p\"", .{});
    const ports = try r.until("browser.ports", "v");
    try testing.expect(ports.get("error") == null and items(ports, "ports").len <= 100);

    const broken = try r.tmp.join(r.arena.allocator(), "broken");
    try util.writeProgram(io, broken, "#!/bin/sh\necho 'it is broken' >&2\nexit 1\n");
    r.program = broken;
    try r.ask("v", "close", "", .{});
    try r.open("v", "s", null);
    const failed = try r.state("v", .{ .status = "failed" });
    try testing.expectEqualStrings("Chromium を起動できませんでした：it is broken", str(failed, "error"));
}

/// Speaks as a busy Chromium does, for one tab: its first document takes a while to answer and the page's process ends
/// if it is told to go before that, and the history is refused twice after a page has come.
const busy =
    \\#!/usr/bin/perl
    \\use strict;
    \\open(my $in, "<&=3") or die;
    \\open(my $out, ">&=4") or die;
    \\my ($buf, $answered, $asked) = ("", 0, 0);
    \\sub tell_of { my $m = shift; $m .= "\0"; syswrite($out, $m); }
    \\sub event { tell_of(qq({"method":"$_[0]","sessionId":"S","params":$_[1]})); }
    \\while (1) {
    \\  while ($buf !~ /\0/) { sysread($in, $buf, 65536, length $buf) or exit; }
    \\  $buf =~ s/^([^\0]*)\0//;
    \\  my $m = $1;
    \\  my ($id) = $m =~ /"id":(\d+)/;
    \\  my ($method) = $m =~ /"method":"([^"]+)"/;
    \\  my $answer = "{}";
    \\  if ($method eq "Target.getTargets") {
    \\    $answer = '{"targetInfos":[]}';
    \\  } elsif ($method eq "Target.createTarget") {
    \\    tell_of('{"method":"Target.attachedToTarget","params":{"sessionId":"S","targetInfo":{"targetId":"T","type":"page"}}}');
    \\    $answer = '{"targetId":"T"}';
    \\  } elsif ($method eq "Runtime.evaluate" && !$answered) {
    \\    select(undef, undef, undef, 0.5);
    \\    my $bits = "";
    \\    vec($bits, fileno($in), 1) = 1;
    \\    sysread($in, $buf, 65536, length $buf) if select($bits, undef, undef, 0);
    \\    exit 1 if $buf =~ /"Page.navigate"/;
    \\    $answered = 1;
    \\  } elsif ($method eq "Page.navigate") {
    \\    exit 1 unless $answered;
    \\    my ($url) = $m =~ /"url":"([^"]+)"/;
    \\    event("Page.frameNavigated", qq({"frame":{"id":"T","loaderId":"L","url":"$url"}}));
    \\    event("Runtime.executionContextCreated", '{"context":{"id":7,"name":"gasho","auxData":{"frameId":"T"}}}');
    \\    event("Runtime.bindingCalled", '{"name":"gashoTell","executionContextId":7,"payload":"{\\"title\\":\\"' . substr($url, -1) . '\\"}"}');
    \\    $asked = 0;
    \\  } elsif ($method eq "Page.getNavigationHistory") {
    \\    if ($asked++ < 2) {
    \\      tell_of(qq({"id":$id,"error":{"code":-32000,"message":"Not attached to an active page"}}));
    \\      next;
    \\    }
    \\    $answer = '{"currentIndex":1,"entries":[{"id":1,"url":"http://localhost/"},{"id":2,"url":"http://localhost/b"}]}';
    \\  }
    \\  tell_of(qq({"id":$id,"result":$answer}));
    \\  exit if $method eq "Browser.close";
    \\}
    \\
;

test "a busy chromium is told to go once it answers and asked again for the history" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    const program = try r.tmp.join(r.arena.allocator(), "busy");
    try util.writeProgram(io, program, busy);
    r.program = program;
    try r.open("v", "s", "http://localhost/a");
    // Told to go elsewhere before it could go at all.
    _ = try r.state("v", .{ .has_tab = true });
    try r.ask("v", "navigate", "\"tab\":\"{s}\",\"url\":\"http://localhost/b\"", .{r.tab("v")});
    const s = try r.state("v", .{ .title = "b", .can_back = true });
    try testing.expectEqualStrings("ready", str(s, "status"));
    try testing.expectEqualStrings("http://localhost/b", str(shown(s), "url"));
}

test "a chromium that ends is told and opened again where it was" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    const url = "http://localhost/form";
    try r.page(url, "form");
    try testing.expectEqual(@as(i64, 1), r.browsers.info("s").?.tabs);
    const group = try r.running("s");
    r.fake.conn().end();
    const ended = try r.state("v", .{ .status = "failed" });
    try testing.expectEqualStrings("Chromium が途中で終わりました。開き直してください。", str(ended, "error"));
    try testing.expectEqualStrings(url, str(shown(ended), "url"));
    try r.ask("v", "close", "", .{});
    r.states.clearRetainingCapacity();
    try r.open("v", "s", null);
    const s = try r.state("v", .{ .status = "ready", .title = "form" });
    try testing.expectEqual(@as(usize, 1), items(s, "tabs").len);
    try testing.expectEqualStrings(url, str(shown(s), "url"));
    try r.ask("v", "show", "\"shown\":true", .{});
    _ = try r.picture("v");
    try testing.expect(try r.running("s") != group);
}

/// Deflate of stored blocks, which any reader of deflate takes.
fn stored(a: Allocator, body: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    var at: usize = 0;
    while (true) {
        const n: u16 = @intCast(@min(body.len - at, 0xffff));
        const last = at + n == body.len;
        var head: [5]u8 = undefined;
        head[0] = @intFromBool(last);
        std.mem.writeInt(u16, head[1..3], n, .little);
        std.mem.writeInt(u16, head[3..5], ~n, .little);
        try out.appendSlice(a, &head);
        try out.appendSlice(a, body[at..][0..n]);
        at += n;
        if (last) return out.items;
    }
}

const File = struct { name: []const u8, mode: u32, body: []const u8 };

/// A zip of `files`, every second one stored rather than deflated.
fn zipOf(a: Allocator, files: []const File) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    var list: std.ArrayList(u8) = .empty;
    const le16 = struct {
        fn f(al: Allocator, l: *std.ArrayList(u8), v: u16) !void {
            var b: [2]u8 = undefined;
            std.mem.writeInt(u16, &b, v, .little);
            try l.appendSlice(al, &b);
        }
    }.f;
    const le32 = struct {
        fn f(al: Allocator, l: *std.ArrayList(u8), v: u32) !void {
            var b: [4]u8 = undefined;
            std.mem.writeInt(u32, &b, v, .little);
            try l.appendSlice(al, &b);
        }
    }.f;
    for (files, 0..) |f, n| {
        const is_stored = n % 2 == 1;
        const packed_body = if (is_stored) f.body else try stored(a, f.body);
        const local: u32 = @intCast(out.items.len);
        // Version, flags, method, time, date, CRC (not read), sizes and the name's length, the same in both heads.
        var both: std.ArrayList(u8) = .empty;
        for ([_]u16{ 20, 0, if (is_stored) 0 else 8, 0, 0 }) |v| try le16(a, &both, v);
        for ([_]usize{ 0, packed_body.len, f.body.len }) |v| try le32(a, &both, @intCast(v));
        try le16(a, &both, @intCast(f.name.len));
        try le16(a, &both, 0);
        try out.appendSlice(a, "PK\x03\x04");
        try out.appendSlice(a, both.items);
        try out.appendSlice(a, f.name);
        try out.appendSlice(a, packed_body);
        try list.appendSlice(a, "PK\x01\x02\x14\x03");
        try list.appendSlice(a, both.items);
        // The comment's length, the disk and the inner attributes.
        try list.appendSlice(a, &@as([6]u8, @splat(0)));
        try le32(a, &list, f.mode << 16);
        try le32(a, &list, local);
        try list.appendSlice(a, f.name);
    }
    const start: u32 = @intCast(out.items.len);
    try out.appendSlice(a, list.items);
    try out.appendSlice(a, "PK\x05\x06\x00\x00\x00\x00");
    for (0..2) |_| try le16(a, &out, @intCast(files.len));
    try le32(a, &out, @intCast(list.items.len));
    try le32(a, &out, start);
    try out.appendSlice(a, "\x00\x00");
    return out.items;
}

/// Serves one body at every path, and counts the requests.
const Server = struct {
    listener: Io.net.Server,
    group: Io.Group = .init,
    body: []const u8,
    asked: std.atomic.Value(u32) = .init(0),

    fn start(s: *Server, body: []const u8) !void {
        var at = try Io.net.IpAddress.parse("127.0.0.1", 0);
        s.* = .{ .listener = try at.listen(io, .{}), .body = body };
        try s.group.concurrent(io, accept, .{s});
    }

    fn stop(s: *Server) void {
        s.group.cancel(io);
        s.listener.deinit(io);
    }

    fn accept(s: *Server) Io.Cancelable!void {
        while (true) {
            const stream = s.listener.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            s.group.concurrent(io, serve, .{ s, stream }) catch stream.close(io);
        }
    }

    fn serve(s: *Server, stream: Io.net.Stream) Io.Cancelable!void {
        defer stream.close(io);
        var in_buffer: [8192]u8 = undefined;
        var out_buffer: [1024]u8 = undefined;
        var in = stream.reader(io, &in_buffer);
        var out = stream.writer(io, &out_buffer);
        var server: std.http.Server = .init(&in.interface, &out.interface);
        var req = server.receiveHead() catch return;
        _ = s.asked.fetchAdd(1, .seq_cst);
        req.respond(s.body, .{ .keep_alive = false }) catch return;
    }

    fn download(s: *Server, a: Allocator) !chromium.Download {
        var digest: [32]u8 = undefined;
        std.crypto.hash.sha2.Sha256.hash(s.body, &digest, .{});
        return .{
            .url = try std.fmt.allocPrint(a, "http://127.0.0.1:{d}/c.zip", .{s.listener.socket.address.getPort()}),
            .asset = .{ .file = "c.zip", .sha256 = try a.dupe(u8, &std.fmt.bytesToHex(digest, .lower)), .size = s.body.len },
            .version = "9.9",
        };
    }
};

const ran = "#!/bin/sh\necho 'it ran' >&2\nexit 1\n";

test "a chromium is downloaded when asked and not used unless its hash matches" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var server: Server = undefined;
    try server.start(try zipOf(a, &.{.{ .name = "shell/chrome-headless-shell", .mode = 0o100_755, .body = ran }}));
    defer server.stop();
    const good = try server.download(a);
    var other = good;
    other.asset.sha256 = &@as([64]u8, @splat('0'));
    for ([_]struct { chromium.Download, []const u8, []const u8 }{ .{ other, "missing", "SHA-256" }, .{ good, "failed", "it ran" } }) |case| {
        var r: Rig = undefined;
        try r.init();
        defer r.deinit();
        try r.over(null, case[0]);
        try r.open("v", "s", null);
        // Nothing is downloaded unasked.
        const s = try r.state("v", .{ .status = "missing" });
        try testing.expect(s.get("error") == null);
        try testing.expect(!fs.exists(io, try r.tmp.join(a, "browser/chromium")));
        try r.ask("v", "install", "", .{});
        _ = try r.state("v", .{ .status = "installing" });
        _ = try r.state("v", .{ .status = case[1], .error_has = case[2] });
    }
}

test "nothing is downloaded where it could not have its sandbox" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    const a = r.arena.allocator();
    var server: Server = undefined;
    try server.start(try zipOf(a, &.{.{ .name = "shell/chrome-headless-shell", .mode = 0o100_755, .body = ran }}));
    defer server.stop();
    const download = try server.download(a);
    r.bars = true;
    try r.over(null, download);
    try r.open("v", "s", null);
    _ = try r.state("v", .{ .status = "failed", .error_has = "パッケージで入れて" });
    try r.ask("v", "install", "", .{});
    _ = try r.settle();
    try testing.expectEqualStrings("failed", str(r.states.get("v").?, "status"));
    try testing.expectEqual(@as(u32, 0), server.asked.load(.seq_cst));
    // One that is there already is tried all the same.
    var why: Why = .{};
    var nothing: u8 = 0;
    _ = try chromium.fetch(a, io, try r.tmp.join(a, "browser/chromium"), download, .{}, .{ .ctx = &nothing, .f = silent }, &why);
    try r.ask("v", "close", "", .{});
    r.states.clearRetainingCapacity();
    try r.open("v", "s", null);
    _ = try r.state("v", .{ .status = "failed", .error_has = "it ran" });
}

fn silent(_: *anyopaque, _: u64) void {}

test "a session that is over takes its chromium and its data with it" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/form", "form");
    const a = r.arena.allocator();
    const group = try r.running("s");
    const folder = try a.dupe(u8, r.folder("s"));
    const data = try std.fmt.allocPrint(a, "{s}/data", .{folder});
    try testing.expect(runs(group) and fs.exists(io, data));
    r.browsers.rekey("s", "t");
    var ids = try r.browsers.sessionIds(a);
    try testing.expectEqual(@as(usize, 1), ids.len);
    try testing.expectEqualStrings("t", ids[0]);
    r.browsers.remove("t");
    try testing.expect(!runs(group) and !fs.exists(io, folder));
    const closed = try r.until("browser.closed", "v");
    try testing.expectEqualStrings("セッションが終わりました。", str(closed, "error"));

    // gasho-daemon ends: the Chromium does, and the data stays for the next, which knows whose it is.
    try r.open("w", "u", "http://localhost/form");
    _ = try r.state("w", .{ .status = "ready" });
    const second = try r.running("u");
    const kept = try a.dupe(u8, r.folder("u"));
    r.browsers.stopAll();
    try testing.expect(!runs(second) and fs.exists(io, try std.fmt.allocPrint(a, "{s}/data", .{kept})));
    const cut_off = try r.tmp.join(a, "browser/profiles/cut-off");
    try Io.Dir.cwd().createDir(io, cut_off, .default_dir);
    r.program = null;
    const next = try r.another();
    defer next.destroy();
    ids = try next.sessionIds(a);
    try testing.expectEqual(@as(usize, 1), ids.len);
    try testing.expectEqualStrings("u", ids[0]);
    try testing.expect(!fs.exists(io, cut_off));
    next.remove("u");
    try testing.expect(!fs.exists(io, kept));
}

const Rekey = struct {
    dir: []const u8,

    fn nothing(_: *anyopaque, _: protocol.DaemonToHub) void {}
    fn pending(_: *anyopaque) usize {
        return 0;
    }
    fn changed(_: *anyopaque) void {}

    fn browsers(k: *Rekey, a: Allocator) !*Browsers {
        return Browsers.createWith(a, io, k.dir, &.{}, .{ .download = null }, .{ .ctx = k, .send = nothing, .pending = pending, .changed = changed });
    }

    fn rekey(k: *Rekey) anyerror!void {
        const b = try k.browsers(std.heap.page_allocator);
        b.rekey("before", "after");
    }
};

// 9: cut short, the folder would be nobody's, and the logins in it lost
test "whose a folder is stays told when the new id cannot be written" {
    var tmp = try fs.TempDir.init(io, gpa, "rekey-");
    defer tmp.deinit();
    const folder = try std.fmt.allocPrint(gpa, "{s}/profiles/x", .{tmp.path});
    defer gpa.free(folder);
    try Io.Dir.cwd().createDirPath(io, folder);
    const file = try std.fmt.allocPrint(gpa, "{s}/session", .{folder});
    defer gpa.free(file);
    try fs.write(io, file, "before", .{});
    var k: Rekey = .{ .dir = tmp.path };
    const expect = struct {
        fn one(key: *Rekey, want: []const u8) !void {
            var arena: std.heap.ArenaAllocator = .init(gpa);
            defer arena.deinit();
            const b = try key.browsers(gpa);
            defer b.destroy();
            const ids = try b.sessionIds(arena.allocator());
            try testing.expectEqual(@as(usize, 1), ids.len);
            try testing.expectEqualStrings(want, ids[0]);
        }
    }.one;
    for ([_]bool{ false, true }) |cut_short| {
        const term = try util.inChildWithLittleRoom(0, cut_short, &k, Rekey.rekey);
        try testing.expectEqual(!cut_short, term.success());
        try expect(&k, "before");
        if (!cut_short) {
            var d = try Io.Dir.cwd().openDir(io, folder, .{ .iterate = true });
            defer d.close(io);
            var it = d.iterate();
            var n: usize = 0;
            while (try it.next(io)) |_| n += 1;
            try testing.expectEqual(@as(usize, 1), n);
        }
    }
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const b = try k.browsers(gpa);
    defer b.destroy();
    b.rekey("before", "after");
    try expect(&k, "after");
}

test "a page that asks in a window of its own goes on" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/asks", "asks");
    const c = r.fake.conn();
    for ([_][]const u8{ "alert first", "confirm sure?", "prompt name?", "beforeunload " }) |d| {
        var it = std.mem.splitScalar(u8, d, ' ');
        var buf: [128]u8 = undefined;
        const kind = it.next().?;
        c.event(1, "Page.javascriptDialogOpening", try std.fmt.bufPrint(&buf, "{{\"type\":\"{s}\",\"message\":\"{s}\"}}", .{ kind, it.rest() }));
    }
    try r.fake.wait(4, &.{"Page.handleJavaScriptDialog"});
    try testing.expectEqual(@as(usize, 2), r.fake.count_of(&.{ "Page.handleJavaScriptDialog", "\"accept\":true" }));
    try testing.expectEqual(@as(usize, 2), r.fake.count_of(&.{ "Page.handleJavaScriptDialog", "\"accept\":false" }));
    // Choosing a file opens no window.
    try r.fake.wait(1, &.{ "Page.setInterceptFileChooserDialog", "\"enabled\":true" });
    try r.ask("v", "console.get", "\"requestId\":\"c\",\"tab\":\"{s}\"", .{r.tab("v")});
    const m = try r.until("browser.console", "v");
    const entries = items(m, "entries");
    try testing.expectEqual(@as(usize, 3), entries.len);
    for (entries, [_][]const u8{ "first", "sure?", "name?" }) |e, text| {
        try testing.expectEqualStrings("info", str(e, "level"));
        try testing.expectEqualStrings(text, str(e, "text"));
    }
}

test "a chromium listens on no port" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/form", "form");
    const a = r.arena.allocator();
    const argv = r.fake.conn().argv;
    try testing.expect(std.mem.find(u8, argv, "--remote-debugging-pipe") != null);
    try testing.expect(std.mem.find(u8, argv, "--remote-debugging-port") == null);
    try testing.expect(std.mem.find(u8, argv, try std.fmt.allocPrint(a, "--user-data-dir={s}/data\nabout:blank\n", .{r.folder("s")})) != null);
    try testing.expect(std.mem.startsWith(u8, argv, "--headless=new\n"));
    const group = try r.running("s");
    var why: Why = .{};
    for (try @import("ports.zig").found(a, io, &why)) |p| {
        if (p.process) |x| try testing.expect(getpgid(x.pid) != group);
    }
}

test "clearing the data forgets the login of this session alone" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/home", "home");
    try r.open("w", "t", "http://localhost/other");
    _ = try r.state("w", .{ .title = "other" });
    _ = try r.settle();
    const a = r.arena.allocator();
    const mine = try std.fmt.allocPrint(a, "{s}/data/cookie", .{r.folder("s")});
    const theirs = try std.fmt.allocPrint(a, "{s}/data/cookie", .{r.folder("t")});
    try fs.write(io, mine, "who=me", .{});
    try fs.write(io, theirs, "who=me", .{});
    const started = r.fake.started();
    try r.ask("v", "data.clear", "\"requestId\":\"d\"", .{});
    const cleared = try r.until("browser.data.cleared", "v");
    try testing.expect(cleared.get("error") == null);
    try testing.expect(!fs.exists(io, mine) and fs.exists(io, theirs));
    // The page is read again by itself.
    r.states.clearRetainingCapacity();
    const s = try r.state("v", .{ .status = "ready", .title = "home" });
    try testing.expectEqual(@as(usize, 1), items(s, "tabs").len);
    try testing.expectEqualStrings("http://localhost/home", str(shown(s), "url"));
    try testing.expectEqual(started + 1, r.fake.started());
}

/// The first Chromium never answers where the marks are; those after do.
fn slowMarks(c: *Conn, id: i64, _: u32, method: []const u8, params: json.Value) bool {
    const expression = str(params, "expression");
    if (!std.mem.eql(u8, method, "Runtime.evaluate") or !std.mem.startsWith(u8, expression, "gasho.rects(")) return false;
    if (c.fake.count.fetchAdd(1, .seq_cst) == 0) return true;
    c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"value\":{{\"x\":0,\"y\":120,\"rects\":[{{\"rect\":{{\"x\":20,\"y\":180,\"width\":100,\"height\":40}}}},{{\"rect\":null}}]}}}}}}}}", .{id});
    return true;
}

test "the pictures go on when the data is cleared while marks are measured" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = slowMarks;
    try r.page("http://localhost/form", "form");
    try r.ask("v", "marks.set", "\"tab\":\"{s}\",\"marks\":[{{\"id\":\"a\",\"selector\":[\".go\"],\"url\":\"http://localhost/form\"}}]", .{r.tab("v")});
    try r.fake.wait(1, &.{"gasho.rects("});
    try r.ask("v", "data.clear", "\"requestId\":\"d\"", .{});
    const cleared = try r.until("browser.data.cleared", "v");
    try testing.expect(cleared.get("error") == null);
    while (true) {
        const p = try r.picture("v");
        const marks = items(p, "marks");
        if (marks.len > 0 and marks[0].get("rect") != null) {
            try testing.expectEqualStrings("a", str(marks[0], "id"));
            break;
        }
    }
}

test "what a page makes very long is told in messages the gasho server passes on" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = element;
    try r.page("http://localhost/form", "form");
    const a = r.arena.allocator();
    const c = r.fake.conn();
    const word = try a.alloc(u8, 3 * 3000);
    for (0..3000) |i| @memcpy(word[i * 3 ..][0..3], "世");
    for (0..200) |i| c.event(1, "Runtime.consoleAPICalled", try std.fmt.allocPrint(a, "{{\"type\":\"log\",\"args\":[{{\"type\":\"string\",\"value\":\"{d} {s}\"}}]}}", .{ i, word }));
    const long = try a.alloc(u8, 1_200_000);
    @memset(long, 'a');
    c.event(1, "Page.navigatedWithinDocument", try std.fmt.allocPrint(a, "{{\"frameId\":\"T1\",\"url\":\"http://localhost/?{s}\"}}", .{long}));
    c.event(1, "Runtime.bindingCalled", "{\"name\":\"gashoTell\",\"executionContextId\":1,\"payload\":\"{\\\"title\\\":\\\"long\\\"}\"}");
    const s = try r.state("v", .{ .title = "long" });
    try testing.expect(std.mem.endsWith(u8, str(shown(s), "url"), "…"));
    try testing.expect((try json.stringifyAlloc(a, s)).len <= 1 << 20);
    try r.ask("v", "console.get", "\"requestId\":\"c\",\"tab\":\"{s}\"", .{r.tab("v")});
    const m = try r.until("browser.console", "v");
    try testing.expect((try json.stringifyAlloc(a, m)).len <= 1 << 20);
    const entries = items(m, "entries");
    try testing.expect(std.mem.startsWith(u8, str(entries[0], "text"), "これより古い "));
    try testing.expect(std.mem.startsWith(u8, str(entries[entries.len - 1], "text"), "199 "));
    // An element has the address its tab is told to have.
    try r.ask("v", "element.get", "\"requestId\":\"e\",\"tab\":\"{s}\",\"x\":50,\"y\":20", .{r.tab("v")});
    const found = try r.until("browser.element", "v");
    try testing.expectEqualStrings(str(shown(s), "url"), str(get(found, "element"), "url"));
}

/// A page with a selection, then one with more than is told.
fn selecting(c: *Conn, id: i64, _: u32, method: []const u8, params: json.Value) bool {
    const expression = str(params, "expression");
    if (!std.mem.eql(u8, method, "Runtime.evaluate") or !std.mem.startsWith(u8, expression, "gasho.selection(")) return false;
    switch (c.fake.count.fetchAdd(1, .seq_cst)) {
        0 => c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"value\":{{\"text\":\"\",\"truncated\":false}}}}}}}}", .{id}),
        1 => c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"value\":{{\"text\":\"hello 世界\",\"truncated\":true}}}}}}}}", .{id}),
        else => c.print("{{\"id\":{d},\"result\":{{\"exceptionDetails\":{{}}}}}}", .{id}),
    }
    return true;
}

test "the text selected is told but not a passwords" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = selecting;
    try r.page("http://localhost/form", "form");
    for ([_]struct { []const u8, ?bool, []const u8 }{
        .{ "", null, "" },
        .{ "hello 世界", true, "" },
        .{ "", null, "ページを読めませんでした。" },
    }) |want| {
        try r.ask("v", "selection.get", "\"requestId\":\"s\",\"tab\":\"{s}\"", .{r.tab("v")});
        const m = try r.until("browser.selection", "v");
        try testing.expectEqualStrings(want[0], str(m, "text"));
        try testing.expectEqual(want[1], json.Value.asBool(m.get("truncated")));
        try testing.expectEqualStrings(want[2], str(m, "error"));
    }
    try r.fake.wait(3, &.{"gasho.selection(100000)"});
}

test "the marks stay on their elements as the page scrolls" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = slowMarks;
    r.fake.count.store(1, .seq_cst);
    try r.page("http://localhost/tall", "tall");
    try r.ask("v", "marks.set", "\"tab\":\"{s}\",\"marks\":[{{\"id\":\"a\",\"selector\":[\"#here\"],\"url\":\"u\"}},{{\"id\":\"b\",\"selector\":[\"#gone\"],\"url\":\"u\"}}]", .{r.tab("v")});
    const p = try r.picture("v");
    const marks = items(p, "marks");
    try testing.expectEqual(@as(usize, 2), marks.len);
    try testing.expectEqualStrings("a", str(marks[0], "id"));
    try testing.expectEqualStrings("b", str(marks[1], "id"));
    // The picture was taken at 0, and the page is at 120 when it is measured.
    try testing.expectEqual(@as(f64, 300), json.Value.asFloat(get(marks[0], "rect").get("y")).?);
    try testing.expect(marks[1].get("rect") == null);
    try r.ask("v", "element.reveal", "\"tab\":\"{s}\",\"selector\":[\"#here\"]", .{r.tab("v")});
    try r.fake.wait(1, &.{"void gasho.reveal([\\\"#here\\\"])"});
}

/// The page takes what is chosen, unless it is the choice 4.
fn choosing(c: *Conn, id: i64, _: u32, method: []const u8, params: json.Value) bool {
    const expression = str(params, "expression");
    if (!std.mem.eql(u8, method, "Runtime.evaluate") or !std.mem.startsWith(u8, expression, "gasho.choose(")) return false;
    c.print("{{\"id\":{d},\"result\":{{\"result\":{{\"value\":{}}}}}}}", .{ id, std.mem.find(u8, expression, ", 4)") == null });
    return true;
}

/// The page tells that the list `n` of its first document is open, or is not any more.
fn tellList(r: *Rig, n: u32, open: bool) !void {
    const list = if (open) ",\"list\":{\"rect\":{\"x\":10,\"y\":10,\"width\":200,\"height\":30},\"options\":[{\"label\":\"a\"},{\"label\":\"b\",\"group\":\"G\"},{\"label\":\"c\",\"disabled\":true},{\"label\":\"d\",\"disabled\":true},{\"label\":\"e\"}],\"selected\":[0]}" else "";
    const a = r.arena.allocator();
    const payload = try std.fmt.allocPrint(a, "{{\"select\":{{\"n\":{d}{s}}}}}", .{ n, list });
    r.fake.conn().event(1, "Runtime.bindingCalled", try std.fmt.allocPrint(a, "{{\"name\":\"gashoTell\",\"executionContextId\":1,\"payload\":{s}}}", .{try json.stringifyAlloc(a, .{ .string = payload })}));
}

/// A press, and the list that the page opens for it: its ID.
fn opened(r: *Rig, n: u32) ![]const u8 {
    try r.click(50, 25);
    try r.fake.wait(n, &.{ "mouseReleased", "\"x\":50" });
    try tellList(r, n, true);
    const m = try r.until("browser.select", "v");
    try testing.expect(m.get("list") != null);
    return str(m, "id");
}

fn choose(r: *Rig, id: []const u8, selected: []const u8) !void {
    try r.ask("v", "select.choose", "\"tab\":\"{s}\",\"id\":\"{s}\"{s}", .{ r.tab("v"), id, selected });
}

test "a select tells its choices and takes the one chosen" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = choosing;
    try r.page("http://localhost/choose", "choose");
    // Another looks at the same tab: the list is not theirs.
    try r.open("w", "s", null);
    _ = try r.settle();
    const first = try opened(&r, 1);
    try choose(&r, first, ",\"selected\":[1]");
    try r.fake.wait(1, &.{"gasho.choose(1, 1)"});
    // Given up, and chosen after it is over: nothing changes.
    const second = try opened(&r, 2);
    try testing.expect(!std.mem.eql(u8, first, second));
    try choose(&r, second, "");
    try r.fake.wait(1, &.{"gasho.choose(2, null)"});
    try choose(&r, second, ",\"selected\":[4]");
    // What cannot be chosen is refused, and what the page does not take.
    var n: u32 = 3;
    for ([_][]const u8{ "[2]", "[3]", "[9]", "[-1]", "[]", "[0,1]", "[4]" }) |wrong| {
        const id = try opened(&r, n);
        n += 1;
        try choose(&r, id, try std.fmt.allocPrint(r.arena.allocator(), ",\"selected\":{s}", .{wrong}));
        const m = try r.until("browser.refused", "v");
        try testing.expectEqualStrings("browser.select.choose", str(m, "message"));
        try testing.expectEqualStrings("それは選べませんでした。もう一度開いて選んでください。", str(m, "error"));
    }
    // The page closes it, somebody presses, the app cannot show it, the document goes, or the view does: it closes.
    var id = try opened(&r, n);
    try tellList(&r, n, false);
    var m = try r.until("browser.select", "v");
    try testing.expectEqualStrings(id, str(m, "id"));
    try testing.expect(m.get("list") == null);
    n += 1;
    id = try opened(&r, n);
    try r.click(400, 300);
    m = try r.until("browser.select", "v");
    try testing.expect(m.get("list") == null and std.mem.eql(u8, id, str(m, "id")));
    n += 1;
    // The presses since make the counted releases more.
    try r.click(50, 25);
    try tellList(&r, n, true);
    id = str(try r.until("browser.select", "v"), "id");
    try r.ask("w", "refused", "\"message\":\"browser.select\",\"error\":\"x\"", .{});
    _ = try r.settle();
    try r.ask("v", "refused", "\"message\":\"browser.select\",\"error\":\"x\"", .{});
    m = try r.until("browser.select", "v");
    try testing.expect(m.get("list") == null);
    n += 1;
    try r.click(50, 25);
    try tellList(&r, n, true);
    _ = try r.until("browser.select", "v");
    r.fake.conn().event(1, "Runtime.executionContextDestroyed", "{\"executionContextId\":1}");
    m = try r.until("browser.select", "v");
    try testing.expect(m.get("list") == null);
    n += 1;
    try r.click(50, 25);
    try tellList(&r, n, true);
    _ = try r.until("browser.select", "v");
    try r.ask("v", "show", "\"shown\":false", .{});
    m = try r.until("browser.select", "v");
    try testing.expect(m.get("list") == null);
    // Without a press in a view that is shown, the page is answered with none.
    n += 1;
    try tellList(&r, n, true);
    try r.fake.wait(1, &.{try std.fmt.allocPrint(r.arena.allocator(), "gasho.choose({d}, null)", .{n})});
}

test "the editing keys of every system work in a text field and leave the page alone" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/edit", "edit");
    try r.key("ArrowLeft", "ArrowLeft", "\"meta\"");
    try r.key("ArrowRight", "ArrowRight", "\"alt\",\"shift\"");
    try r.key("t", "KeyT", "\"ctrl\"");
    try r.key("F1", "F1", "");
    try r.fake.wait(1, &.{ "keyUp", "\"key\":\"F1\"" });
    try testing.expectEqual(@as(usize, 1), r.fake.count_of(&.{"\"commands\":[\"moveToLeftEndOfLine\"]"}));
    try testing.expectEqual(@as(usize, 1), r.fake.count_of(&.{"\"commands\":[\"moveWordRightAndModifySelection\"]"}));
    // Without nativeVirtualKeyCode, none reaches Chromium's own shortcuts.
    try testing.expectEqual(@as(usize, 0), r.fake.count_of(&.{"nativeVirtualKeyCode"}));
}

/// A page that answers no key.
fn deaf(c: *Conn, _: i64, _: u32, method: []const u8, _: json.Value) bool {
    _ = c;
    return std.mem.eql(u8, method, "Input.dispatchKeyEvent");
}

test "fields that choose in a window of their own take keys and hold nothing up" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    r.fake.custom = deaf;
    try r.page("http://localhost/fields", "fields");
    try r.key("a", "KeyA", "");
    try r.click(50, 260);
    // What the page does not answer is waited for only so long.
    try r.fake.wait(1, &.{ "mouseReleased", "\"y\":260" });
}

test "tabs are opened by links closed and gone through" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    try r.page("http://localhost/one", "one");
    const one = try r.arena.allocator().dupe(u8, r.tab("v"));
    // The view follows the window it opened.
    try r.click(50, 20);
    try r.fake.wait(1, &.{"mouseReleased"});
    const c = r.fake.conn();
    const window = c.newTarget(1);
    try r.fake.wait(1, &.{ "Runtime.runIfWaitingForDebugger", "S2" });
    var s = try r.state("v", .{ .tabs = 2 });
    try testing.expect(!std.mem.eql(u8, one, str(s, "tab")));
    c.arrive(window, "http://localhost/two", true);
    c.event(window, "Runtime.consoleAPICalled", "{\"type\":\"error\",\"args\":[{\"value\":\"bad\"},{\"value\":1}]}");
    _ = try r.state("v", .{ .tabs = 2, .title = "two" });
    try r.ask("v", "console.get", "\"requestId\":\"c\",\"tab\":\"{s}\"", .{r.tab("v")});
    const entries = items(try r.until("browser.console", "v"), "entries");
    try testing.expectEqualStrings("error", str(entries[0], "level"));
    try testing.expectEqualStrings("bad 1", str(entries[0], "text"));
    try r.ask("v", "tab.close", "\"tab\":\"{s}\"", .{r.tab("v")});
    try r.fake.wait(1, &.{ "Target.closeTarget", "\"T2\"" });
    s = try r.state("v", .{ .tabs = 1 });
    try testing.expectEqualStrings(one, str(s, "tab"));
    // There and back.
    c.arrive(1, "http://localhost/two", true);
    s = try r.state("v", .{ .title = "two", .can_back = true });
    try testing.expectEqualStrings(one, str(s, "tab"));
    try testing.expect(shown(s).get("canForward") == null);
    try r.ask("v", "history", "\"tab\":\"{s}\",\"action\":\"back\"", .{one});
    _ = try r.state("v", .{ .title = "one", .can_forward = true, .can_back = false });
    try r.fake.wait(1, &.{ "Page.navigateToHistoryEntry", "\"entryId\":1" });
    try r.ask("v", "history", "\"tab\":\"{s}\",\"action\":\"reload\"", .{one});
    try r.fake.wait(1, &.{"Page.reload"});
    try r.ask("v", "history", "\"tab\":\"{s}\",\"action\":\"stop\"", .{one});
    try r.fake.wait(1, &.{"Page.stopLoading"});
    // A server that is not there.
    try r.ask("v", "tab.add", "\"url\":\"http://localhost:9/\"", .{});
    s = try r.state("v", .{ .tabs = 2, .page_error = "blocked", .url = "http://localhost:9/" });
    const other = try r.arena.allocator().dupe(u8, str(s, "tab"));
    for ([_][]const u8{ other, one }) |tab| try r.ask("v", "tab.close", "\"tab\":\"{s}\"", .{tab});
    _ = try r.state("v", .{ .tabs = 0, .has_tab = false });
    // As many as a session may have.
    for (0..21) |_| try r.ask("v", "tab.add", "", .{});
    const m = try r.until("browser.refused", "v");
    try testing.expectEqualStrings("browser.tab.add", str(m, "message"));
    try testing.expectEqualStrings("1 つのセッションで開けるタブは 20 までです。", str(m, "error"));
    _ = try r.state("v", .{ .tabs = 20 });
    // A window more is not opened, and the page says so.
    const before = r.fake.count_of(&.{"Target.closeTarget"});
    try r.fake.wait(1, &.{"Target.createTarget"});
    _ = try r.settle();
    _ = c.newTarget(1);
    _ = try r.settle();
    try testing.expectEqual(@as(usize, 20), items(r.states.get("v").?, "tabs").len);
    try testing.expect(r.fake.count_of(&.{"Target.closeTarget"}) >= before);
}

test "the browser unused for the longest makes room" {
    var r: Rig = undefined;
    try r.init();
    defer r.deinit();
    const b = r.browsers;
    var made: [browser.max_running + 1]*run_zig.Run = undefined;
    defer for (made) |x| x.destroy();
    const at = Io.Clock.awake.now(io);
    for (0..made.len) |k| {
        made[k] = try run_zig.Run.create(b, k, "none");
        const last = k == browser.max_running;
        try b.slots.put(gpa, if (last) 100 else k, .{
            .run = made[k],
            .live = !last,
            .in_use = k == 0,
            .used = at.addDuration(.fromMilliseconds(if (last) 0 else -100 + @as(i64, @intCast(k)))),
        });
    }
    defer b.slots.clearRetainingCapacity();
    // The longest unused but the first, which is in use.
    try testing.expect(b.takeRoom(100));
    for (made, 0..) |x, k| {
        const m = x.mail.tryGet(io);
        try testing.expectEqual(k == 1, m != null and m.? == .rest);
    }
    // It has its room already.
    try testing.expect(b.takeRoom(100));
    for (b.slots.values()) |*s| s.in_use = true;
    try testing.expect(!b.takeRoom(1));
}

// ---- browser/chromium/tests.rs ----------------------------------------------------------------------------------------

fn names(a: Allocator, dir: []const u8) ![]const []const u8 {
    var d = try Io.Dir.cwd().openDir(io, dir, .{ .iterate = true });
    defer d.close(io);
    var out: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (try it.next(io)) |e| try out.append(a, try a.dupe(u8, e.name));
    std.mem.sort([]const u8, out.items, {}, struct {
        fn less(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.less);
    return out.items;
}

const script = "#!/bin/sh\necho hi\n";

const Last = struct {
    got: u64 = 0,

    fn told(ctx: *anyopaque, got: u64) void {
        const l: *Last = @ptrCast(@alignCast(ctx));
        l.got = got;
    }
};

fn fetch(a: Allocator, dir: []const u8, d: chromium.Download, last: *Last, why: *Why) chromium.Error![]const u8 {
    return chromium.fetch(a, io, dir, d, .{}, .{ .ctx = last, .f = Last.told }, why);
}

// 4rtofl/Gasho.Daemon#429, 8
test "a chromium that does not match its hash is not put in place" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "fetch-");
    defer tmp.deinit();
    var server: Server = undefined;
    try server.start(try zipOf(a, &.{.{ .name = "shell/chrome-headless-shell", .mode = 0o100_755, .body = script }}));
    defer server.stop();
    const good = try server.download(a);
    var other_hash = good;
    other_hash.asset.sha256 = &@as([64]u8, @splat('1'));
    var other_size = good;
    other_size.asset.size += 1;
    var smaller = good;
    smaller.asset.size -= 1;
    var last: Last = .{};
    for ([_]struct { chromium.Download, []const u8 }{
        .{ other_hash, "の SHA-256 が決めてある値と合いません" },
        .{ other_size, "バイトで、決めてある値の" },
        .{ smaller, "より大きいので、やめました。" },
    }) |case| {
        var why: Why = .{};
        try testing.expectError(error.Failed, fetch(a, tmp.path, case[0], &last, &why));
        try testing.expect(std.mem.find(u8, why.text, case[1]) != null);
        try testing.expectEqual(@as(usize, 0), (try names(a, tmp.path)).len);
        try testing.expectEqual(@as(?[]const u8, null), try chromium.downloaded(a, io, tmp.path, case[0]));
    }
    // The same one with its own hash is put in place, and runs.
    var why: Why = .{};
    const program = try fetch(a, tmp.path, good, &last, &why);
    try testing.expectEqual(good.asset.size, last.got);
    try testing.expectEqualStrings(program, (try chromium.downloaded(a, io, tmp.path, good)).?);
    var failure: util.RunError = undefined;
    try testing.expectEqualStrings("hi\n", try util.run(a, io, program, &.{}, .{}, &failure));
}

test "a new version takes the place of the one before and is downloaded once" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "fetch-");
    defer tmp.deinit();
    const big: [70_000]u8 = @splat(7);
    var server: Server = undefined;
    try server.start(try zipOf(a, &.{
        .{ .name = "shell/chrome-headless-shell", .mode = 0o100_755, .body = script },
        .{ .name = "shell/icudtl.dat", .mode = 0o100_644, .body = &big },
        .{ .name = "shell/locales/ja.pak", .mode = 0o100_644, .body = "ja" },
    }));
    defer server.stop();
    const d = try server.download(a);
    for ([_][]const u8{ "8.0", ".download-left" }) |old| try Io.Dir.cwd().createDir(io, try tmp.join(a, old), .default_dir);
    var last: Last = .{};
    var why: Why = .{};
    _ = try fetch(a, tmp.path, d, &last, &why);
    _ = try fetch(a, tmp.path, d, &last, &why);
    try testing.expectEqual(@as(u32, 1), server.asked.load(.seq_cst));
    const top = try names(a, tmp.path);
    try testing.expectEqual(@as(usize, 1), top.len);
    try testing.expectEqualStrings("9.9", top[0]);
    const put = try tmp.join(a, "9.9");
    const inside = try names(a, put);
    try testing.expectEqual(@as(usize, 3), inside.len);
    for (inside, [_][]const u8{ "chrome-headless-shell", "icudtl.dat", "locales" }) |got, want| try testing.expectEqualStrings(want, got);
    try testing.expectEqualSlices(u8, &big, try fs.readFile(a, io, try tmp.join(a, "9.9/icudtl.dat")));
    try testing.expectEqualStrings("ja", try fs.readFile(a, io, try tmp.join(a, "9.9/locales/ja.pak")));
    try testing.expect(!chromium.isProgram(io, try tmp.join(a, "9.9/icudtl.dat")));
}

test "an archive that would write elsewhere or holds a link is refused" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_]struct { []const u8, u32 }{ .{ "shell/../../out", 0o100_644 }, .{ "/shell/out", 0o100_644 }, .{ "shell/link", 0o120_777 } }) |case| {
        var tmp = try fs.TempDir.init(io, gpa, "fetch-");
        defer tmp.deinit();
        var server: Server = undefined;
        try server.start(try zipOf(a, &.{.{ .name = case[0], .mode = case[1], .body = "x" }}));
        defer server.stop();
        const into = try tmp.join(a, "chromium");
        var last: Last = .{};
        var why: Why = .{};
        try testing.expectError(error.Failed, fetch(a, into, try server.download(a), &last, &why));
        try testing.expect(std.mem.startsWith(u8, why.text, "Chromium を展開できませんでした：zip の形が正しくありません（"));
        try testing.expectEqual(@as(usize, 0), (try names(a, into)).len);
        const around = try names(a, tmp.path);
        try testing.expectEqual(@as(usize, 1), around.len);
    }
}

test "a browser in path is found and one from a snap is not" {
    if (builtin.os.tag != .linux) return error.SkipZigTest;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "installed-");
    defer tmp.deinit();
    const put = struct {
        fn f(t: fs.TempDir, al: Allocator, d: []const u8, name: []const u8, body: []const u8) ![]const u8 {
            const dir = try t.join(al, d);
            try Io.Dir.cwd().createDirPath(io, dir);
            const file = try std.fmt.allocPrint(al, "{s}/{s}", .{ dir, name });
            try fs.write(io, file, body, .{ .mode = 0o755, .chmod = true });
            return file;
        }
    }.f;
    _ = try put(tmp, a, "snap/bin", "chromium", "#!/bin/sh\n");
    _ = try put(tmp, a, "wrapped", "chromium-browser", "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n");
    const snaps = try std.fmt.allocPrint(a, "{s}:{s}", .{ try tmp.join(a, "snap/bin"), try tmp.join(a, "wrapped") });
    // This machine's own, if it has one, comes first.
    const own = try chromium.installed(a, io, "", tmp.path);
    const without = try chromium.installed(a, io, snaps, tmp.path);
    if (own) |o| try testing.expectEqualStrings(o, without.?) else try testing.expect(without == null);
    const edge = try put(tmp, a, "bin", "microsoft-edge", "#!/bin/sh\n");
    const found = try chromium.installed(a, io, try std.fmt.allocPrint(a, "{s}:{s}", .{ snaps, try tmp.join(a, "bin") }), tmp.path);
    try testing.expectEqualStrings(own orelse edge, found.?);
}

// 4rtofl/Gasho.Daemon#429, 18: how a machine that bars the sandbox is known
test "a machine that bars the sandbox is known by its settings" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "sandbox-");
    defer tmp.deinit();
    for ([_][]const u8{ "sys/kernel", "sys/user" }) |d| try Io.Dir.cwd().createDirPath(io, try tmp.join(a, d));
    try testing.expect(!chromium.barsSandbox(io, tmp.path));
    for ([_]struct { []const u8, []const u8, []const u8 }{
        .{ "kernel/apparmor_restrict_unprivileged_userns", "0\n", "1\n" },
        .{ "kernel/unprivileged_userns_clone", "1\n", "0\n" },
        .{ "user/max_user_namespaces", "127000\n", "0\n" },
    }) |x| {
        const file = try std.fmt.allocPrint(a, "{s}/sys/{s}", .{ tmp.path, x[0] });
        try fs.write(io, file, x[2], .{});
        try testing.expect(chromium.barsSandbox(io, tmp.path));
        try fs.write(io, file, x[1], .{});
        try testing.expect(!chromium.barsSandbox(io, tmp.path));
    }
}

// ---- browser/process/tests.rs -----------------------------------------------------------------------------------------

// 4rtofl/Gasho.Daemon#429, 7: why it did not start
test "one that does not start says why" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "start-");
    defer tmp.deinit();
    var group: Io.Group = .init;
    defer group.cancel(io);
    const program = try tmp.join(a, "chromium");
    const data = try tmp.join(a, "data");
    const shim = try tmp.join(a, "shim");
    const env = [_]util.EnvVar{.{ "PATH", "/usr/bin:/bin" }};
    for ([_]struct { []const u8, []const u8 }{
        .{ "echo 'chromium: error while loading shared libraries: libnss3.so: cannot open' >&2; exit 127", "libnss3.so がありません" },
        .{ "echo '[1] No usable sandbox! Update your kernel' >&2; exit 1", "sandbox" },
        .{ "echo 'something else' >&2; exit 1", "something else" },
        .{ "exit 1", "起動できませんでした" },
    }) |case| {
        try util.writeProgram(io, program, try std.fmt.allocPrint(a, "#!/bin/sh\n{s}\n", .{case[0]}));
        var why: Why = .{};
        try testing.expectError(error.Failed, process.start(gpa, a, io, &group, program, data, shim, &env, &why));
        try testing.expect(std.mem.find(u8, why.text, case[1]) != null);
    }
    var why: Why = .{};
    try testing.expectError(error.Failed, process.start(gpa, a, io, &group, try tmp.join(a, "none"), data, tmp.path, &.{}, &why));
    try testing.expectEqualStrings("Chromium を起動できませんでした：No such file or directory (os error 2)", why.text);
}

// 6
test "the setting against mail programs leaves the others as they are" {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var tmp = try fs.TempDir.init(io, gpa, "mail-");
    defer tmp.deinit();
    const file = try tmp.join(a, "Default/Preferences");
    const barred = "{\"policy\":{\"url_blocklist\":[\"mailto:*\"]}}";
    // None yet, those of an earlier run, and a file that is broken, which Chromium does not read either.
    try process.barMail(a, io, tmp.path);
    try testing.expectEqualStrings(barred, try fs.readFile(a, io, file));
    try fs.write(io, file, "{\"a\":{\"b\":[1]},\"policy\":{\"c\":true}}", .{});
    const all = "{\"a\":{\"b\":[1]},\"policy\":{\"c\":true,\"url_blocklist\":[\"mailto:*\"]}}";
    try process.barMail(a, io, tmp.path);
    try testing.expectEqualStrings(all, try fs.readFile(a, io, file));
    try process.barMail(a, io, tmp.path);
    try testing.expectEqualStrings(all, try fs.readFile(a, io, file));
    try fs.write(io, file, "{", .{});
    try process.barMail(a, io, tmp.path);
    try testing.expectEqualStrings(barred, try fs.readFile(a, io, file));
    try testing.expectEqual(@as(usize, 1), (try names(a, try tmp.join(a, "Default"))).len);
}
