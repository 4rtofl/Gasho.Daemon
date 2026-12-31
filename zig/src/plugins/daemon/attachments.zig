// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The images attached on GitHub that a daemon part reads (github.attachment; wasm_plugins/attachments.rs). Neither the
//! token nor a URL it was sent to is in any error or log.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const http = @import("../../base/http.zig");
const util = @import("../../base/util.zig");
const github = @import("../../repo/github.zig");

pub const IMAGE_BYTES = 8 << 20;
pub const KEEP_BYTES = 32 << 20;
pub const KEEP_COUNT = 2000;
const OPEN_FOR_MS = 60 * 60 * 1000;
const FAILED_FOR_MS = 60 * 1000;
const TIMEOUT_MS = 20_000;
const TOKEN_MAX_AGE_SECONDS = 600;
const REDIRECTS = 3;

pub const NOT_AN_ATTACHMENT = "読める画像の URL は、https://github.com/user-attachments/assets/<uuid> の形だけです。";
pub const NOT_AN_IMAGE = "GitHub の添付が、画像ではありません。";
pub const TOO_LARGE = "GitHub の画像が 8 MB より大きいので、読めません。";
pub const NOT_HTTPS = "GitHub が、画像を https でない場所に送りました。";
pub const NO_TOKEN = "この画像を読むには、working server の gh で github.com にログインする必要があります。";
pub const NOT_READ = "GitHub の画像を読めませんでした。";

fn refused(arena: Allocator, status: u16) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "GitHub がこの画像を返しませんでした（HTTP {d}）。", .{status});
}

/// What one GET answered. The body only of a 200.
pub const Reply = struct {
    status: u16 = 0,
    location: ?[]const u8 = null,
    media_type: ?[]const u8 = null,
    body: []const u8 = "",
};

/// One GET without following redirects. In `arena`; `.fail` is why there is no reply.
pub const Web = struct {
    ctx: *anyopaque,
    get: *const fn (ctx: *anyopaque, arena: Allocator, io: Io, url: []const u8, token: ?[]const u8, timeout: Io.Duration) Got,

    pub const Got = union(enum) { reply: Reply, fail: []const u8 };
};

/// gh's token for github.com, or null. In `arena`.
pub const Tokens = struct {
    ctx: *anyopaque,
    token: *const fn (ctx: *anyopaque, arena: Allocator) ?[]const u8,
};

/// The token as the plugins' gh says it (`gh auth token`), kept by the proxy.
pub fn proxyTokens(proxy: *github.Proxy) Tokens {
    return .{ .ctx = proxy, .token = fromProxy };
}

fn fromProxy(ctx: *anyopaque, arena: Allocator) ?[]const u8 {
    const proxy: *github.Proxy = @ptrCast(@alignCast(ctx));
    const flight = proxy.read(.{
        .args = &.{ "auth", "token", "--hostname", "github.com" },
        .max_age_seconds = TOKEN_MAX_AGE_SECONDS,
        .timeout_ms = TIMEOUT_MS,
    }) catch return null;
    const answer = proxy.take(arena, flight) catch return null;
    return switch (answer) {
        .ok => |o| o.stdout,
        .err => null,
    };
}

/// The Web of gasho-daemon (base/http.zig).
pub const Http = struct {
    ca: ?*const std.crypto.Certificate.Bundle,
    /// gasho-daemon asks nobody without https; only the tests do.
    https_only: bool = true,
    /// "gasho-daemon/<version>".
    user_agent: []const u8,

    pub fn web(h: *Http) Web {
        return .{ .ctx = h, .get = get };
    }

    fn get(ctx: *anyopaque, arena: Allocator, io: Io, url: []const u8, token: ?[]const u8, timeout: Io.Duration) Web.Got {
        const h: *Http = @ptrCast(@alignCast(ctx));
        var headers: std.ArrayList(http.Header) = .empty;
        if (token) |t| {
            // What cannot be a header's value is no token.
            for (t) |c| if ((c < 32 and c != '\t') or c == 127) return .{ .fail = NO_TOKEN };
            const value = std.fmt.allocPrint(arena, "token {s}", .{t}) catch return .{ .fail = NOT_READ };
            headers.append(arena, .{ .name = "authorization", .value = value }) catch return .{ .fail = NOT_READ };
        }
        const res = http.send(arena, io, .{
            .url = url,
            .headers = headers.items,
            .timeout = timeout,
            .max_redirects = 0,
            .max_body = IMAGE_BYTES,
            .https_only = h.https_only,
            .user_agent = h.user_agent,
            .ca = h.ca,
        }) catch |e| return .{ .fail = if (e == error.BodyTooLarge) TOO_LARGE else NOT_READ };
        return .{ .reply = .{
            .status = res.status,
            .location = res.header("location"),
            .media_type = res.header("content-type"),
            .body = if (res.status == 200) res.body else "",
        } };
    }
};

