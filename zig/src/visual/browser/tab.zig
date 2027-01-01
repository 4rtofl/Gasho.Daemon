// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A tab as gasho-daemon keeps it (browser/tab.rs). It outlives the Chromium it is shown in: one that ended, or was
//! let go while nobody watched, is started again, and the tab opens its address again once somebody looks at it.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;
const protocol = @import("../../proto/protocol.zig");
const address = @import("address.zig");
const Cdp = @import("cdp.zig").Cdp;
const input = @import("input.zig");
const page_zig = @import("page.zig");
const view = @import("view.zig");
const process = @import("process.zig");

const Level = protocol.BrowserConsoleEntryLevel;
const Kind = protocol.BrowserPageErrorKind;
const Size = view.Size;
const Frame = view.Frame;
const Page = page_zig.Page;

/// What a page never opens, though something in it asks: failed as it is asked for. Chromium itself refuses a page's
/// links and redirects to these; this holds whatever way they are asked for.
const blocked_patterns = [_][]const u8{ "file:*", "chrome:*", "chrome-untrusted:*", "chrome-extension:*", "devtools:*", "ftp:*" };

/// The quality of the pictures, and the part of the fineness asked for: the first, then lower ones for a page whose
/// pictures are too large to send.
pub const levels = [_]struct { quality: i64, part: f64 }{
    .{ .quality = 80, .part = 1.0 },
    .{ .quality = 55, .part = 1.0 },
    .{ .quality = 35, .part = 1.0 },
    .{ .quality = 35, .part = 0.5 },
    .{ .quality = 25, .part = 0.25 },
};

/// How long the first picture may take before they are begun again; twice as long each time.
const recast_after: Io.Duration = .fromMilliseconds(500);

const settle_wait: Io.Duration = .fromSeconds(10);

pub const console_max = 200;
pub const console_text = 2000;
pub const console_source = 500;
/// The most bytes of the Console that an app is told (written), and those of an entry besides its texts.
const console_told = 900_000;
const console_entry = 100;
pub const title_chars = 300;

/// The list of a <select> that is open in an app, which the page does not show.
pub const List = struct {
    /// The app's name for it.
    id: []u8,
    /// The view whose press opened it.
    view: []u8,
    /// Its document (an iframe's too), and its number there.
    page: Page,
    n: i64,
    /// Which of the choices cannot be chosen.
    disabled: []bool,

    pub fn deinit(l: List, gpa: Allocator) void {
        gpa.free(l.id);
        gpa.free(l.view);
        l.page.deinit();
        gpa.free(l.disabled);
    }
};

pub const Cast = struct { size: Size, level: usize };

/// Chromium's side of a tab.
pub const Target = struct {
    id: []u8,
    session: []u8,
    cdp: *Cdp,
    /// What is done to it with the mouse and the keys.
    input: *input.Queue,
    /// Its first document has answered. Sent to a page before that, a busy Chromium loses what it is to tell of the
    /// page, or the page's process ends.
    ready: bool = false,
    /// The viewport it was given.
    viewport: ?[2]i64 = null,
    /// The world of page.js in the document it shows.
    world: ?i64 = null,
    /// How its pictures are taken while they are.
    cast: ?Cast = null,
    /// When to begin again if none has come by then, and how often that was done.
    recast: ?Io.Timestamp = null,
    recasts: u32 = 0,

    fn deinit(t: Target, gpa: Allocator) void {
        t.input.close();
        t.cdp.release();
        gpa.free(t.id);
        gpa.free(t.session);
    }
};

const Entry = struct {
    at: i64,
    level: Level,
    source: ?[]u8,
    text: []u8,

    fn deinit(e: Entry, gpa: Allocator) void {
        if (e.source) |s| gpa.free(s);
        gpa.free(e.text);
    }
};

pub const Touched = struct { view: []u8, at: Io.Timestamp };
pub const TabError = struct { kind: Kind, text: []u8 };
const Failure = struct { loader: []u8, why: []u8 };

