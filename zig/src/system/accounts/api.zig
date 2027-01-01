// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The API connections (accounts/api.rs, 4rtofl/Gasho.Epic#715): an account of Claude Code that reaches an
//! Anthropic-compatible API at a URL with an API key, instead of a claude.ai login.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const js = @import("../../base/js.zig");
const util = @import("../../base/util.zig");
const Why = @import("../../base/why.zig").Why;

pub const MAX_NAME: usize = 64;
pub const MAX_MODEL: usize = 200;
const MAX_URL: usize = 2048;
const MAX_KEY: usize = 4096;
pub const MAX_CONTEXT_TOKENS: u64 = 100_000_000;

/// The logins gasho-daemon's own environment may hold, which a process for an API connection must not take.
pub const OTHER_LOGINS = [2][]const u8{ "ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN" };

pub fn isApiEnv(env: []const util.EnvVar) bool {
    for (env) |v| if (std.mem.eql(u8, v[0], "ANTHROPIC_BASE_URL")) return true;
    return false;
}

/// What accounts.json keeps of an API connection: all but its key.
pub const ApiConn = struct {
    name: []const u8,
    url: []const u8,
    model: []const u8,
    context_tokens: ?u64 = null,

    /// Checks what was given to add one, as it is kept. What is returned is in `a`.
    pub fn checked(
        a: Allocator,
        name: []const u8,
        url: []const u8,
        model: []const u8,
        context_tokens: ?u64,
        why: *Why,
    ) error{ Failed, OutOfMemory }!ApiConn {
        const n = textOf(a, name, MAX_NAME) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid => return why.fail(a, "名前は、制御文字を含まない 1〜{d} 文字にしてください。", .{MAX_NAME}),
        };
        const u = try urlOf(a, url, why);
        const m = textOf(a, model, MAX_MODEL) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Invalid => return why.fail(a, "モデル名は、制御文字を含まない 1〜{d} 文字にしてください。", .{MAX_MODEL}),
        };
        if (context_tokens) |t| if (t == 0 or t > MAX_CONTEXT_TOKENS) {
            return why.fail(a, "コンテキストのトークン数は、1〜{d} にしてください。", .{MAX_CONTEXT_TOKENS});
        };
        return .{ .name = n, .url = u, .model = m, .context_tokens = context_tokens };
    }

    /// Whether what a file holds can be trusted.
    pub fn isValid(c: ApiConn, a: Allocator) Allocator.Error!bool {
        var why: Why = .{};
        const x = ApiConn.checked(a, c.name, c.url, c.model, c.context_tokens, &why) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Failed => return false,
        };
        return std.mem.eql(u8, x.name, c.name) and std.mem.eql(u8, x.url, c.url) and
            std.mem.eql(u8, x.model, c.model) and x.context_tokens == c.context_tokens;
    }

    /// What its sessions run with besides CLAUDE_CONFIG_DIR.
    pub fn env(c: ApiConn, a: Allocator, key: []const u8) Allocator.Error![]util.EnvVar {
        var out: std.ArrayList(util.EnvVar) = .empty;
        try out.append(a, .{ "ANTHROPIC_BASE_URL", c.url });
        try out.append(a, .{ "ANTHROPIC_AUTH_TOKEN", key });
        for ([_][]const u8{
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
        }) |k| try out.append(a, .{ k, c.model });
        if (c.context_tokens) |n| {
            const t = try std.fmt.allocPrint(a, "{d}", .{n});
            try out.append(a, .{ "CLAUDE_CODE_MAX_CONTEXT_TOKENS", t });
            try out.append(a, .{ "CLAUDE_CODE_AUTO_COMPACT_WINDOW", t });
        }
        return out.toOwnedSlice(a);
    }
};

/// Whether a character is a control one (Unicode's category Cc).
pub fn isControl(c: u21) bool {
    return c < 0x20 or (c >= 0x7f and c <= 0x9f);
}

/// A name or a model: trimmed, 1 to `max` characters, without control characters.
fn textOf(a: Allocator, text: []const u8, max: usize) error{ Invalid, OutOfMemory }![]const u8 {
    const t = js.trim(text);
    var view = std.unicode.Utf8View.init(t) catch return error.Invalid;
    var it = view.iterator();
    var n: usize = 0;
    while (it.nextCodepoint()) |c| {
        if (isControl(c)) return error.Invalid;
        n += 1;
    }
    if (n < 1 or n > max) return error.Invalid;
    return a.dupe(u8, t);
}

/// An API key as read from a file or standard input: without the line's end, and nothing but visible characters.
pub fn keyOf(a: Allocator, text: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    const k = js.trim(text);
    const ok = ok: {
        if (k.len == 0 or k.len > MAX_KEY) break :ok false;
        var view = std.unicode.Utf8View.init(k) catch break :ok false;
        var it = view.iterator();
        while (it.nextCodepoint()) |c| {
            if (isControl(c) or isSpace(c)) break :ok false;
        }
        break :ok true;
    };
    if (!ok) return why.fail(a, "API キーは、空白と制御文字を含まない 1〜{d} バイトの 1 行にしてください。", .{MAX_KEY});
    return a.dupe(u8, k);
}

/// char::is_whitespace.
pub fn isSpace(c: u21) bool {
    return switch (c) {
        0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
        else => false,
    };
}