fn isRedirect(status: u16) bool {
    return status >= 300 and status < 400;
}

/// Whether `url` is an image's attached on GitHub.
fn isAttachment(url: []const u8) bool {
    const id = std.mem.cutPrefix(u8, url, "https://github.com/user-attachments/assets/") orelse return false;
    var parts = std.mem.splitScalar(u8, id, '-');
    for ([_]usize{ 8, 4, 4, 4, 12 }) |len| {
        const part = parts.next() orelse return false;
        if (part.len != len) return false;
        for (part) |c| if (!std.ascii.isHex(c)) return false;
    }
    return parts.next() == null;
}

/// "image/png" of a content-type, when it is an image's.
fn imageType(arena: Allocator, content_type: ?[]const u8) Allocator.Error!?[]const u8 {
    var parts = std.mem.splitScalar(u8, content_type orelse return null, ';');
    const t = try std.ascii.allocLowerString(arena, std.mem.trim(u8, parts.first(), " \t\r\n\x0b\x0c"));
    const kind = std.mem.cutPrefix(u8, t, "image/") orelse return null;
    if (kind.len == 0) return null;
    for (kind) |c| if (!std.ascii.isAlphanumeric(c) and std.mem.findScalar(u8, "_.+-", c) == null) return null;
    return t;
}

/// An image attached on GitHub. Shared: `release` it.
pub const Image = struct {
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32) = .init(1),
    media_type: []const u8,
    data: []const u8,

    fn create(gpa: Allocator, media_type: []const u8, data: []const u8) Allocator.Error!*Image {
        const i = try gpa.create(Image);
        i.* = .{ .arena = .init(gpa), .media_type = "", .data = "" };
        errdefer i.release();
        i.media_type = try i.arena.allocator().dupe(u8, media_type);
        i.data = try i.arena.allocator().dupe(u8, data);
        return i;
    }

    pub fn retain(i: *Image) *Image {
        _ = i.refs.fetchAdd(1, .monotonic);
        return i;
    }

    pub fn release(i: *Image) void {
        if (i.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = i.arena.child_allocator;
        i.arena.deinit();
        gpa.destroy(i);
    }
};

/// An image, none when anyone may read it, or why not.
pub const Answer = union(enum) {
    image: *Image,
    open,
    fail: []const u8,

    /// Lets go of what `read` gave (its `.fail` is in the arena given to it).
    pub fn deinit(a: Answer) void {
        if (a == .image) a.image.release();
    }
};

const Kept = struct {
    /// Its own image and text.
    answer: Answer,
    /// Until when (ms, awake) it is not read again; an image, always.
    until: ?i64,

    fn bytes(k: Kept) usize {
        return switch (k.answer) {
            .image => |i| i.data.len,
            else => 0,
        };
    }

    fn free(k: Kept, gpa: Allocator) void {
        switch (k.answer) {
            .image => |i| i.release(),
            .fail => |t| gpa.free(t),
            .open => {},
        }
    }
};

/// One read that several may wait for.
const Reading = struct {
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32),
    done: Io.Event = .unset,
    answer: Answer = .{ .fail = NOT_READ },
    url: []const u8 = "",

    fn release(r: *Reading) void {
        if (r.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = r.arena.child_allocator;
        r.answer.deinit();
        r.arena.deinit();
        gpa.destroy(r);
    }
};