/// The first `most` characters of `s`.
pub fn clip(s: []const u8, most: usize) []const u8 {
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    var n: usize = 0;
    while (n < most) : (n += 1) _ = it.nextCodepoint() orelse break;
    return s[0..it.i];
}

pub const Tab = struct {
    gpa: Allocator,
    io: Io,
    /// Where the queue of its inputs runs.
    group: *Io.Group,
    id: []u8,
    target: ?Target = null,
    /// Chromium was asked for its target, and its ID once it is told.
    creating: bool = false,
    made: ?[]u8 = null,
    /// The address it shows ("" for an empty tab), and the one it was told to go to.
    at: []u8 = &.{},
    going: ?[]u8 = null,
    /// Counts the times it was told to go somewhere: an answer about an earlier one is late.
    trip: u64 = 0,
    title: []u8 = &.{},
    loading: bool = false,
    back: bool = false,
    forward: bool = false,
    @"error": ?TabError = null,
    /// The page's process ended.
    crashed: bool = false,
    /// It is on its way out of a page that it may not show: the reason stays.
    put_back: bool = false,
    /// The last document that failed: its loader and Chromium's name for why.
    failure: ?Failure = null,
    errors: i64 = 0,
    console: std.ArrayList(Entry) = .empty,
    size: Size,
    /// Its place in `levels`.
    level: usize = 0,
    latest: ?*Frame = null,
    /// Who last pressed something in it.
    touched: ?Touched = null,
    /// A text field of it has the focus, and where its caret is.
    field: ??protocol.BrowserRect = null,
    list: ?List = null,

    pub fn init(gpa: Allocator, io: Io, group: *Io.Group, id: []const u8, size: Size) Allocator.Error!Tab {
        return .{ .gpa = gpa, .io = io, .group = group, .id = try gpa.dupe(u8, id), .size = size };
    }

    pub fn deinit(t: *Tab) void {
        const gpa = t.gpa;
        t.lose();
        gpa.free(t.id);
        gpa.free(t.at);
        if (t.going) |g| gpa.free(g);
        gpa.free(t.title);
        if (t.@"error") |e| gpa.free(e.text);
        for (t.console.items) |e| e.deinit(gpa);
        t.console.deinit(gpa);
        if (t.touched) |x| gpa.free(x.view);
    }

    /// Replaces an owned text; without memory, it stays.
    fn set(t: *Tab, field: *[]u8, value: []const u8) void {
        const copy = t.gpa.dupe(u8, value) catch return;
        t.gpa.free(field.*);
        field.* = copy;
    }

    pub fn setAt(t: *Tab, value: []const u8) void {
        t.set(&t.at, value);
    }

    pub fn setGoing(t: *Tab, value: ?[]const u8) void {
        const copy: ?[]u8 = if (value) |v| t.gpa.dupe(u8, v) catch return else null;
        if (t.going) |g| t.gpa.free(g);
        t.going = copy;
    }

    pub fn setMade(t: *Tab, value: ?[]const u8) void {
        const copy: ?[]u8 = if (value) |v| t.gpa.dupe(u8, v) catch return else null;
        if (t.made) |m| t.gpa.free(m);
        t.made = copy;
    }

    pub fn clearError(t: *Tab) void {
        if (t.@"error") |e| t.gpa.free(e.text);
        t.@"error" = null;
    }

    pub fn setTouched(t: *Tab, who: []const u8) void {
        const copy = t.gpa.dupe(u8, who) catch return;
        if (t.touched) |x| t.gpa.free(x.view);
        t.touched = .{ .view = copy, .at = Io.Clock.awake.now(t.io) };
    }

    /// The address it shows or is on its way to.
    pub fn addressNow(t: *const Tab) []const u8 {
        return t.going orelse t.at;
    }

    pub fn info(t: *const Tab, a: Allocator) Allocator.Error!protocol.BrowserTab {
        return .{
            .can_back = if (t.back) true else null,
            .can_forward = if (t.forward) true else null,
            .@"error" = if (t.@"error") |e| .{ .kind = e.kind, .text = e.text } else null,
            .errors = t.errors,
            .id = t.id,
            .loading = if (t.loading) true else null,
            .title = t.title,
            .url = try address.told(a, t.addressNow()),
        };
    }

    pub fn fail(t: *Tab, kind: Kind, text: []const u8) void {
        const copy = t.gpa.dupe(u8, text) catch return;
        t.clearError();
        t.@"error" = .{ .kind = kind, .text = copy };
    }

    fn failWhy(t: *Tab, net: []const u8) void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const why = address.why(arena.allocator(), net) catch return;
        t.fail(why.kind, why.text);
    }

    pub fn setFailure(t: *Tab, loader: []const u8, why: []const u8) void {
        t.clearFailure();
        const l = t.gpa.dupe(u8, loader) catch return;
        const w = t.gpa.dupe(u8, why) catch return t.gpa.free(l);
        t.failure = .{ .loader = l, .why = w };
    }

    fn clearFailure(t: *Tab) void {
        if (t.failure) |f| {
            t.gpa.free(f.loader);
            t.gpa.free(f.why);
        }
        t.failure = null;
    }

    pub fn setTitle(t: *Tab, title: []const u8) void {
        t.set(&t.title, clip(title, title_chars));
    }

    /// Asks Chromium about it without waiting. `params` as `json.from` reads it.
    pub fn tell(t: *const Tab, method: []const u8, params: anytype) void {
        const target = t.target orelse return;
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const v = json.from(arena.allocator(), params) catch return;
        target.cdp.tell(target.session, method, v);
    }

    /// Whether it may be told to go somewhere now.
    pub fn ready(t: *const Tab) bool {
        return if (t.target) |x| x.ready else false;
    }

    /// The document it shows, for page.zig; null while it shows none. The caller's to `deinit`.
    pub fn page(t: *const Tab) ?Page {
        const x = t.target orelse return null;
        return Page.init(t.gpa, x.cdp, x.session, x.world orelse return null) catch null;
    }

    /// Takes the target that Chromium made for it, or for a window that a page opened. The target may be waiting to be
    /// told to run: until then it answers nothing, so nothing is waited for here.
    pub fn take(t: *Tab, cdp: *Cdp, id: []const u8, session: []const u8) void {
        t.creating = false;
        t.setMade(null);
        const gpa = t.gpa;
        const own_id = gpa.dupe(u8, id) catch return;
        const own_session = gpa.dupe(u8, session) catch return gpa.free(own_id);
        const queue = input.Queue.start(gpa, t.io, t.group, cdp, own_session) catch {
            gpa.free(own_id);
            gpa.free(own_session);
            return;
        };
        if (t.target) |old| old.deinit(gpa);
        cdp.retain();
        t.target = .{ .id = own_id, .session = own_session, .cdp = cdp, .input = queue };

        const empty = json.empty_object;
        t.tell("Page.enable", empty);
        t.tell("Runtime.enable", empty);
        t.tell("Log.enable", empty);
        t.tell("Inspector.enable", empty);
        // Only whether documents come: their bodies are not kept.
        t.tell("Network.enable", .{ .maxTotalBufferSize = 0, .maxResourceBufferSize = 0 });
        {
            const Pattern = struct { urlPattern: []const u8 };
            var patterns: [blocked_patterns.len]Pattern = undefined;
            for (blocked_patterns, &patterns) |p, *o| o.* = .{ .urlPattern = p };
            t.tell("Fetch.enable", .{ .patterns = &patterns });
        }
        t.tell("Page.setInterceptFileChooserDialog", .{ .enabled = true });
        // Each tab is watched as if it were in front.
        t.tell("Emulation.setFocusEmulationEnabled", .{ .enabled = true });
        t.tell("Runtime.addBinding", .{ .name = page_zig.tell_name, .executionContextName = page_zig.world_name });
        t.tell("Page.addScriptToEvaluateOnNewDocument", .{ .source = page_zig.script, .worldName = page_zig.world_name, .runImmediately = true });
        t.setViewport();
        t.tell("Runtime.runIfWaitingForDebugger", empty);
    }

    /// Chromium is gone, or its target is: what is left is what opens it again.
    pub fn lose(t: *Tab) void {
        const gpa = t.gpa;
        if (t.target) |x| x.deinit(gpa);
        t.target = null;
        t.creating = false;
        t.setMade(null);
        t.dropLatest();
        t.field = null;
        if (t.list) |l| l.deinit(gpa);
        t.list = null;
        t.clearFailure();
        t.loading = false;
        t.back = false;
        t.forward = false;
        t.crashed = false;
        t.put_back = false;
    }

    pub fn dropLatest(t: *Tab) void {
        if (t.latest) |f| f.release(t.gpa);
        t.latest = null;
    }

    fn setViewport(t: *Tab) void {
        const size: [2]i64 = .{ t.size.width, t.size.height };
        const x = if (t.target) |*x| x else return;
        if (x.viewport) |v| if (v[0] == size[0] and v[1] == size[1]) return;
        x.viewport = size;
        t.tell("Emulation.setDeviceMetricsOverride", .{ .width = size[0], .height = size[1], .deviceScaleFactor = 0, .mobile = false });
    }

    /// Has the pictures taken while it is `watched`, of its size. Chromium gives one as it starts, then one each time
    /// the page changes; they are taken from it at once, or the last of a row would not come.
    pub fn cast(t: *Tab, watched: bool) void {
        t.setViewport();
        const want: ?Cast = if (watched and !t.crashed and t.at.len > 0) .{ .size = t.size, .level = t.level } else null;
        const x = if (t.target) |*x| x else return;
        if (sameCast(x.cast, want)) return;
        const before = x.cast;
        x.cast = want;
        x.recasts = 0;
        t.dropLatest();
        if (before != null) t.tell("Page.stopScreencast", json.empty_object);
        t.startCast();
    }

    fn sameCast(a: ?Cast, b: ?Cast) bool {
        const x = a orelse return b == null;
        const y = b orelse return false;
        return x.level == y.level and x.size.eql(y.size);
    }

    /// Begins to take the pictures. For a document that has only just come, Chromium may refuse, or give none until the
    /// page changes: `recast` is when to look again.
    fn startCast(t: *Tab) void {
        const x = if (t.target) |*x| x else return;
        x.recast = if (x.cast != null)
            Io.Clock.awake.now(t.io).addDuration(.fromNanoseconds(recast_after.nanoseconds << @intCast(@min(x.recasts, 4))))
        else
            null;
        if (x.cast) |c| {
            const l = levels[c.level];
            // Chromium draws with process.fineness: no picture is finer.
            const scale = @min(c.size.scale, process.fineness) * l.part;
            const px = struct {
                fn f(css: i64, s: f64) i64 {
                    return @intFromFloat(@round(@as(f64, @floatFromInt(css)) * s));
                }
            }.f;
            t.tell("Page.startScreencast", .{ .format = "jpeg", .quality = l.quality, .maxWidth = px(c.size.width, scale), .maxHeight = px(c.size.height, scale) });
        }
    }

    /// Takes a picture that came (and owns it).
    pub fn show(t: *Tab, frame: *Frame) void {
        if (t.target) |*x| x.recast = null;
        t.dropLatest();
        t.latest = frame;
    }

    /// Begins again if no picture has come when one should have.
    pub fn recastIfDue(t: *Tab, now: Io.Timestamp) void {
        const x = if (t.target) |*x| x else return;
        const at = x.recast orelse return;
        if (at.nanoseconds > now.nanoseconds) return;
        x.recasts += 1;
        t.tell("Page.stopScreencast", json.empty_object);
        t.startCast();
    }

    pub fn casts(t: *const Tab) bool {
        return if (t.target) |x| x.cast != null else false;
    }

    /// After its process ended, a new one knows nothing of what the one before was told.
    pub fn recovered(t: *Tab) void {
        t.crashed = false;
        if (t.target) |*x| {
            x.viewport = null;
            x.cast = null;
            x.recast = null;
        }
    }

    /// Smaller pictures, once one was too large; false when there are none.
    pub fn coarser(t: *Tab) bool {
        const can = t.level + 1 < levels.len;
        t.level += @intFromBool(can);
        return can;
    }

    /// Another document begins: what was told of the one before goes. Known by its world, whose making comes before
    /// anything the document tells.
    pub fn begins(t: *Tab) void {
        for (t.console.items) |e| e.deinit(t.gpa);
        t.console.clearRetainingCapacity();
        t.errors = 0;
        t.set(&t.title, "");
        t.field = null;
    }

    pub fn log(t: *Tab, level: Level, message: []const u8, source: ?[]const u8) void {
        const gpa = t.gpa;
        if (level == .@"error") t.errors += 1;
        const src: ?[]u8 = if (source) |s| gpa.dupe(u8, clip(s, console_source)) catch return else null;
        const body = gpa.dupe(u8, clip(message, console_text)) catch {
            if (src) |s| gpa.free(s);
            return;
        };
        const entry: Entry = .{ .at = util.nowMs(), .level = level, .source = src, .text = body };
        if (t.console.items.len == console_max) t.console.orderedRemove(0).deinit(gpa);
        t.console.append(gpa, entry) catch entry.deinit(gpa);
    }

    /// The Console as an app is told it: without the oldest where all of it would be too much, which the first entry
    /// then says.
    pub fn consoleTold(t: *const Tab, a: Allocator) Allocator.Error![]const protocol.BrowserConsoleEntry {
        var bytes: usize = 0;
        var fits: usize = 0;
        var i = t.console.items.len;
        while (i > 0) {
            i -= 1;
            const e = t.console.items[i];
            bytes += console_entry + address.written(e.text) + if (e.source) |s| address.written(s) else 0;
            if (bytes > console_told) break;
            fits += 1;
        }
        const left_out = t.console.items.len - fits;
        var out: std.ArrayList(protocol.BrowserConsoleEntry) = .empty;
        if (left_out > 0) try out.append(a, .{
            .at = t.console.items[left_out - 1].at,
            .level = .info,
            .source = null,
            .text = try std.fmt.allocPrint(a, "これより古い {d} 件は、長すぎるため省きました。", .{left_out}),
        });
        for (t.console.items[left_out..]) |e| try out.append(a, .{ .at = e.at, .level = e.level, .source = e.source, .text = e.text });
        return out.items;
    }

    /// What the page wrote, or Chromium about it (Runtime.consoleAPICalled, Runtime.exceptionThrown, Log.entryAdded).
    pub fn onConsole(t: *Tab, method: []const u8, p: json.Value) void {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        t.onConsoleFallible(arena.allocator(), method, p) catch {};
    }

    fn onConsoleFallible(t: *Tab, a: Allocator, method: []const u8, p: json.Value) Allocator.Error!void {
        const level = struct {
            fn f(name: json.Value) Level {
                const s = json.Value.asString(name) orelse return .info;
                if (std.mem.eql(u8, s, "error") or std.mem.eql(u8, s, "assert")) return .@"error";
                if (std.mem.eql(u8, s, "warning")) return .warning;
                return .info;
            }
        }.f;
        // The line's number is counted from 0.
        const place = struct {
            fn f(al: Allocator, v: json.Value) Allocator.Error!?[]const u8 {
                const url = json.Value.asString(v.get("url")) orelse return null;
                if (url.len == 0) return null;
                if (json.Value.asInt(v.get("lineNumber"))) |n| return try std.fmt.allocPrint(al, "{s}:{d}", .{ url, n +| 1 });
                return url;
            }
        }.f;
        if (std.mem.eql(u8, method, "Runtime.consoleAPICalled")) {
            var words: std.ArrayList([]const u8) = .empty;
            for (json.Value.asArray(p.get("args")) orelse &.{}) |v| try words.append(a, try word(a, v));
            const frames = json.Value.asArray(get(get(p, "stackTrace"), "callFrames")) orelse &.{};
            const source = try place(a, if (frames.len > 0) frames[0] else .null);
            t.log(level(get(p, "type")), try std.mem.join(a, " ", words.items), source);
        } else if (std.mem.eql(u8, method, "Runtime.exceptionThrown")) {
            const d = get(p, "exceptionDetails");
            const message = json.Value.asString(get(d, "exception").get("description")) orelse json.Value.asString(d.get("text"));
            t.log(.@"error", message orelse "", try place(a, d));
        } else {
            const e = get(p, "entry");
            t.log(level(get(e, "level")), json.Value.asString(e.get("text")) orelse "", try place(a, e));
        }
    }

    /// The main frame shows another document. True when that is one it may not show: it is put back to an empty page.
    pub fn arrived(t: *Tab, frame: json.Value) bool {
        var arena: std.heap.ArenaAllocator = .init(t.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        const text = struct {
            fn f(v: json.Value, k: []const u8) []const u8 {
                return json.Value.asString(v.get(k)) orelse "";
            }
        }.f;
        const url = std.mem.concat(a, u8, &.{ text(frame, "url"), text(frame, "urlFragment") }) catch return false;
        t.setGoing(null);
        if (t.crashed) t.recovered();
        const kept = t.put_back;
        t.put_back = false;
        if (json.Value.asString(frame.get("unreachableUrl"))) |wanted| {
            t.setAt(wanted);
            t.begins();
            if (!address.isWeb(wanted)) {
                t.clearFailure();
                t.fail(.blocked, address.only_web);
                return false;
            }
            const failure = t.failure;
            t.failure = null;
            defer if (failure) |f| {
                t.gpa.free(f.loader);
                t.gpa.free(f.why);
            };
            if (failure != null and std.mem.eql(u8, failure.?.loader, text(frame, "loaderId"))) {
                t.failWhy(failure.?.why);
            } else if (t.@"error" == null) t.failWhy("FAILED");
            return false;
        }
        if (address.isWeb(url)) {
            t.setAt(url);
            t.clearError();
            return false;
        }
        t.setAt("");
        if (std.mem.startsWith(u8, url, "about:blank")) {
            if (!kept) t.clearError();
            return false;
        }
        t.put_back = true;
        t.fail(.blocked, address.only_web);
        t.tell("Page.navigate", .{ .url = "about:blank" });
        return true;
    }
};