/// A URL its sessions may send the key to: https, or http to this machine, a private address or a Tailscale address.
pub fn urlOf(a: Allocator, given: []const u8, why: *Why) error{ Failed, OutOfMemory }![]const u8 {
    const url = js.trim(given);
    const bad = "URL が正しくありません。";
    var spaced = url.len > MAX_URL;
    if (!spaced) {
        var view = std.unicode.Utf8View.init(url) catch return why.fail(a, "{s}", .{bad});
        var it = view.iterator();
        while (it.nextCodepoint()) |c| if (isControl(c) or isSpace(c)) {
            spaced = true;
        };
    }
    if (spaced) return why.fail(a, "{s}", .{bad});
    var https = false;
    const rest = if (std.mem.startsWith(u8, url, "https://")) r: {
        https = true;
        break :r url[8..];
    } else if (std.mem.startsWith(u8, url, "http://"))
        url[7..]
    else
        return why.fail(a, "URL は https:// か http:// で始めてください。", .{});
    const end = std.mem.indexOfAny(u8, rest, "/?#") orelse rest.len;
    const authority = rest[0..end];
    if (std.mem.findScalar(u8, authority, '@') != null) return why.fail(a, "ユーザー名やパスワードを含む URL は使えません。", .{});
    const host = try hostOf(a, authority) orelse return why.fail(a, "{s}", .{bad});
    if (!https and !isNear(host)) return why.fail(a, "http の URL は、このマシン・プライベートアドレス・Tailscale のアドレスだけに使えます。ほかは https にしてください。", .{});
    return a.dupe(u8, url);
}

/// The host of `host[:port]` (an IPv6 address in brackets), in lowercase.
fn hostOf(a: Allocator, authority: []const u8) Allocator.Error!?[]const u8 {
    var host: []const u8 = undefined;
    var port: ?[]const u8 = null;
    if (std.mem.startsWith(u8, authority, "[")) {
        const r = authority[1..];
        const end = std.mem.findScalar(u8, r, ']') orelse return null;
        host = r[0..end];
        const after = r[end + 1 ..];
        if (std.mem.startsWith(u8, after, ":")) port = after[1..];
    } else if (std.mem.findScalarLast(u8, authority, ':')) |i| {
        host = authority[0..i];
        port = authority[i + 1 ..];
    } else host = authority;
    if (port) |p| {
        if (p.len == 0 or p.len > 5) return null;
        for (p) |b| if (!std.ascii.isDigit(b)) return null;
    }
    const lower = try std.ascii.allocLowerString(a, host);
    if (lower.len == 0) return null;
    if (parseV4(lower) != null or parseV6(lower) != null) return lower;
    for (lower) |b| if (!std.ascii.isAlphanumeric(b) and b != '-' and b != '.') return null;
    return lower;
}

/// Four decimal numbers without leading zeros, as Rust's Ipv4Addr reads them.
fn parseV4(s: []const u8) ?[4]u8 {
    var out: [4]u8 = undefined;
    var it = std.mem.splitScalar(u8, s, '.');
    var n: usize = 0;
    while (it.next()) |p| : (n += 1) {
        if (n == 4 or p.len == 0 or p.len > 3 or (p.len > 1 and p[0] == '0')) return null;
        for (p) |b| if (!std.ascii.isDigit(b)) return null;
        out[n] = std.fmt.parseInt(u8, p, 10) catch return null;
    }
    return if (n == 4) out else null;
}

fn parseV6(s: []const u8) ?[16]u8 {
    if (std.mem.findScalar(u8, s, '%') != null) return null;
    const x = std.Io.net.Ip6Address.parse(s, 0) catch return null;
    return x.bytes;
}

/// This machine, a private address, or one of Tailscale's.
fn isNear(host: []const u8) bool {
    if (std.mem.eql(u8, host, "localhost") or std.mem.endsWith(u8, host, ".localhost") or std.mem.endsWith(u8, host, ".ts.net")) return true;
    if (parseV4(host)) |v| return nearV4(v);
    if (parseV6(host)) |v| {
        // ::ffff:a.b.c.d
        if (std.mem.allEqual(u8, v[0..10], 0) and v[10] == 0xff and v[11] == 0xff) return nearV4(v[12..16].*);
        var localhost6: [16]u8 = @splat(0);
        localhost6[15] = 1;
        return std.mem.eql(u8, &v, &localhost6) or (v[0] & 0xfe) == 0xfc;
    }
    return false;
}

fn nearV4(o: [4]u8) bool {
    const tailscale = o[0] == 100 and (o[1] & 0xc0) == 64;
    const loopback = o[0] == 127;
    const private = o[0] == 10 or (o[0] == 172 and (o[1] & 0xf0) == 16) or (o[0] == 192 and o[1] == 168);
    return loopback or private or tailscale;
}

/// Writes the key of an API connection into a file only its owner can read, replacing what was there.
pub fn writeKey(a: Allocator, io: Io, file: []const u8, key: []const u8) !void {
    if (std.fs.path.dirname(file)) |dir| try fs.makeDirs(io, dir, 0o700);
    try fs.writePrivate(io, file, try std.fmt.allocPrint(a, "{s}\n", .{key}));
    // One left there keeps its mode when opened.
    try fs.setMode(io, file, 0o600);
}

/// The key kept in `file`.
pub fn readKey(a: Allocator, io: Io, file: []const u8) ?[]const u8 {
    const text = fs.readText(a, io, file) catch return null;
    var why: Why = .{};
    return keyOf(a, text, &why) catch null;
}