pub const Attachments = struct {
    gpa: Allocator,
    io: Io,
    tokens: Tokens,
    web: Web,
    mutex: Io.Mutex = .init,
    /// The least used first. The keys are owned.
    kept: std.array_hash_map.String(Kept) = .empty,
    bytes: usize = 0,
    reading: std.StringHashMapUnmanaged(*Reading) = .empty,
    group: Io.Group = .init,
    /// Added to the clock (tests).
    ahead_ms: i64 = 0,

    pub fn init(gpa: Allocator, io: Io, tokens: Tokens, web: Web) Attachments {
        return .{ .gpa = gpa, .io = io, .tokens = tokens, .web = web };
    }

    pub fn deinit(a: *Attachments) void {
        a.group.cancel(a.io);
        while (a.kept.count() > 0) a.dropAt(0);
        a.kept.deinit(a.gpa);
        a.reading.deinit(a.gpa);
    }

    fn now(a: *Attachments) i64 {
        const t = Io.Clock.awake.now(a.io);
        return @as(i64, @intCast(@divTrunc(t.nanoseconds, std.time.ns_per_ms))) + a.ahead_ms;
    }

    fn dropAt(a: *Attachments, i: usize) void {
        const key = a.kept.keys()[i];
        const value = a.kept.values()[i];
        a.bytes -= value.bytes();
        a.kept.orderedRemoveAt(i);
        a.gpa.free(key);
        value.free(a.gpa);
    }

    /// Keeps `answer` of `url`, as used now.
    fn keep(a: *Attachments, url: []const u8, answer: Answer) Allocator.Error!void {
        const until: ?i64 = switch (answer) {
            .image => null,
            .open => a.now() + OPEN_FOR_MS,
            .fail => a.now() + FAILED_FOR_MS,
        };
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        if (a.kept.getIndex(url)) |i| a.dropAt(i);
        const own: Answer = switch (answer) {
            .image => |i| .{ .image = i.retain() },
            .open => .open,
            .fail => |t| .{ .fail = try a.gpa.dupe(u8, t) },
        };
        const value: Kept = .{ .answer = own, .until = until };
        errdefer value.free(a.gpa);
        const key = try a.gpa.dupe(u8, url);
        errdefer a.gpa.free(key);
        try a.kept.put(a.gpa, key, value);
        a.bytes += value.bytes();
        while (a.kept.count() > 1 and (a.bytes > KEEP_BYTES or a.kept.count() > KEEP_COUNT)) a.dropAt(0);
    }

    /// What is known of `url`, which is used now. Called with the mutex held.
    fn knownHeld(a: *Attachments, arena: Allocator, url: []const u8) Allocator.Error!?Answer {
        const i = a.kept.getIndex(url) orelse return null;
        const value = a.kept.values()[i];
        if (value.until) |t| if (t <= a.now()) {
            a.dropAt(i);
            return null;
        };
        // To the end: the most recently used.
        const key = a.kept.keys()[i];
        a.kept.orderedRemoveAt(i);
        a.kept.putAssumeCapacity(key, value);
        return try give(arena, value.answer);
    }

    fn give(arena: Allocator, answer: Answer) Allocator.Error!Answer {
        return switch (answer) {
            .image => |i| .{ .image = i.retain() },
            .open => .open,
            .fail => |t| .{ .fail = try arena.dupe(u8, t) },
        };
    }

    fn known(a: *Attachments, arena: Allocator, url: []const u8) Allocator.Error!?Answer {
        a.mutex.lockUncancelable(a.io);
        defer a.mutex.unlock(a.io);
        return a.knownHeld(arena, url);
    }

    /// As if the image at `url` had been read (for the tests).
    pub fn knownImage(a: *Attachments, url: []const u8, media_type: []const u8, data: []const u8) Allocator.Error!void {
        const image = try Image.create(a.gpa, media_type, data);
        defer image.release();
        try a.keep(url, .{ .image = image });
    }

    /// The image at `url`: none when anyone may read it there. The same URL asked meanwhile is read once. `deinit` the
    /// answer.
    pub fn read(a: *Attachments, arena: Allocator, url: []const u8) (Allocator.Error || Io.Cancelable)!Answer {
        if (!isAttachment(url)) return .{ .fail = NOT_AN_ATTACHMENT };
        const reading = blk: {
            a.mutex.lockUncancelable(a.io);
            defer a.mutex.unlock(a.io);
            if (try a.knownHeld(arena, url)) |answer| return answer;
            if (a.reading.get(url)) |r| {
                _ = r.refs.fetchAdd(1, .monotonic);
                break :blk r;
            }
            const r = try a.gpa.create(Reading);
            // Who asks, the task, and the map.
            r.* = .{ .arena = .init(a.gpa), .refs = .init(1) };
            errdefer r.release();
            r.url = try r.arena.allocator().dupe(u8, url);
            try a.reading.put(a.gpa, r.url, r);
            _ = r.refs.fetchAdd(2, .monotonic);
            // On a task of its own: it goes on when who asked first is gone.
            a.group.concurrent(a.io, land, .{ a, r }) catch {
                _ = a.reading.remove(r.url);
                r.release();
                r.release();
                r.done.set(a.io);
            };
            break :blk r;
        };
        defer reading.release();
        try reading.done.wait(a.io);
        return give(arena, reading.answer);
    }

    fn land(a: *Attachments, r: *Reading) void {
        defer r.release();
        r.answer = a.readFromGitHub(r.arena.allocator(), r.url) catch .{ .fail = NOT_READ };
        a.keep(r.url, r.answer) catch {};
        {
            a.mutex.lockUncancelable(a.io);
            defer a.mutex.unlock(a.io);
            if (a.reading.remove(r.url)) r.release();
        }
        r.done.set(a.io);
    }

    fn get(a: *Attachments, arena: Allocator, url: []const u8, token: ?[]const u8, start: Io.Timestamp) Web.Got {
        const left = TIMEOUT_MS - start.untilNow(a.io, .awake).toMilliseconds();
        if (left <= 0) return .{ .fail = NOT_READ };
        return a.web.get(a.web.ctx, arena, a.io, url, token, .fromMilliseconds(left));
    }

    fn readFromGitHub(a: *Attachments, arena: Allocator, url: []const u8) Allocator.Error!Answer {
        const start = Io.Clock.awake.now(a.io);
        const open = switch (a.get(arena, url, null, start)) {
            .reply => |r| r,
            .fail => |why| return .{ .fail = why },
        };
        if (isRedirect(open.status)) return .open;
        if (open.status != 404) return .{ .fail = try refused(arena, open.status) };
        const said = a.tokens.token(a.tokens.ctx, arena) orelse return .{ .fail = NO_TOKEN };
        const token = std.mem.trim(u8, said, " \t\r\n\x0b\x0c");
        if (token.len == 0) return .{ .fail = NO_TOKEN };
        var reply = switch (a.get(arena, url, token, start)) {
            .reply => |r| r,
            .fail => |why| return .{ .fail = why },
        };
        if (!isRedirect(reply.status)) return .{ .fail = try refused(arena, reply.status) };
        for (0..REDIRECTS) |_| {
            const to = reply.location orelse return .{ .fail = try refused(arena, reply.status) };
            if (!std.mem.startsWith(u8, to, "https://")) return .{ .fail = NOT_HTTPS };
            reply = switch (a.get(arena, to, null, start)) {
                .reply => |r| r,
                .fail => |why| return .{ .fail = why },
            };
            if (!isRedirect(reply.status)) break;
        }
        if (reply.status != 200) return .{ .fail = try refused(arena, reply.status) };
        const media_type = try imageType(arena, reply.media_type) orelse return .{ .fail = NOT_AN_IMAGE };
        if (reply.body.len > IMAGE_BYTES) return .{ .fail = TOO_LARGE };
        return .{ .image = try Image.create(a.gpa, media_type, reply.body) };
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

const PRIVATE = "https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
const PUBLIC = "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-00000000abcd";
const VIDEO = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000abcd";
const LARGE = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000a";
const PLAIN = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000b";
const GONE = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000c";
const SIGNED = "https://github-production-user-asset-6210df.s3.amazonaws.com/1/";
const TOKEN = "gh-token";

/// GitHub as seen from the working server: PUBLIC needs no token; what was asked, and with what token.
const Fake = struct {
    arena: std.heap.ArenaAllocator,
    asked: std.ArrayList(struct { url: []const u8, token: ?[]const u8 }) = .empty,
    token: ?[]const u8 = TOKEN ++ "\n",
    a: Attachments = undefined,

    fn init(f: *Fake) void {
        f.* = .{ .arena = .init(testing.allocator) };
        f.a = .init(testing.allocator, testing.io, .{ .ctx = f, .token = token_ }, .{ .ctx = f, .get = get });
    }

    fn deinit(f: *Fake) void {
        f.a.deinit();
        f.arena.deinit();
    }

    fn token_(ctx: *anyopaque, _: Allocator) ?[]const u8 {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        return f.token;
    }

    fn file(media_type: []const u8, body: []const u8) Web.Got {
        return .{ .reply = .{ .status = 200, .media_type = media_type, .body = body } };
    }

    fn redirect(arena: Allocator, name: []const u8) Web.Got {
        return .{ .reply = .{ .status = 302, .location = std.mem.concat(arena, u8, &.{ SIGNED, name }) catch "" } };
    }

    fn get(ctx: *anyopaque, arena: Allocator, _: Io, url: []const u8, token: ?[]const u8, _: Io.Duration) Web.Got {
        const f: *Fake = @ptrCast(@alignCast(ctx));
        const a = f.arena.allocator();
        f.asked.append(a, .{
            .url = a.dupe(u8, url) catch "",
            .token = if (token) |t| a.dupe(u8, t) catch "" else null,
        }) catch {};
        if (std.mem.cutPrefix(u8, url, SIGNED)) |name| {
            if (std.mem.eql(u8, name, "image")) return file("image/PNG; charset=binary", "\x01\x02\x03");
            if (std.mem.eql(u8, name, "video")) return file("video/mp4", "\x00");
            const large = arena.alloc(u8, IMAGE_BYTES + 1) catch return .{ .fail = NOT_READ };
            @memset(large, 0);
            return file("image/png", large);
        }
        const eql = std.mem.eql;
        if (eql(u8, url, PUBLIC)) return redirect(arena, "image");
        if (eql(u8, url, PLAIN) and token != null) return .{ .reply = .{ .status = 302, .location = "http://example.com/a.png" } };
        const name: []const u8 = if (eql(u8, url, PRIVATE)) "image" else if (eql(u8, url, VIDEO)) "video" else if (eql(u8, url, LARGE)) "large" else "";
        if (token != null and name.len != 0) return redirect(arena, name);
        return .{ .reply = .{ .status = 404 } };
    }

    fn takeAsked(f: *Fake) usize {
        const n = f.asked.items.len;
        f.asked.clearRetainingCapacity();
        return n;
    }

    fn read(f: *Fake, url: []const u8) !Answer {
        return f.a.read(f.arena.allocator(), url);
    }

    fn fails(f: *Fake, url: []const u8, why: []const u8) !void {
        const got = try f.read(url);
        defer got.deinit();
        try testing.expectEqualStrings(why, got.fail);
    }
};

test "an image only those signed in see is read with ghs token sent once to github" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    const got = try f.read(PRIVATE);
    defer got.deinit();
    try testing.expectEqualStrings("image/png", got.image.media_type);
    try testing.expectEqualSlices(u8, "\x01\x02\x03", got.image.data);
    try testing.expectEqual(3, f.asked.items.len);
    try testing.expectEqualStrings(PRIVATE, f.asked.items[0].url);
    try testing.expectEqual(null, f.asked.items[0].token);
    try testing.expectEqualStrings(PRIVATE, f.asked.items[1].url);
    try testing.expectEqualStrings(TOKEN, f.asked.items[1].token.?);
    try testing.expectEqualStrings(SIGNED ++ "image", f.asked.items[2].url);
    try testing.expectEqual(null, f.asked.items[2].token);
    _ = f.takeAsked();
    // Kept: the next asks reach nobody.
    const again = try f.read(PRIVATE);
    defer again.deinit();
    try testing.expectEqual(got.image, again.image);
    try testing.expectEqual(0, f.takeAsked());
}

test "an image anyone may read is none without asking gh and is not asked again" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    f.token = null;
    try testing.expectEqual(.open, std.meta.activeTag(try f.read(PUBLIC)));
    try testing.expectEqual(.open, std.meta.activeTag(try f.read(PUBLIC)));
    try testing.expectEqual(1, f.takeAsked());
}