fn get(v: json.Value, key: []const u8) json.Value {
    return v.get(key) orelse .null;
}

/// Waits until the first document of a target answers, whatever it says.
pub fn settled(gpa: Allocator, cdp: *Cdp, session: []const u8) Io.Cancelable!void {
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const ask = json.from(a, .{ .expression = "1" }) catch return;
    _ = cdp.callWithin(a, settle_wait, session, "Runtime.evaluate", ask, &why) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => {},
    };
}

/// The history of a tab (in `a`). While another document takes the place of the one before, Chromium refuses to tell
/// it.
pub fn history(a: Allocator, cdp: *Cdp, session: []const u8) Io.Cancelable!?json.Value {
    for (0..30) |_| {
        var why: Why = .{};
        if (cdp.call(a, session, "Page.getNavigationHistory", json.empty_object, &why)) |h| return h else |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        }
        try cdp.io.sleep(.fromMilliseconds(100), .awake);
    }
    return null;
}

/// An argument of the console's functions, as text.
fn word(a: Allocator, v: json.Value) Allocator.Error![]const u8 {
    const value = v.get("value") orelse .null;
    switch (value) {
        .string => |s| return s,
        .null => {
            for ([_][]const u8{ "unserializableValue", "description" }) |k| {
                if (json.Value.asString(v.get(k))) |s| return s;
            }
            return json.Value.asString(v.get("subtype")) orelse json.Value.asString(v.get("type")) orelse "";
        },
        else => return json.stringifyAlloc(a, value),
    }
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn testTab(group: *Io.Group) !Tab {
    return Tab.init(testing.allocator, testing.io, group, "t", Size.init(800, 600, 1.0));
}

fn parsedValue(a: Allocator, text: []const u8) !json.Value {
    return json.parse(a, text);
}

test "the console keeps the newest and counts the errors of this page" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var group: Io.Group = .init;
    var t = try testTab(&group);
    defer t.deinit();
    for (0..console_max + 5) |n| {
        const p = try parsedValue(a, try std.fmt.allocPrint(a, "{{\"type\":\"{s}\",\"args\":[{{\"type\":\"string\",\"value\":\"n\"}},{{\"type\":\"number\",\"value\":{d}}},{{\"type\":\"object\",\"subtype\":\"null\",\"value\":null}}],\"stackTrace\":{{\"callFrames\":[{{\"url\":\"http://localhost/a.js\",\"lineNumber\":9}}]}}}}", .{ if (n % 2 == 0) "error" else "log", n }));
        t.onConsole("Runtime.consoleAPICalled", p);
    }
    const c = try t.consoleTold(a);
    try testing.expectEqual(@as(usize, console_max), c.len);
    try testing.expectEqualStrings("n 5 null", c[0].text);
    try testing.expectEqualStrings("http://localhost/a.js:10", c[0].source.?);
    try testing.expectEqual(@as(i64, 103), (try t.info(a)).errors);
    const long = try std.fmt.allocPrint(a, "{{\"exceptionDetails\":{{\"text\":\"Uncaught\",\"exception\":{{\"description\":\"{s}\"}}}}}}", .{&@as([9000]u8, @splat('x'))});
    t.onConsole("Runtime.exceptionThrown", try parsedValue(a, long));
    const after = try t.consoleTold(a);
    try testing.expectEqual(@as(usize, console_text), after[after.len - 1].text.len);
    t.begins();
    try testing.expectEqual(@as(usize, 0), (try t.consoleTold(a)).len);
    try testing.expectEqual(@as(i64, 0), (try t.info(a)).errors);
}

