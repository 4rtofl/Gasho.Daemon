// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The addresses a tab may open (browser/address.rs): http and https, nothing else. What is asked for is read here as
//! Chromium reads it (the url crate, through the shim, follows the same standard), and what Chromium is told to open
//! is what this wrote. Where a page goes by itself is held in Chromium (tab.zig: blocked).

const std = @import("std");
const Allocator = std.mem.Allocator;
const protocol = @import("../../proto/protocol.zig");

const Kind = protocol.BrowserPageErrorKind;

extern fn gs_url_parse(ptr: [*]const u8, len: usize, out_len: *usize) ?[*]u8;
extern fn gs_free(ptr: [*]u8, len: usize) void;

/// The most characters of an address.
pub const limit = 8192;
/// The most bytes of an address that an app is told: those of all of a session's tabs go in one message (written). More
/// than `limit`, so that one that was cut is never opened in place of the whole.
const told_limit = 40_000;

pub const only_web = "開けるのは、http か https のアドレスだけです。";

/// The bytes of a character in the JSON that the Gasho server writes, or a little more.
pub fn writtenChar(c: u21) usize {
    return switch (c) {
        '"', '\\' => 2,
        0...0x1f, 0x2028, 0x2029 => 6,
        else => std.unicode.utf8CodepointSequenceLength(c) catch 3,
    };
}

/// The bytes of `s` in the JSON that the Gasho server writes, or a little more: it passes on no message of more than
/// 1 MB (Gasho.Hub's go/internal/relay/browser.go), and the app would hear nothing.
pub fn written(s: []const u8) usize {
    var n: usize = 0;
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (it.nextCodepoint()) |c| n += writtenChar(c);
    return n;
}

/// `text` as Chromium is told it (in `arena`), or null when it is not opened (the person is told `only_web`).
pub fn toOpen(arena: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    var len: usize = 0;
    const out = gs_url_parse(text.ptr, text.len, &len) orelse return null;
    defer gs_free(out, len);
    const u = out[0..len];
    if (!isWeb(u) or u.len > limit) return null;
    return try arena.dupe(u8, u);
}

/// Whether `url`, as Chromium or `toOpen` writes it, is of a page a tab may show.
pub fn isWeb(url: []const u8) bool {
    return std.mem.startsWith(u8, url, "http://") or std.mem.startsWith(u8, url, "https://");
}

/// `url` as the apps are told it: a page may give itself an address of 2 MB. "…" at its end: there was more.
pub fn told(arena: Allocator, url: []const u8) Allocator.Error![]const u8 {
    var bytes: usize = 0;
    var it: std.unicode.Utf8Iterator = .{ .bytes = url, .i = 0 };
    while (true) {
        const at = it.i;
        const c = it.nextCodepoint() orelse break;
        bytes += writtenChar(c);
        if (bytes > told_limit) return std.fmt.allocPrint(arena, "{s}…", .{url[0..at]});
    }
    return arena.dupe(u8, url);
}

pub const Why = struct { kind: Kind, text: []const u8 };

/// Why a page did not open, from Chromium's name for it (`net::ERR_…`): its kind, and what the person is told. The
/// text is in `arena` or constant.
pub fn why(arena: Allocator, net: []const u8) Allocator.Error!Why {
    var name = net;
    while (std.mem.startsWith(u8, name, "net::")) name = name["net::".len..];
    while (std.mem.startsWith(u8, name, "ERR_")) name = name["ERR_".len..];
    const has = struct {
        fn f(n: []const u8, parts: []const []const u8) bool {
            for (parts) |p| if (std.mem.indexOf(u8, n, p) != null) return true;
            return false;
        }
    }.f;
    if (has(name, &.{"TIMED_OUT"})) return .{ .kind = .timeout, .text = "時間内に答えがありませんでした。" };
    if (has(name, &.{ "NAME_NOT_RESOLVED", "NAME_RESOLUTION", "DNS_" }))
        return .{ .kind = .dns, .text = "アドレスの名前が見つかりません。つづりを確かめてください。" };
    if (has(name, &.{ "CERT_", "SSL_" }))
        return .{ .kind = .tls, .text = try std.fmt.allocPrint(arena, "証明書か暗号の誤りで、つなげませんでした（{s}）。", .{name}) };
    if (has(name, &.{ "BLOCKED_BY", "UNSAFE_REDIRECT", "URL_SCHEME", "UNSAFE_PORT" }))
        return .{ .kind = .blocked, .text = try std.fmt.allocPrint(arena, "このアドレスは開けません（{s}）。", .{name}) };
    if (has(name, &.{ "CONNECTION_REFUSED", "CONNECTION_FAILED", "ADDRESS_", "INTERNET_" }))
        return .{ .kind = .refused, .text = "つながりません。サーバーが動いているか確かめてください。" };
    return .{ .kind = .failed, .text = try std.fmt.allocPrint(arena, "ページを読み込めませんでした（{s}）。", .{name}) };
}

const testing = std.testing;

// 4rtofl/Gasho.Daemon#429, 6: an address opened directly
test "only http and https are opened" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const bad = [_][]const u8{
        "file:///etc/hostname",          "FILE:///etc/hostname",
        " file:/etc/hostname",           "chrome://version",
        "chrome-extension://abc/x.html", "about:blank",
        "javascript:alert(1)",           "java\nscript:alert(1)",
        "data:text/html,hi",             "blob:http://localhost/1",
        "view-source:http://localhost/", "devtools://devtools/bundled/inspector.html",
        "ftp://localhost/",              "mailto:a@example.com",
        "localhost:3000",                "",
        "http://",                       "https://[1",
        "http://a b/",
    };
    for (bad) |b| try testing.expectEqual(@as(?[]const u8, null), try toOpen(a, b));
    const long = try std.mem.concat(a, u8, &.{ "http://localhost/", &@as([limit]u8, @splat('a')) });
    try testing.expectEqual(@as(?[]const u8, null), try toOpen(a, long));
    try testing.expectEqualStrings("http://example.com/%E6%97%A5%E6%9C%AC", (try toOpen(a, " HTTP://Example.com/日本 ")).?);
}

test "why a page did not open is told by its kind" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const cases = [_]struct { net: []const u8, kind: Kind }{
        .{ .net = "net::ERR_CONNECTION_REFUSED", .kind = .refused },
        .{ .net = "net::ERR_NAME_NOT_RESOLVED", .kind = .dns },
        .{ .net = "net::ERR_CONNECTION_TIMED_OUT", .kind = .timeout },
        .{ .net = "net::ERR_CERT_AUTHORITY_INVALID", .kind = .tls },
        .{ .net = "net::ERR_SSL_PROTOCOL_ERROR", .kind = .tls },
        .{ .net = "net::ERR_UNSAFE_REDIRECT", .kind = .blocked },
        .{ .net = "net::ERR_BLOCKED_BY_CLIENT", .kind = .blocked },
        .{ .net = "net::ERR_EMPTY_RESPONSE", .kind = .failed },
    };
    for (cases) |c| try testing.expectEqual(c.kind, (try why(arena.allocator(), c.net)).kind);
}