test "any other url fails without asking anyone" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    const id = "6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
    for ([_][]const u8{
        "https://example.com/a.png",
        "http://github.com/user-attachments/assets/" ++ id,
        "https://github.com.example.com/user-attachments/assets/" ++ id,
        "https://x@github.com/user-attachments/assets/" ++ id,
        PRIVATE ++ "?a=1",
        PRIVATE ++ "/../../x",
        PRIVATE ++ "\n",
        " " ++ PRIVATE,
        "https://github.com/user-attachments/files/1/a.png",
    }) |url| try f.fails(url, NOT_AN_ATTACHMENT);
    try testing.expectEqual(0, f.takeAsked());
}

test "what is too large no image not over https or not there fails and is not asked again" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    for ([_]struct { url: []const u8, why: []const u8, asked: usize }{
        .{ .url = LARGE, .why = TOO_LARGE, .asked = 3 },
        .{ .url = VIDEO, .why = NOT_AN_IMAGE, .asked = 3 },
        .{ .url = PLAIN, .why = NOT_HTTPS, .asked = 2 },
        .{ .url = GONE, .why = "GitHub がこの画像を返しませんでした（HTTP 404）。", .asked = 2 },
    }) |c| {
        try f.fails(c.url, c.why);
        try testing.expectEqual(c.asked, f.takeAsked());
        try f.fails(c.url, c.why);
        try testing.expectEqual(0, f.takeAsked());
    }
}