// 4rtofl/Gasho.Daemon#429, 6: a page that goes by itself to what is not http or https
test "a tab that arrives at another kind of address is put back" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var group: Io.Group = .init;
    var t = try testTab(&group);
    defer t.deinit();
    try testing.expect(!t.arrived(try parsedValue(a, "{\"url\":\"http://localhost/\",\"urlFragment\":\"#a\"}")));
    try testing.expectEqualStrings("http://localhost/#a", (try t.info(a)).url);
    try testing.expect((try t.info(a)).@"error" == null);
    for ([_][]const u8{ "blob:http://localhost/1", "file:///etc/hostname", "chrome://version/", "data:text/html,x" }) |url| {
        try testing.expect(t.arrived(try json.from(a, .{ .url = url })));
        // The empty page it is put back to does not take the reason away.
        try testing.expect(!t.arrived(try parsedValue(a, "{\"url\":\"about:blank\"}")));
        const i = try t.info(a);
        try testing.expectEqualStrings("", i.url);
        try testing.expectEqual(Kind.blocked, i.@"error".?.kind);
    }
    t.setFailure("L", "net::ERR_UNSAFE_REDIRECT");
    const err = try parsedValue(a, "{\"url\":\"chrome-error://chromewebdata/\",\"unreachableUrl\":\"http://localhost/r\",\"loaderId\":\"L\"}");
    try testing.expect(!t.arrived(err));
    try testing.expectEqualStrings("http://localhost/r", (try t.info(a)).url);
    try testing.expectEqual(Kind.blocked, (try t.info(a)).@"error".?.kind);
    try testing.expect(!t.arrived(try parsedValue(a, "{\"url\":\"http://localhost/\"}")));
    try testing.expect((try t.info(a)).@"error" == null);
}