test "what failed is asked again after a minute and what anyone reads after an hour" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    const arena = f.arena.allocator();
    try f.a.keep(GONE, .{ .fail = "no" });
    try f.a.keep(PUBLIC, .open);
    f.a.ahead_ms += 59_000;
    try testing.expectEqualStrings("no", (try f.a.known(arena, GONE)).?.fail);
    f.a.ahead_ms += 2_000;
    try testing.expectEqual(null, try f.a.known(arena, GONE));
    try testing.expect(try f.a.known(arena, PUBLIC) != null);
    f.a.ahead_ms += 60 * 60 * 1000;
    try testing.expectEqual(null, try f.a.known(arena, PUBLIC));
    try testing.expectEqual(0, f.takeAsked());
}

test "what is kept is 32 mb at most the least used let go first" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    const data = try f.arena.allocator().alloc(u8, IMAGE_BYTES);
    @memset(data, 0);
    for ([_][]const u8{ "1", "2", "3", "4" }) |url| try f.a.knownImage(url, "image/png", data);
    const has = struct {
        fn has(x: *Fake, url: []const u8) !bool {
            const got = try x.a.known(x.arena.allocator(), url) orelse return false;
            got.deinit();
            return true;
        }
    }.has;
    // Used again: "2" is now the least used.
    try testing.expect(try has(&f, "1"));
    try f.a.knownImage("5", "image/png", data);
    try testing.expect(!try has(&f, "2"));
    for ([_][]const u8{ "1", "3", "4", "5" }) |url| try testing.expect(try has(&f, url));
}

test "the same url asked at once is read once" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    var other: std.heap.ArenaAllocator = .init(testing.allocator);
    defer other.deinit();
    var second = try testing.io.concurrent(Attachments.read, .{ &f.a, other.allocator(), @as([]const u8, PRIVATE) });
    const x = try f.read(PRIVATE);
    defer x.deinit();
    const y = try second.await(testing.io);
    defer y.deinit();
    try testing.expectEqual(x.image, y.image);
    try testing.expectEqual(3, f.takeAsked());
}

test "without ghs token it fails and says nothing of what gh said" {
    var f: Fake = undefined;
    f.init();
    defer f.deinit();
    f.token = null;
    try f.fails(PRIVATE, NO_TOKEN);
    try testing.expectEqual(1, f.takeAsked());
}

/// A server that answers each connection with `answer`, and gives what it was asked.
const Server = struct {
    server: Io.net.Server,
    url: []const u8,

    fn init(arena: Allocator) !Server {
        const address: Io.net.IpAddress = .{ .ip4 = .loopback(0) };
        const server = try address.listen(testing.io, .{});
        return .{ .server = server, .url = try std.fmt.allocPrint(arena, "http://127.0.0.1:{d}/a", .{server.socket.address.getPort()}) };
    }

    fn serve(s: *Server, arena: Allocator, answer: []const u8, asked: *[]const u8) void {
        const io = testing.io;
        var stream = s.server.accept(io) catch return;
        defer stream.close(io);
        var in: [8192]u8 = undefined;
        var reader = stream.reader(io, &in);
        var got: std.ArrayList(u8) = .empty;
        while (std.mem.find(u8, got.items, "\r\n\r\n") == null) {
            const bytes = reader.interface.peekGreedy(1) catch break;
            got.appendSlice(arena, bytes) catch break;
            reader.interface.toss(bytes.len);
        }
        asked.* = std.ascii.allocLowerString(arena, got.items) catch "";
        var out: [4096]u8 = undefined;
        var writer = stream.writer(io, &out);
        // The client may leave before the end of a body that is too large.
        writer.interface.writeAll(answer) catch return;
        writer.interface.flush() catch return;
    }

    fn ask(s: *Server, h: *Http, arena: Allocator, answer: []const u8, token: ?[]const u8, asked: *[]const u8) !Web.Got {
        var serving = try testing.io.concurrent(serve, .{ s, arena, answer, asked });
        const w = h.web();
        const got = w.get(w.ctx, arena, testing.io, s.url, token, .fromSeconds(10));
        serving.await(testing.io);
        return got;
    }
};