/// The bytes of `v` in the JSON that the Gasho server writes: Go writes these two as six characters.
fn passedOn(a: Allocator, v: anytype) !usize {
    const text = try json.stringifyAlloc(a, try json.from(a, v));
    var extra: usize = 0;
    var it: std.unicode.Utf8Iterator = .{ .bytes = text, .i = 0 };
    while (it.nextCodepoint()) |c| if (c == 0x2028 or c == 0x2029) {
        extra += 3;
    };
    return text.len + extra;
}

/// The Gasho server passes on no message of more than 1 MB (docs/browser.md there); this leaves room for the rest of it.
const passes = (1 << 20) - 10_000;

fn repeated(a: Allocator, s: []const u8, n: usize) ![]const u8 {
    const out = try a.alloc(u8, s.len * n);
    for (0..n) |i| @memcpy(out[i * s.len ..][0..s.len], s);
    return out;
}

test "a console too large to be passed on loses its oldest and says so" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "a", "世", "😀", "\x01", "\u{2028}", "\"\\" }) |c| {
        var group: Io.Group = .init;
        var t = try testTab(&group);
        defer t.deinit();
        for (0..console_max) |n| {
            t.log(.@"error", try std.fmt.allocPrint(a, "{d} {s}", .{ n, try repeated(a, c, console_text) }), try repeated(a, c, console_source));
        }
        const told = try t.consoleTold(a);
        // The protocol's own writing of an entry.
        const size = try passedOn(a, told);
        try testing.expect(size <= passes);
        try testing.expect(std.mem.startsWith(u8, told[told.len - 1].text, "199 "));
        // All of it fits, or the first says how many do not.
        const first = told[0];
        if (std.mem.eql(u8, c, "a")) {
            try testing.expectEqual(@as(usize, console_max), told.len);
            try testing.expect(std.mem.startsWith(u8, first.text, "0 "));
        } else {
            const left_out = console_max - (told.len - 1);
            try testing.expectEqualStrings(try std.fmt.allocPrint(a, "これより古い {d} 件は、長すぎるため省きました。", .{left_out}), first.text);
            try testing.expectEqual(Level.info, first.level);
            try testing.expect(std.mem.startsWith(u8, told[1].text, try std.fmt.allocPrint(a, "{d} ", .{left_out})));
            // Not many more than need be.
            try testing.expect(size > passes / 2);
        }
        try testing.expectEqual(@as(i64, console_max), (try t.info(a)).errors);
    }
}

test "addresses too long to be passed on are cut and say so" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var group: Io.Group = .init;
    // As many as a session may have (run.zig).
    for ([_][]const u8{ "a", "\\", "世" }) |c| {
        const url = try std.fmt.allocPrint(a, "http://localhost/?{s}", .{try repeated(a, c, 1_200_000)});
        var t = try testTab(&group);
        defer t.deinit();
        try testing.expect(!t.arrived(try json.from(a, .{ .url = url })));
        t.setTitle(try repeated(a, "\x01", title_chars));
        const one = try t.info(a);
        const tabs: [20]protocol.BrowserTab = @splat(one);
        try testing.expect(try passedOn(a, @as([]const protocol.BrowserTab, &tabs)) <= passes);
        const told = one.url;
        try testing.expect(std.mem.endsWith(u8, told, "…"));
        try testing.expect(std.mem.startsWith(u8, url, told[0 .. told.len - "…".len]));
        // Too long for the Gasho server to take it back: it is never opened in place of the whole.
        try testing.expect(try std.unicode.utf8CountCodepoints(told) > 8192);
        // The tab itself has the whole.
        try testing.expectEqualStrings(url, t.addressNow());
    }
    const url = try std.fmt.allocPrint(a, "http://localhost/?{s}", .{&@as([20_000]u8, @splat('a'))});
    var t = try testTab(&group);
    defer t.deinit();
    try testing.expect(!t.arrived(try json.from(a, .{ .url = url })));
    try testing.expectEqualStrings(url, (try t.info(a)).url);
}