test "a redirect is given and not followed and the token goes in one header" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var s: Server = try .init(arena);
    defer s.server.deinit(testing.io);
    var h: Http = .{ .ca = null, .https_only = false, .user_agent = "gasho-daemon/0" };
    const answer = "HTTP/1.1 302 Found\r\nLocation: https://example.com/a?sig=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    var asked: []const u8 = "";
    const r = (try s.ask(&h, arena, answer, "t0ken", &asked)).reply;
    try testing.expectEqual(302, r.status);
    try testing.expectEqualStrings("https://example.com/a?sig=1", r.location.?);
    try testing.expect(std.mem.find(u8, asked, "\r\nauthorization: token t0ken\r\n") != null);
    _ = try s.ask(&h, arena, answer, null, &asked);
    try testing.expect(std.mem.find(u8, asked, "authorization") == null);
}

test "a body is read up to the most an image may be" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var s: Server = try .init(arena);
    defer s.server.deinit(testing.io);
    var h: Http = .{ .ca = null, .https_only = false, .user_agent = "gasho-daemon/0" };
    const head = "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n";
    var asked: []const u8 = "";
    for ([_]usize{ IMAGE_BYTES, IMAGE_BYTES + 100 }) |n| {
        const answer = try arena.alloc(u8, head.len + n);
        @memset(answer, 7);
        @memcpy(answer[0..head.len], head);
        const got = try s.ask(&h, arena, answer, null, &asked);
        if (n == IMAGE_BYTES) {
            try testing.expectEqualStrings("image/png", got.reply.media_type.?);
            try testing.expectEqual(IMAGE_BYTES, got.reply.body.len);
        } else try testing.expectEqualStrings(TOO_LARGE, got.fail);
    }
}

test "gasho daemons own asks nobody without https" {
    var arena_state: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena_state.deinit();
    var h: Http = .{ .ca = null, .user_agent = "gasho-daemon/0" };
    const w = h.web();
    const got = w.get(w.ctx, arena_state.allocator(), testing.io, "http://127.0.0.1:1/a?sig=1", "t0ken", .fromSeconds(10));
    try testing.expectEqualStrings(NOT_READ, got.fail);
}
