// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The working server's registration with the Gasho server (daemon/src/config.rs), stored in ~/.config/gasho/daemon.json
//! (mode 0600), and the daemon's settings from the environment. Same files and same variables as the Rust version.
//!
//!     const file = try config.credentialsPath(arena);
//!     const creds = try config.loadCredentials(arena, io, file, &why);
//!     const cfg = try config.loadConfig(arena, creds, &why);
//!
//! What is returned is in `arena`.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const http = @import("../base/http.zig");
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const protocol = @import("../proto/protocol.zig");
const generated = @import("../proto/generated.zig");

const Error = error{ Failed, OutOfMemory };

pub const Credentials = struct {
    /// Base URL of the Gasho server, e.g. http://192.168.1.10:7742
    server: []const u8,
    machine_id: []const u8,
    token: []const u8,
    name: []const u8,

    pub fn toJson(c: Credentials, arena: Allocator) Allocator.Error!json.Value {
        return json.from(arena, .{ .server = c.server, .machineId = c.machine_id, .token = c.token, .name = c.name });
    }
};

// ---- environment ------------------------------------------------------------------------------------------------

/// `std::env::var`: none when the variable is not set or not UTF-8.
fn envVar(name: [:0]const u8) ?[]const u8 {
    const v = util.getenv(name) orelse return null;
    return if (std.unicode.utf8ValidateSlice(v)) v else null;
}

fn nonEmptyVar(name: [:0]const u8) ?[]const u8 {
    const v = envVar(name) orelse return null;
    return if (v.len > 0) v else null;
}

fn join(arena: Allocator, parts: []const []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(arena, parts);
}

pub fn credentialsPath(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv("GASHO_DAEMON_CONFIG")) |p| return arena.dupe(u8, p);
    return join(arena, &.{ util.homeDir(), ".config", "gasho", "daemon.json" });
}

// ---- daemon.json ----------------------------------------------------------------------------------------------------

pub fn loadCredentials(arena: Allocator, io: Io, file: []const u8, why: *Why) Error!Credentials {
    const raw = fs.readText(arena, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(
            arena,
            "{s} not found. Register this machine first: gasho-daemon register --server <url> --code <code>",
            .{file},
        ),
    };
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(arena, raw, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "{s}: {f}", .{ file, diag }),
    };
    const incomplete = "{s} is incomplete; register this machine again";
    return .{
        .server = util.nonEmpty(v, "server") orelse return why.fail(arena, incomplete, .{file}),
        .machine_id = util.nonEmpty(v, "machineId") orelse return why.fail(arena, incomplete, .{file}),
        .token = util.nonEmpty(v, "token") orelse return why.fail(arena, incomplete, .{file}),
        .name = json.Value.asString(v.get("name")) orelse "",
    };
}

/// Writes a file beside `file` and renames it over, so that a save that fails, or ends on the way, leaves the
/// registration before. Through a link, the file it links to is replaced. The errors are those of std.Io.
pub fn saveCredentials(arena: Allocator, io: Io, file: []const u8, c: Credentials) !void {
    const dir = std.fs.path.dirname(file);
    if (dir) |d| try fs.makeDirs(io, d, 0o700);
    const text = try std.mem.concat(arena, u8, &.{ try json.prettyAlloc(arena, try c.toJson(arena)), "\n" });
    // A link to a file not there yet is written through too.
    const target: []const u8 = fs.canonicalize(arena, io, file) catch target: {
        var buffer: [std.c.PATH_MAX]u8 = undefined;
        const n = Io.Dir.cwd().readLink(io, file, &buffer) catch break :target file;
        const to = buffer[0..n];
        if (to.len > 0 and to[0] == '/') break :target try arena.dupe(u8, to);
        break :target try join(arena, &.{ dir orelse "", to });
    };
    // A name of this process: `gasho-daemon register` may save while the running gasho-daemon does (move_server).
    const tmp = try fs.tmpWithPid(arena, target);
    // What a process of the same id left, with whatever mode it has.
    fs.removeQuietly(io, tmp);
    try fs.replace(io, target, tmp, text, .{ .exclusive = true, .sync = true });
}

/// Writes `server` into the registration in `file`, keeping the rest (the token and the machine id are the same on
/// the server's new port). Only when the registration there is still the one for `machine_id`.
pub fn moveServer(arena: Allocator, io: Io, file: []const u8, machine_id: []const u8, server: []const u8, why: *Why) Error!void {
    var c = try loadCredentials(arena, io, file, why);
    if (!std.mem.eql(u8, c.machine_id, machine_id)) {
        return why.fail(arena, "{s} now holds another registration", .{file});
    }
    c.server = server;
    saveCredentials(arena, io, file, c) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "{s}: {s}", .{ file, try why_mod.osError(arena, e) }),
    };
}

// ---- URLs -----------------------------------------------------------------------------------------------------------

const Split = struct { scheme: []const u8, host: []const u8 };

/// The scheme, the host (and port) of a URL, as `new URL` splits it, in lower case. Null: an invalid URL.
fn splitUrl(arena: Allocator, url: []const u8) Allocator.Error!?Split {
    const at = std.mem.find(u8, url, "://") orelse return null;
    const rest = url[at + 3 ..];
    const host = rest[0 .. std.mem.findAny(u8, rest, "/?#") orelse rest.len];
    if (host.len == 0) return null;
    return .{
        .scheme = try std.ascii.allocLowerString(arena, url[0..at]),
        .host = try std.ascii.allocLowerString(arena, host),
    };
}

/// `URL.origin`: http(s)://host[:port], without the default port.
pub fn origin(arena: Allocator, url: []const u8, why: *Why) Error![]const u8 {
    const s = try splitUrl(arena, url) orelse return why.fail(arena, "Invalid URL: {s}", .{url});
    var host = s.host;
    if (std.mem.findScalarLast(u8, host, ':')) |colon| {
        const port = host[colon + 1 ..];
        if ((std.mem.eql(u8, s.scheme, "http") and std.mem.eql(u8, port, "80")) or
            (std.mem.eql(u8, s.scheme, "https") and std.mem.eql(u8, port, "443")))
        {
            host = host[0..colon];
        }
    }
    return std.fmt.allocPrint(arena, "{s}://{s}", .{ s.scheme, host });
}

/// http(s)://host:port -> ws(s)://host:port/ws/daemon
pub fn daemonUrl(arena: Allocator, server: []const u8, why: *Why) Error![]const u8 {
    const base = try origin(arena, server, why);
    const at = std.mem.find(u8, base, "://").?;
    const ws = if (std.mem.eql(u8, base[0..at], "https")) "wss" else "ws";
    return std.fmt.allocPrint(arena, "{s}://{s}/ws/daemon", .{ ws, base[at + 3 ..] });
}

/// ws(s)://host:port/ws/daemon -> http(s)://host:port, the reverse of `daemonUrl`.
pub fn serverUrl(arena: Allocator, hub_url: []const u8, why: *Why) Error![]const u8 {
    const s = try splitUrl(arena, hub_url) orelse return why.fail(arena, "Invalid URL: {s}", .{hub_url});
    const scheme = if (std.mem.eql(u8, s.scheme, "ws")) "http" else if (std.mem.eql(u8, s.scheme, "wss")) "https" else s.scheme;
    return origin(arena, try std.fmt.allocPrint(arena, "{s}://{s}", .{ scheme, s.host }), why);
}

/// Rust's `str::parse` of an unsigned integer: digits, with "+" before them.
fn parseUnsigned(comptime T: type, s: []const u8) ?T {
    const digits = if (std.mem.startsWith(u8, s, "+")) s[1..] else s;
    if (!allDigits(digits)) return null;
    return std.fmt.parseInt(T, digits, 10) catch null;
}

fn allDigits(s: []const u8) bool {
    if (s.len == 0) return false;
    for (s) |c| if (!std.ascii.isDigit(c)) return false;
    return true;
}

/// The host of `host[:port]` as `splitUrl` gives it, an IPv6 address with its brackets and without a user name; null
/// when the port is none.
fn hostOf(authority_with_user: []const u8) ?[]const u8 {
    var authority = authority_with_user;
    if (std.mem.findScalarLast(u8, authority, '@')) |at| authority = authority[at + 1 ..];
    const end = if (std.mem.startsWith(u8, authority, "["))
        (std.mem.findScalar(u8, authority, ']') orelse return null) + 1
    else
        std.mem.findScalar(u8, authority, ':') orelse authority.len;
    const host = authority[0..end];
    const port = authority[end..];
    const port_ok = port.len == 0 or
        (port[0] == ':' and allDigits(port[1..]) and parseUnsigned(u16, port[1..]) != null);
    return if (port_ok and host.len > 0) host else null;
}

// ---- following the Gasho server ---------------------------------------------------------------------------------

/// Why a URL does not take the place of the Gasho server's by itself (`mayFollow`).
pub const NotFollowed = enum {
    /// It is no http(s) URL.
    invalid,
    /// It has a user name in it.
    user_name,
    other_host,
    /// It is http where the URL now is https.
    http,

    pub fn why(n: NotFollowed) []const u8 {
        return switch (n) {
            .invalid => "not an http(s) URL",
            .user_name => "it has a user name in it",
            .other_host => "it is on another host",
            .http => "it is http in place of https",
        };
    }
};

fn webUrl(arena: Allocator, url: []const u8) Allocator.Error!?Split {
    const s = try splitUrl(arena, url) orelse return null;
    if (!std.mem.eql(u8, s.scheme, "http") and !std.mem.eql(u8, s.scheme, "https")) return null;
    return s;
}

/// Whether the Gasho server's URL is changed from `from` to `to` without registering again (null), or why not: on the
/// same host only, to any port, and from http to https but not back (4rtofl/Gasho.Epic#1430; gasho-senju and
/// Gasho.GPUI have the same rule).
pub fn mayFollow(arena: Allocator, from: []const u8, to: []const u8) Allocator.Error!?NotFollowed {
    const f = try webUrl(arena, from) orelse return .invalid;
    const t = try webUrl(arena, to) orelse return .invalid;
    if (std.mem.findScalar(u8, t.host, '@') != null) return .user_name;
    const from_host = hostOf(f.host) orelse return .invalid;
    const to_host = hostOf(t.host) orelse return .invalid;
    if (!std.mem.eql(u8, from_host, to_host)) return .other_host;
    if (std.mem.eql(u8, f.scheme, "https") and std.mem.eql(u8, t.scheme, "http")) return .http;
    return null;
}

/// What asking `/.well-known/gasho-hub` gave.
pub const Discovery = union(enum) {
    /// The new URL of the Gasho server.
    hub: []const u8,
    /// It named none.
    no_answer: []const u8,
    /// It named `to`, or redirected there, which is not followed by itself: this machine is to be registered again.
    not_followed: struct { to: []const u8, why: NotFollowed },
};

/// `mayFollow`, with what to tell of `to`: its scheme, host and port, in visible characters alone. Null: it may.
fn follow(arena: Allocator, from: []const u8, to: []const u8) Allocator.Error!?Discovery {
    const why = try mayFollow(arena, from, to) orelse return null;
    const s: Split = try splitUrl(arena, to) orelse .{ .scheme = "", .host = "" };
    const host = if (std.mem.findScalarLast(u8, s.host, '@')) |at| s.host[at + 1 ..] else s.host;
    const full = try std.fmt.allocPrint(arena, "{s}://{s}", .{ s.scheme, host });
    var shown: std.ArrayList(u8) = .empty;
    var it: std.unicode.Utf8Iterator = .{ .bytes = try util.utf8Lossy(arena, full), .i = 0 };
    var count: usize = 0;
    while (it.nextCodepoint()) |c| {
        if (count == 200) break;
        count += 1;
        try shown.append(arena, if (c > ' ' and c < 0x7f) @intCast(c) else '?');
    }
    if (why == .invalid) {
        return .{ .no_answer = try std.fmt.allocPrint(arena, "{s}: {s}", .{ why.why(), shown.items }) };
    }
    return .{ .not_followed = .{ .to = shown.items, .why = why } };
}

fn isScheme(s: []const u8) bool {
    if (s.len == 0) return false;
    for (s) |c| if (!std.ascii.isAlphanumeric(c) and std.mem.findScalar(u8, "+-.", c) == null) return false;
    return true;
}

/// Where a redirect of `url` to `location` goes, as `new URL(location, url)` gives it.
fn redirected(arena: Allocator, url: []const u8, location: []const u8, why: *Why) Error![]const u8 {
    if (std.mem.findScalar(u8, location, ':')) |colon| {
        if (isScheme(location[0..colon])) return location;
    }
    if (std.mem.startsWith(u8, location, "//")) {
        const s = try splitUrl(arena, url) orelse return why.fail(arena, "Invalid URL: {s}", .{url});
        return std.fmt.allocPrint(arena, "{s}:{s}", .{ s.scheme, location });
    }
    const base = try origin(arena, url, why);
    if (std.mem.startsWith(u8, location, "/")) return std.fmt.allocPrint(arena, "{s}{s}", .{ base, location });
    // Beside the last part of the path.
    var rest: []const u8 = if (std.mem.find(u8, url, "://")) |at| url[at + 3 ..] else "";
    rest = rest[0 .. std.mem.findAny(u8, rest, "?#") orelse rest.len];
    const path = if (std.mem.findScalar(u8, rest, '/')) |i| rest[i..] else "/";
    const folder = path[0 .. (std.mem.findScalarLast(u8, path, '/') orelse 0) + 1];
    return std.fmt.allocPrint(arena, "{s}{s}{s}", .{ base, folder, location });
}

/// The answer to a GET: where it redirects to, if it does, and its body.
const Answer = struct {
    status: u16,
    location: ?[]const u8 = null,
    body: []const u8 = "",
};

/// Redirects followed to find the Gasho server, at most.
const max_redirects = 10;

const Network = struct {
    arena: Allocator,
    io: Io,
    until: Io.Timestamp,
    ca: *const std.crypto.Certificate.Bundle,

    fn get(n: Network, url: []const u8, why: *Why) Error!Answer {
        const left = Io.Clock.awake.now(n.io).durationTo(n.until);
        const res = http.send(n.arena, n.io, .{
            .url = url,
            .headers = &.{.{ .name = "accept", .value = "application/json" }},
            .timeout = if (left.nanoseconds > 0) left else .zero,
            // discoverWith looks at where a redirect goes before it is followed.
            .max_redirects = 0,
            .max_body = 64 * 1024,
            .ca = n.ca,
        }) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.BodyTooLarge => return why.fail(n.arena, "{s}", .{try http.errorText(n.arena, e)}),
            else => {
                // Not an answer of the server's: the task stays canceled, or the hub's loop would go on for ever.
                if (e == error.Canceled) n.io.recancel();
                return why.fail(n.arena, "fetch failed: {s}", .{try http.errorTextFor(n.arena, e, url)});
            },
        };
        return .{
            .status = res.status,
            .location = visibleHeader(res.header("location")),
            .body = if (res.ok()) res.body else "",
        };
    }
};

/// A header value that http's `to_str` takes: visible ASCII, spaces and tabs.
fn visibleHeader(value: ?[]const u8) ?[]const u8 {
    const v = value orelse return null;
    for (v) |c| if (c != '\t' and (c < 0x20 or c >= 0x7f)) return null;
    return v;
}

fn bundle(arena: Allocator, io: Io, why: *Why) Error!std.crypto.Certificate.Bundle {
    return http.bundleFromPem(arena, io, @import("embed").cacert_pem) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "the embedded certificates cannot be read: {t}", .{e}),
    };
}

/// Where `server` says the Gasho server now is: its `/.well-known/gasho-hub` answers `{"hub":"http://<host>:7742"}` once
/// the screen (gasho-web) has taken over its port (4rtofl/Gasho.Epic#4). The origin of that URL, when it may be
/// followed (`mayFollow`), or why there is none.
pub fn discoverHub(arena: Allocator, io: Io, server: []const u8) Allocator.Error!Discovery {
    var why: Why = .{};
    const ca = bundle(arena, io, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return .{ .no_answer = why.text },
    };
    const network: Network = .{
        .arena = arena,
        .io = io,
        .until = Io.Clock.awake.now(io).addDuration(.fromSeconds(5)),
        .ca = &ca,
    };
    return discoverWith(arena, server, network);
}

/// `getter.get(url, why)` gives the Answer to a GET of `url`.
fn discoverWith(arena: Allocator, server: []const u8, getter: anytype) Allocator.Error!Discovery {
    var why: Why = .{};
    return discoverSteps(arena, server, getter, &why) catch |e| switch (e) {
        error.OutOfMemory => error.OutOfMemory,
        error.Failed => .{ .no_answer = why.text },
    };
}

fn discoverSteps(arena: Allocator, server: []const u8, getter: anytype, why: *Why) Error!Discovery {
    const base = try origin(arena, server, why);
    var url = try std.fmt.allocPrint(arena, "{s}/.well-known/gasho-hub", .{base});
    for (0..max_redirects + 1) |_| {
        const answer: Answer = try getter.get(url, why);
        switch (answer.status) {
            301, 302, 303, 307, 308 => if (answer.location) |location| {
                const next = try redirected(arena, url, location, why);
                if (try follow(arena, url, next)) |refused| return refused;
                url = try arena.dupe(u8, next);
                continue;
            },
            else => {},
        }
        if (answer.status < 200 or answer.status >= 300) return why.fail(arena, "{s}: {d}", .{ url, answer.status });
        var diag: json.Diagnostic = .{};
        const v = json.parseWith(arena, answer.body, &diag) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return why.fail(arena, "not JSON: {f}", .{diag}),
        };
        const hub = json.Value.asString(v.get("hub")) orelse return why.fail(arena, "no hub in the answer", .{});
        if (try follow(arena, base, hub)) |refused| return refused;
        return .{ .hub = try origin(arena, hub, why) };
    }
    return why.fail(arena, "{s}/.well-known/gasho-hub: too many redirects", .{base});
}

// ---- http that is not encrypted -----------------------------------------------------------------------------------

/// Where an http URL goes.
const HttpTo = enum {
    /// This machine, or a Tailscale address (its own, and the names of its MagicDNS): it stays on this machine, or
    /// Tailscale encrypts it.
    kept,
    /// A private or link-local address, or a name, which does not say where it goes.
    network,
    public_address,
};

extern "c" fn inet_pton(af: c_int, src: [*:0]const u8, dst: *anyopaque) c_int;

fn v4To(a: [4]u8) HttpTo {
    if (a[0] == 127) return .kept;
    // Tailscale's 100.64.0.0/10.
    if (a[0] == 100 and a[1] & 0xc0 == 64) return .kept;
    if (a[0] == 10 or (a[0] == 172 and a[1] & 0xf0 == 16) or (a[0] == 192 and a[1] == 168)) return .network;
    if ((a[0] == 169 and a[1] == 254) or std.mem.eql(u8, &a, &.{ 0, 0, 0, 0 })) return .network;
    return .public_address;
}

fn v6To(a: [16]u8) HttpTo {
    // An IPv4 address mapped into IPv6 is that address (to_canonical).
    if (std.mem.eql(u8, a[0..12], &[_]u8{ 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff })) return v4To(a[12..16].*);
    const zeros = std.mem.allEqual(u8, a[0..15], 0);
    if (zeros and a[15] == 1) return .kept;
    // fd7a:115c:a1e0::/48.
    if (std.mem.eql(u8, a[0..6], &[_]u8{ 0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0 })) return .kept;
    if (a[0] & 0xfe == 0xfc or (a[0] == 0xfe and a[1] & 0xc0 == 0x80) or (zeros and a[15] == 0)) return .network;
    return .public_address;
}

/// Null when `server` is not http.
fn httpTo(arena: Allocator, server: []const u8) Allocator.Error!?HttpTo {
    const s = try splitUrl(arena, server) orelse return null;
    if (!std.mem.eql(u8, s.scheme, "http")) return null;
    const host = hostOf(s.host) orelse s.host;
    const address = std.mem.trimEnd(u8, std.mem.trimStart(u8, host, "["), "]");
    if (std.mem.findScalar(u8, address, 0) == null) {
        const z = try arena.dupeSentinel(u8, address, 0);
        var v4: [4]u8 = undefined;
        if (inet_pton(std.c.AF.INET, z.ptr, &v4) == 1) return v4To(v4);
        var v6: [16]u8 = undefined;
        if (std.mem.findScalar(u8, address, '%') == null and inet_pton(std.c.AF.INET6, z.ptr, &v6) == 1) return v6To(v6);
    }
    const kept = std.mem.eql(u8, host, "localhost") or std.mem.endsWith(u8, host, ".localhost") or
        std.mem.endsWith(u8, host, ".ts.net");
    return if (kept) .kept else .network;
}

/// What `register` and the log tell of a Gasho server at an http URL; null for https, this machine and Tailscale.
pub fn httpNotice(arena: Allocator, server: []const u8) Allocator.Error!?[]const u8 {
    const to = try httpTo(arena, server) orelse return null;
    if (to == .kept) return null;
    return try std.fmt.allocPrint(arena, "{s} is http: what goes between this machine and the Gasho server is not " ++
        "encrypted. Use it on a network you trust only; register a machine you take elsewhere with a Tailscale " ++
        "address or an https URL", .{server});
}

/// Whether a machine is newly registered with `server`: http to a public IP address only with `allow_http`. What is
/// registered already is not asked.
fn mayRegister(arena: Allocator, server: []const u8, allow_http: bool, why: *Why) Error!void {
    if (allow_http or try httpTo(arena, server) != .public_address) return;
    return why.fail(arena, "not registered: {s} is http to a public IP address, so the connection is not encrypted. " ++
        "Use an https URL or a Tailscale address, or add --allow-http to register with it as it is", .{server});
}

// ---- registering --------------------------------------------------------------------------------------------------

/// The registration code for `install` and `register`, when there is no --code.
pub const code_env = "GASHO_CODE";

extern "c" fn unsetenv(name: [*:0]const u8) c_int;

/// Takes the registration code out of this process's environment, so that nothing it starts gets it. An empty one is
/// none. To be called at the start of main, before any other thread runs.
pub fn takeCode(arena: Allocator) Allocator.Error!?[]const u8 {
    const code: ?[]const u8 = if (nonEmptyVar(code_env)) |c| try arena.dupe(u8, c) else null;
    _ = unsetenv(code_env);
    return code;
}

/// Exchanges a registration code for this machine's id and token. With `allow_http`, also over http to a public IP
/// address.
pub fn register(
    arena: Allocator,
    io: Io,
    server: []const u8,
    code: []const u8,
    name: []const u8,
    allow_http: bool,
    why: *Why,
) Error!Credentials {
    const base = try origin(arena, server, why);
    try mayRegister(arena, base, allow_http, why);
    const body: generated.PairRequest = .{ .code = code, .kind = .machine, .name = name };
    const text = protocol.stringify(arena, body) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Unrecognized => unreachable,
    };
    const ca = try bundle(arena, io, why);
    // ureq's words, which name the scheme.
    if (std.mem.find(u8, base, "://")) |end| {
        const scheme = base[0..end];
        if (!std.ascii.eqlIgnoreCase(scheme, "http") and !std.ascii.eqlIgnoreCase(scheme, "https"))
            return why.fail(arena, "fetch failed: bad uri: unknown scheme: {s}", .{scheme});
    }
    const res = http.send(arena, io, .{
        .method = .POST,
        .url = try std.fmt.allocPrint(arena, "{s}/api/pair", .{base}),
        .headers = &.{.{ .name = "content-type", .value = "application/json" }},
        .body = text,
        .ca = &ca,
    }) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return why.fail(arena, "fetch failed: {s}", .{try http.errorTextFor(arena, e, base)}),
    };
    var diag: json.Diagnostic = .{};
    const data: json.Value = json.parseWith(arena, res.body, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => .null,
    };
    const pair: ?generated.PairResponse = generated.PairResponse.parse(arena, data) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Invalid => null,
    };
    if (pair) |p| {
        if (p.token) |token| if (res.ok() and p.device_id.len > 0) {
            return .{
                .server = base,
                .machine_id = p.device_id,
                .token = token,
                .name = if (p.name.len == 0) name else p.name,
            };
        };
    }
    const said = json.Value.asString(data.get("error")) orelse res.canonicalReason();
    return why.fail(arena, "registration failed ({d}): {s}", .{ res.status, said });
}

// ---- the daemon's settings ----------------------------------------------------------------------------------------

/// What the daemon needs from the environment (config.ts), for the parts this version has.
pub const DaemonConfig = struct {
    hub_url: []const u8,
    /// The Gasho server in daemon.json, where the daemon asks where it went when `hub_url` does not answer as one
    /// (hub_client.rs); null when GASHO_HUB_URL names the connection.
    server: ?[]const u8,
    machine_id: []const u8,
    token: []const u8,
    hook_port: u16,
    hook_secret: ?[]const u8,
    claude_dir: []const u8,
    claude_bin: []const u8,
    /// Codex: GASHO_CODEX_BIN, or `codex` on PATH.
    codex_bin: []const u8,
    /// Antigravity CLI: GASHO_AGY_BIN, or `agy` on PATH.
    agy_bin: []const u8,
    /// Qwen Code: GASHO_QWEN_BIN, or `qwen` on PATH.
    qwen_bin: []const u8,
    /// codex-acp, which Codex's sessions run over while the setting codex-acp is on (codex_acp.rs):
    /// GASHO_CODEX_ACP_BIN, or `codex-acp` on PATH.
    codex_acp_bin: []const u8,
    /// agy's hooks file, where the hook that asks about writes outside a session's folder goes (agy_hooks.rs):
    /// GASHO_AGY_HOOKS_FILE, or ~/.gemini/config/hooks.json.
    agy_hooks_file: []const u8,
    /// The home folder whose ~/.gemini holds agy's login and conversations: Antigravity's account "home" (accounts.rs).
    agy_home: []const u8,
    /// Codex's account "home": the CODEX_HOME gasho-daemon was given, if any (else ~/.codex, which Codex takes by
    /// itself).
    codex_home: ?[]const u8,
    /// Where the saved accounts are kept (accounts.json, accounts/): the state folder when null. The mock agents keep
    /// theirs apart (mock_agents.rs).
    accounts_dir: ?[]const u8,
    /// Where the automations and their runs are kept (automations.json, …): the state folder when null. The mock agents
    /// keep theirs apart, with the sample Reactions.
    automations_dir: ?[]const u8,
    /// The folders of the automations' conversations, one per automation (reactions.rs): out of ~/.config, which can be
    /// a git repository, where Claude Code's question whether to trust a folder trusts the whole repository.
    reactions_dir: []const u8,
    poll_interval_ms: u64,
    /// Where the daemon keeps its own files; next to the registration.
    state_dir: []const u8,
    /// The daemon parts' own files, one folder per plugin: a Claude Code running there is no session.
    plugin_data_dir: []const u8,
    /// The code of the plugins' daemon parts, as the Gasho server handed it over.
    plugin_cache_dir: []const u8,
    /// False when GASHO_PLUGINS=none: no plugin's daemon part runs on this working server.
    run_plugins: bool,
    /// The GitHub CLI the daemon parts' ctx.github runs: GASHO_GH_BIN, or `gh` on PATH.
    gh_bin: []const u8,
    /// Files sent with inputs, one folder per session; Claude reads them from here.
    attachments_dir: []const u8,
    /// Given to the Claude Codes that Gasho starts as CLAUDE_CODE_TMPDIR (claude_tmp.rs).
    claude_tmp_dir: []const u8,
    /// After how long without activity the sessions started from Gasho are hibernated (ms); null when that is turned
    /// off (`GASHO_HIBERNATE=off`; hibernate.rs).
    hibernate_after_ms: ?i64,
    /// The mocks' folder while the mock agents are on (mock_agents::prepare); null with the real agents.
    mock_home: ?[]const u8,

    /// The .claude.json of "home". The mocks' "home" (mock_agents.rs) is not the person's: its .claude.json is in its
    /// folder.
    pub fn homeClaudeJson(c: DaemonConfig, arena: std.mem.Allocator) std.mem.Allocator.Error![]const u8 {
        const dir = if (c.mock_home != null) c.claude_dir else util.homeDir();
        return std.fs.path.join(arena, &.{ dir, ".claude.json" });
    }

    /// Where the saved accounts are kept: accounts_dir, else the state folder.
    pub fn accountsStateDir(c: DaemonConfig) []const u8 {
        return c.accounts_dir orelse c.state_dir;
    }

    /// Where the automations are kept: automations_dir, else the state folder.
    pub fn automationsStateDir(c: DaemonConfig) []const u8 {
        return c.automations_dir orelse c.state_dir;
    }

    /// Where the folders of the automations' conversations were kept before reactions_dir: reactions/ in the
    /// automations' folder (reactions.rs).
    pub fn oldReactionsDir(c: DaemonConfig, arena: Allocator) Allocator.Error![]const u8 {
        return join(arena, &.{ c.automationsStateDir(), "reactions" });
    }
};

/// A port given in the environment, else 7741 (`Number(env.GASHO_HOOK_PORT ?? 7741)`).
pub fn hookPort(arena: Allocator, why: *Why) Error!u16 {
    const p = envVar("GASHO_HOOK_PORT") orelse return 7741;
    return parseUnsigned(u16, rustTrim(p)) orelse why.fail(arena, "GASHO_HOOK_PORT is not a port: {s}", .{p});
}

/// str::trim (Unicode White_Space).
fn rustTrim(s: []const u8) []const u8 {
    var view: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    var start: ?usize = null;
    var end: usize = 0;
    while (true) {
        const at = view.i;
        const c = view.nextCodepoint() orelse break;
        const white = switch (c) {
            0x09...0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000...0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000 => true,
            else => false,
        };
        if (!white) {
            if (start == null) start = at;
            end = view.i;
        }
    }
    return s[start orelse return "" .. end];
}

fn envOr(arena: Allocator, name: [:0]const u8, fallback: []const u8) Allocator.Error![]const u8 {
    return arena.dupe(u8, envVar(name) orelse fallback);
}

fn nonEmptyOr(arena: Allocator, name: [:0]const u8, fallback: []const u8) Allocator.Error![]const u8 {
    return arena.dupe(u8, nonEmptyVar(name) orelse fallback);
}

fn xdg(arena: Allocator, name: [:0]const u8, fallback: []const []const u8) Allocator.Error![]const u8 {
    if (nonEmptyVar(name)) |v| return arena.dupe(u8, v);
    var path = try arena.dupe(u8, util.homeDir());
    for (fallback) |part| path = @constCast(try join(arena, &.{ path, part }));
    return path;
}

/// agy_hooks.rs `default_file`: GASHO_AGY_HOOKS_FILE, else agy's global one.
fn agyHooksFile(arena: Allocator) Allocator.Error![]const u8 {
    if (util.getenv("GASHO_AGY_HOOKS_FILE")) |f| if (f.len > 0) return arena.dupe(u8, f);
    return join(arena, &.{ util.homeDir(), ".gemini", "config", "hooks.json" });
}

/// claude_tmp.rs `claude_tmp_root`: a folder of its own for each state folder.
fn claudeTmpRoot(arena: Allocator, state_dir: []const u8, chosen: ?[]const u8, cache_home: ?[]const u8) Allocator.Error![]const u8 {
    const base = base: {
        if (chosen) |c| if (std.mem.startsWith(u8, c, "/")) break :base c;
        const cache = if (cache_home != null and cache_home.?.len > 0)
            cache_home.?
        else
            try join(arena, &.{ util.homeDir(), ".cache" });
        break :base try join(arena, &.{ cache, "gasho", "claude-tmp" });
    };
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(try util.utf8Lossy(arena, try util.resolve(arena, state_dir)), &digest, .{});
    const hex = std.fmt.bytesToHex(digest[0..6].*, .lower);
    return join(arena, &.{ base, &hex });
}

/// hibernate.rs `hibernate_after_ms`.
fn hibernateAfterMs(hibernate: ?[]const u8, after_minutes: ?[]const u8) ?i64 {
    if (hibernate) |h| if (std.ascii.eqlIgnoreCase(rustTrim(h), "off")) return null;
    const asked: ?f64 = asked: {
        const r = rustTrim(after_minutes orelse break :asked null);
        // Zig also reads hexadecimal and "_", which Rust does not.
        if (r.len == 0 or std.mem.findAny(u8, r, "_xX") != null) break :asked null;
        const n = std.fmt.parseFloat(f64, r) catch break :asked null;
        break :asked if (std.math.isFinite(n)) n else null;
    };
    const minutes: f64 = if (asked) |a| @max(a, 60.0) else 90.0;
    return std.math.lossyCast(i64, @round(minutes * 60_000.0));
}

pub fn loadConfig(arena: Allocator, creds: Credentials, why: *Why) Error!DaemonConfig {
    const state_dir: []const u8 = std.fs.path.dirname(try credentialsPath(arena)) orelse "";
    var hub_url: []const u8 = undefined;
    var server: ?[]const u8 = null;
    if (envVar("GASHO_HUB_URL")) |u| {
        hub_url = try arena.dupe(u8, u);
    } else {
        hub_url = try daemonUrl(arena, creds.server, why);
        server = creds.server;
    }
    const poll: ?u64 = if (envVar("GASHO_POLL_MS")) |v| parseUnsigned(u64, rustTrim(v)) else null;
    const data = try xdg(arena, "XDG_DATA_HOME", &.{ ".local", "share" });
    const cache = try xdg(arena, "XDG_CACHE_HOME", &.{".cache"});
    return .{
        .hub_url = hub_url,
        .server = server,
        .machine_id = creds.machine_id,
        .token = creds.token,
        .hook_port = try hookPort(arena, why),
        .hook_secret = if (nonEmptyVar("GASHO_HOOK_SECRET")) |s| try arena.dupe(u8, s) else null,
        .claude_dir = if (util.getenv("GASHO_CLAUDE_DIR")) |d| try arena.dupe(u8, d) else try join(arena, &.{ util.homeDir(), ".claude" }),
        .claude_bin = try envOr(arena, "GASHO_CLAUDE_BIN", "claude"),
        .codex_bin = try nonEmptyOr(arena, "GASHO_CODEX_BIN", "codex"),
        .agy_bin = try nonEmptyOr(arena, "GASHO_AGY_BIN", "agy"),
        .qwen_bin = try nonEmptyOr(arena, "GASHO_QWEN_BIN", "qwen"),
        .codex_acp_bin = try nonEmptyOr(arena, "GASHO_CODEX_ACP_BIN", "codex-acp"),
        .agy_hooks_file = try agyHooksFile(arena),
        .agy_home = try arena.dupe(u8, util.homeDir()),
        .codex_home = if (util.getenv("CODEX_HOME")) |h| (if (h.len > 0) try arena.dupe(u8, h) else null) else null,
        .accounts_dir = null,
        .automations_dir = null,
        .reactions_dir = try join(arena, &.{ data, "gasho", "reactions" }),
        .poll_interval_ms = if (poll != null and poll.? > 0) poll.? else 3000,
        .plugin_data_dir = try join(arena, &.{ data, "gasho", "plugin-data" }),
        .plugin_cache_dir = try join(arena, &.{ cache, "gasho", "daemon-plugins" }),
        .run_plugins = if (envVar("GASHO_PLUGINS")) |v| !std.mem.eql(u8, v, "none") else true,
        .gh_bin = try envOr(arena, "GASHO_GH_BIN", "gh"),
        .attachments_dir = try join(arena, &.{ data, "gasho", "attachments" }),
        .claude_tmp_dir = try claudeTmpRoot(arena, state_dir, envVar("GASHO_CLAUDE_TMPDIR"), envVar("XDG_CACHE_HOME")),
        .hibernate_after_ms = hibernateAfterMs(envVar("GASHO_HIBERNATE"), envVar("GASHO_HIBERNATE_AFTER_MINUTES")),
        .mock_home = null,
        .state_dir = state_dir,
    };
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,

    fn init() !Fixture {
        return .{
            .arena = .init(testing.allocator),
            .dir = try fs.TempDir.init(testing.io, testing.allocator, "gasho-config-"),
        };
    }

    fn deinit(f: *Fixture) void {
        f.dir.deinit();
        f.arena.deinit();
    }

    fn path(f: *Fixture, name: []const u8) ![]const u8 {
        return f.dir.join(f.arena.allocator(), name);
    }
};

fn modeOf(path: []const u8) !u32 {
    const st = try Io.Dir.cwd().statFile(testing.io, path, .{});
    return @as(u32, st.permissions.toMode()) & 0o777;
}

fn expectCredentials(want: Credentials, got: Credentials) !void {
    try testing.expectEqualStrings(want.server, got.server);
    try testing.expectEqualStrings(want.machine_id, got.machine_id);
    try testing.expectEqualStrings(want.token, got.token);
    try testing.expectEqualStrings(want.name, got.name);
}

fn testCredentials(token: []const u8) Credentials {
    return .{ .server = "http://hub:7740", .machine_id = "m1", .token = token, .name = "ubuntu" };
}

fn load(a: Allocator, file: []const u8) !Credentials {
    var why: Why = .{};
    return loadCredentials(a, testing.io, file, &why);
}

fn loadError(a: Allocator, file: []const u8) ![]const u8 {
    var why: Why = .{};
    try testing.expectError(error.Failed, loadCredentials(a, testing.io, file, &why));
    return why.text;
}

test "urls as credentials.ts" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    try testing.expectEqualStrings("ws://192.168.1.10:7740/ws/daemon", try daemonUrl(a, "http://192.168.1.10:7740", &why));
    try testing.expectEqualStrings("wss://gasho.example/ws/daemon", try daemonUrl(a, "https://gasho.example/x?y#z", &why));
    try testing.expectEqualStrings("http://host", try origin(a, "HTTP://Host:80/a", &why));
    try testing.expectEqualStrings("https://h", try origin(a, "https://h:443", &why));
    try testing.expectEqualStrings("https://h:8443", try origin(a, "https://h:8443/", &why));
    try testing.expectError(error.Failed, origin(a, "nonsense", &why));
    try testing.expectEqualStrings("Invalid URL: nonsense", why.text);
}

test "the server of a websocket is at the http url of the same host" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    try testing.expectEqualStrings("http://192.168.1.10:7742", try serverUrl(a, "ws://192.168.1.10:7742/ws/daemon", &why));
    try testing.expectEqualStrings("https://gasho.example", try serverUrl(a, "wss://gasho.example/ws/daemon", &why));
    try testing.expectError(error.Failed, serverUrl(a, "nonsense", &why));
}

test "a url is changed by itself on the same host only and from http to https but not back" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][2][]const u8{
        .{ "http://box:7740", "http://box:7740" },
        .{ "http://box:7740", "http://box:7742" },
        .{ "http://box:7740", "HTTP://Box:7742/x" },
        .{ "http://box", "http://box:7742" },
        .{ "http://box:7740", "https://box" },
        .{ "http://box:7740", "https://box:8443/" },
        .{ "https://box", "https://box:8443" },
        .{ "http://192.168.1.10:7740", "http://192.168.1.10:7742" },
        .{ "http://[fd00::1]:7740", "http://[fd00::1]:7742" },
    }) |c| {
        try testing.expectEqual(@as(?NotFollowed, null), try mayFollow(a, c[0], c[1]));
    }
    const Case = struct { []const u8, []const u8, NotFollowed };
    for ([_]Case{
        .{ "https://box", "http://box", .http },
        .{ "https://box", "http://box:7742", .http },
        .{ "http://box:7740", "http://elsewhere:7742", .other_host },
        .{ "http://box:7740", "https://box.elsewhere.test", .other_host },
        .{ "http://192.168.1.10:7740", "https://box.tail1234.ts.net", .other_host },
        .{ "http://127.0.0.1:7740", "http://localhost:7742", .other_host },
        .{ "http://[fd00::1]:7740", "http://[fd00::2]:7742", .other_host },
        .{ "https://box", "http://elsewhere", .other_host },
        .{ "http://box:7740", "http://me@box:7742", .user_name },
        .{ "http://box:7740", "https://me:word@box", .user_name },
        .{ "http://box:7740", "http://box@elsewhere", .user_name },
        .{ "http://box:7740", "http://box:7742@elsewhere", .user_name },
        .{ "http://box:7740", "ftp://box", .invalid },
        .{ "http://box:7740", "ws://box", .invalid },
        .{ "http://box:7740", "http://box:7742x", .invalid },
        .{ "http://box:7740", "http://box:+80", .invalid },
        .{ "http://box:7740", "http://", .invalid },
        .{ "http://box:7740", "box:7742", .invalid },
    }) |c| {
        try testing.expectEqual(@as(?NotFollowed, c[2]), try mayFollow(a, c[0], c[1]));
    }
}

/// A network for the tests that has the `answers` alone: a URL, its status, and where it redirects to (3xx) or its
/// body. The URLs asked are kept.
const FakeNetwork = struct {
    arena: Allocator,
    answers: []const struct { []const u8, u16, []const u8 },
    asked: *std.ArrayList([]const u8),

    fn get(n: FakeNetwork, url: []const u8, why: *Why) Error!Answer {
        try n.asked.append(n.arena, try n.arena.dupe(u8, url));
        for (n.answers) |a| {
            if (!std.mem.eql(u8, a[0], url)) continue;
            const redirect = a[1] >= 300 and a[1] < 400;
            return .{ .status = a[1], .location = if (redirect) a[2] else null, .body = if (redirect) "" else a[2] };
        }
        return why.fail(n.arena, "no such host", .{});
    }
};

const Found = struct { found: Discovery, asked: []const []const u8 };

fn discover(a: Allocator, server: []const u8, answers: []const struct { []const u8, u16, []const u8 }) !Found {
    var asked: std.ArrayList([]const u8) = .empty;
    const found = try discoverWith(a, server, FakeNetwork{ .arena = a, .answers = answers, .asked = &asked });
    return .{ .found = found, .asked = asked.items };
}

fn expectNotFollowed(found: Discovery, to: []const u8, why: NotFollowed) !void {
    try testing.expectEqualStrings(to, found.not_followed.to);
    try testing.expectEqual(why, found.not_followed.why);
}

fn expectAsked(asked: []const []const u8, want: []const []const u8) !void {
    try testing.expectEqual(want.len, asked.len);
    for (want, asked) |w, g| try testing.expectEqualStrings(w, g);
}

test "what well-known names or redirects to is not followed from https to http, to another host or with a user name" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const at = "https://box/.well-known/gasho-hub";
    const Case = struct { []const u8, []const u8, NotFollowed };
    for ([_]Case{
        .{ "{\"hub\":\"http://box:7742\"}", "http://box:7742", .http },
        .{ "{\"hub\":\"https://elsewhere\"}", "https://elsewhere", .other_host },
        .{ "{\"hub\":\"https://me:word@box\"}", "https://box", .user_name },
    }) |c| {
        const r = try discover(a, "https://box", &.{.{ at, 200, c[0] }});
        try expectNotFollowed(r.found, c[1], c[2]);
        try expectAsked(r.asked, &.{at});
    }
    // A redirect is looked at before it is followed: the URL it names is not asked.
    for ([_]Case{
        .{ "http://box/.well-known/gasho-hub", "http://box", .http },
        .{ "https://elsewhere/.well-known/gasho-hub", "https://elsewhere", .other_host },
        .{ "//elsewhere/.well-known/gasho-hub", "https://elsewhere", .other_host },
        .{ "https://me@box/x", "https://box", .user_name },
    }) |c| {
        const r = try discover(a, "https://box", &.{.{ at, 302, c[0] }});
        try expectNotFollowed(r.found, c[1], c[2]);
        try expectAsked(r.asked, &.{at});
    }
    // Also the second one.
    var r = try discover(a, "http://box:7740", &.{
        .{ "http://box:7740/.well-known/gasho-hub", 301, "https://box/a" },
        .{ "https://box/a", 307, "http://box:7742/a" },
    });
    try expectNotFollowed(r.found, "http://box:7742", .http);
    try expectAsked(r.asked, &.{ "http://box:7740/.well-known/gasho-hub", "https://box/a" });
    // What is told of it is one line of visible characters.
    r = try discover(a, "https://box", &.{.{ at, 200, "{\"hub\":\"http://else\\nwhere\\u001b[1m\"}" }});
    try expectNotFollowed(r.found, "http://else?where?[1m", .other_host);
}

test "another port of the same host and https in place of http are followed, also through redirects" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const at = "http://box:7740/.well-known/gasho-hub";
    for ([_][2][]const u8{
        .{ "{\"hub\":\"http://Box:7742/\"}", "http://box:7742" },
        .{ "{\"hub\":\"https://box:443\"}", "https://box" },
        .{ "{\"hub\":\"https://box:8443\"}", "https://box:8443" },
    }) |c| {
        const r = try discover(a, "http://box:7740", &.{.{ at, 200, c[0] }});
        try testing.expectEqualStrings(c[1], r.found.hub);
    }
    const hub = "{\"hub\":\"https://box:8443\"}";
    for ([_][2][]const u8{
        .{ "https://box/.well-known/gasho-hub", "https://box/.well-known/gasho-hub" },
        .{ "http://box:8080/hub?x=1", "http://box:8080/hub?x=1" },
        .{ "//box:8080/hub", "http://box:8080/hub" },
        .{ "/hub", "http://box:7740/hub" },
        .{ "hub.json", "http://box:7740/.well-known/hub.json" },
    }) |c| {
        const r = try discover(a, "http://box:7740", &.{ .{ at, 302, c[0] }, .{ c[1], 200, hub } });
        try testing.expectEqualStrings("https://box:8443", r.found.hub);
        try expectAsked(r.asked, &.{ at, c[1] });
    }
    // Redirects without an end, or to no http(s) URL, name no Gasho server.
    for ([_][]const u8{ "/.well-known/gasho-hub", "mailto:me", "ftp://box/" }) |location| {
        const r = try discover(a, "http://box:7740", &.{.{ at, 302, location }});
        try testing.expect(r.found == .no_answer);
    }
}

test "http is told of but for this machine and Tailscale" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        "https://gasho.example",
        "https://203.0.113.5:7742",
        "http://localhost:7742",
        "http://127.0.0.1:7742",
        "http://127.1.2.3",
        "http://[::1]:7742",
        "http://[::ffff:127.0.0.1]:7742",
        "http://100.64.0.1:7742",
        "http://100.127.255.255:7742",
        "http://[fd7a:115c:a1e0::1]:7742",
        "http://box.tail1234.ts.net:7742",
    }) |quiet| {
        try testing.expectEqual(@as(?[]const u8, null), try httpNotice(a, quiet));
    }
    for ([_][]const u8{
        "http://box:7742",
        "http://box.local:7742",
        "http://192.168.1.10:7742",
        "http://10.0.0.1",
        "http://172.16.0.1:7742",
        "http://169.254.1.1:7742",
        "http://100.128.0.1:7742",
        "http://[fd00::1]:7742",
        "http://[fe80::1]:7742",
        "http://203.0.113.5:7742",
        "http://localhost.elsewhere.test:7742",
        "http://127.0.0.1@box:7742",
    }) |told| {
        const notice = (try httpNotice(a, told)).?;
        try testing.expect(std.mem.find(u8, notice, "not encrypted") != null);
    }
}

test "http to a public IP address is registered with only when allowed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    for ([_][]const u8{
        "http://203.0.113.5:7742",
        "HTTP://203.0.113.5/x",
        "http://box@203.0.113.5:7742",
        "http://100.128.0.1:7742",
        "http://[2001:db8::1]:7742",
        "http://[::ffff:203.0.113.5]:7742",
    }) |public| {
        try testing.expectError(error.Failed, register(a, testing.io, public, "123456", "box", false, &why));
        try testing.expect(std.mem.find(u8, why.text, "--allow-http") != null);
        try mayRegister(a, public, true, &why);
    }
    for ([_][]const u8{
        "https://203.0.113.5:7742",
        "http://127.0.0.1:7742",
        "http://192.168.1.10:7742",
        "http://100.64.0.1:7742",
        "http://169.254.1.1:7742",
        "http://[::1]:7742",
        "http://[fd00::1]:7742",
        "http://[fe80::1]:7742",
        // Where a name goes can change: told of only.
        "http://gasho.example:7742",
    }) |fine| {
        try mayRegister(a, fine, false, &why);
    }
}

test "the registration is saved for this user only and read back; a missing or incomplete file says to register again" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    const file = try f.path("gasho/daemon.json");
    try testing.expect(std.mem.startsWith(u8, try loadError(a, file), try std.fmt.allocPrint(a, "{s} not found. Register this machine first", .{file})));
    try saveCredentials(a, io, file, testCredentials("secret"));
    try testing.expectEqual(@as(u32, 0o600), try modeOf(file));
    try testing.expectEqual(@as(u32, 0o700), try modeOf(try f.path("gasho")));
    try expectCredentials(testCredentials("secret"), try load(a, file));
    // Saved over a file that others could read, it is made private again.
    try fs.setMode(io, file, 0o644);
    try saveCredentials(a, io, file, testCredentials("secret2"));
    try testing.expectEqual(@as(u32, 0o600), try modeOf(file));
    try testing.expectEqualStrings("secret2", (try load(a, file)).token);

    try fs.write(io, file, "{\"server\":\"http://hub:7740\",\"machineId\":\"m1\"}", .{});
    try testing.expect(std.mem.endsWith(u8, try loadError(a, file), "is incomplete; register this machine again"));
    try fs.write(io, file, "{\"server\":\"http://hub:7740\",\"machineId\":\"m1\",\"token\":\"t\"}", .{});
    try testing.expectEqualStrings("", (try load(a, file)).name);
}

fn saveAfter(dir: []const u8) anyerror!void {
    var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
    const a = arena.allocator();
    const file = try std.fmt.allocPrint(a, "{s}/daemon.json", .{dir});
    // It must not be saved: an exit of 0 says that it failed, as it is to.
    saveCredentials(a, testing.io, file, testCredentials("after")) catch return;
    return error.Saved;
}

test "a registration that cannot be saved or is cut short leaves the one before" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    const file = try f.path("daemon.json");
    try saveCredentials(a, io, file, testCredentials("before"));
    for ([_]bool{ false, true }) |cut_short| {
        const term = try util.inChildWithLittleRoom(0, cut_short, @as([]const u8, f.dir.path), saveAfter);
        if (cut_short) {
            try testing.expectEqual(std.posix.SIG.XFSZ, term.signal);
        } else try testing.expectEqual(@as(u8, 0), term.exited);
        try expectCredentials(testCredentials("before"), try load(a, file));
        var dir = try Io.Dir.cwd().openDir(io, f.dir.path, .{ .iterate = true });
        defer dir.close(io);
        var it = dir.iterate();
        var files: usize = 0;
        while (try it.next(io)) |entry| {
            files += 1;
            // What was cut short is its owner's alone from its start.
            try testing.expectEqual(@as(u32, 0o600), try modeOf(try f.path(entry.name)));
        }
        if (!cut_short) try testing.expectEqual(@as(usize, 1), files);
    }
    try saveCredentials(a, io, file, testCredentials("after"));
    try expectCredentials(testCredentials("after"), try load(a, file));
}

test "a registration that is a link is saved in the file it links to" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    const file = try f.path("daemon.json");
    const kept = try f.path("kept.json");
    try Io.Dir.cwd().symLink(io, "kept.json", file, .{});
    // Once to a file not there yet, once over it.
    for ([_][]const u8{ "one", "two" }) |token| {
        try saveCredentials(a, io, file, testCredentials(token));
        var buffer: [256]u8 = undefined;
        _ = try Io.Dir.cwd().readLink(io, file, &buffer);
        try expectCredentials(testCredentials(token), try load(a, kept));
    }
}

test "the Gasho server's new url is kept with the same token and machine" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    const file = try f.path("gasho/daemon.json");
    var c: Credentials = .{ .server = "http://box:7740", .machine_id = "m1", .token = "secret", .name = "ubuntu" };
    try saveCredentials(a, io, file, c);
    var why: Why = .{};
    try moveServer(a, io, file, "m1", "http://box:7742", &why);
    c.server = "http://box:7742";
    const moved = try load(a, file);
    try expectCredentials(c, moved);
    try testing.expectEqual(@as(u32, 0o600), try modeOf(file));
    try testing.expectEqualStrings("ws://box:7742/ws/daemon", try daemonUrl(a, moved.server, &why));
    // Registered again meanwhile (another machine id): that registration is left alone.
    try testing.expectError(error.Failed, moveServer(a, io, file, "m0", "http://elsewhere:7742", &why));
    try testing.expectEqualStrings("http://box:7742", (try load(a, file)).server);
}

test "credentials round trip in the ts form" {
    var f = try Fixture.init();
    defer f.deinit();
    const io = testing.io;
    const a = f.arena.allocator();
    const file = try f.path("sub/daemon.json");
    const c: Credentials = .{ .server = "http://h:7740", .machine_id = "m", .token = "t", .name = "n" };
    try saveCredentials(a, io, file, c);
    try testing.expectEqualStrings(
        "{\n  \"server\": \"http://h:7740\",\n  \"machineId\": \"m\",\n  \"token\": \"t\",\n  \"name\": \"n\"\n}\n",
        try fs.readText(a, io, file),
    );
    try testing.expectEqual(@as(u32, 0o600), try modeOf(file));
    try expectCredentials(c, try load(a, file));
    try fs.write(io, file, "{\"server\":\"s\",\"machineId\":\"m\",\"token\":\"t\"}", .{});
    try testing.expectEqualStrings("", (try load(a, file)).name);
    try fs.write(io, file, "{\"server\":\"s\",\"machineId\":\"m\"}", .{});
    try testing.expect(std.mem.find(u8, try loadError(a, file), "incomplete") != null);
}

extern "c" fn setenv(name: [*:0]const u8, value: [*:0]const u8, overwrite: c_int) c_int;

/// Sets variables for a test and puts back what was there.
const Env = struct {
    before: [16]struct { [:0]const u8, ?[:0]const u8 } = undefined,
    n: usize = 0,

    fn set(e: *Env, a: Allocator, name: [:0]const u8, value: ?[:0]const u8) !void {
        const old: ?[:0]const u8 = if (util.getenv(name)) |v| try a.dupeSentinel(u8, v, 0) else null;
        e.before[e.n] = .{ name, old };
        e.n += 1;
        put(name, value);
    }

    fn put(name: [:0]const u8, value: ?[:0]const u8) void {
        if (value) |v| _ = setenv(name, v, 1) else _ = unsetenv(name);
    }

    fn restore(e: *Env) void {
        for (e.before[0..e.n]) |b| put(b[0], b[1]);
    }
};

test "the config is read from the environment" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var env: Env = .{};
    defer env.restore();
    try env.set(a, "GASHO_DAEMON_CONFIG", "/nowhere/state/daemon.json");
    try env.set(a, "HOME", "/nowhere/home");
    for ([_][:0]const u8{ "GASHO_HUB_URL", "XDG_DATA_HOME", "XDG_CACHE_HOME", "GASHO_CLAUDE_TMPDIR", "GASHO_HIBERNATE", "GASHO_HIBERNATE_AFTER_MINUTES" }) |name| {
        try env.set(a, name, null);
    }
    try env.set(a, "GASHO_HOOK_PORT", " 8000 ");
    try env.set(a, "GASHO_CODEX_BIN", "");
    try env.set(a, "GASHO_PLUGINS", "none");

    var why: Why = .{};
    const cfg = try loadConfig(a, testCredentials("t"), &why);
    try testing.expectEqualStrings("ws://hub:7740/ws/daemon", cfg.hub_url);
    try testing.expectEqualStrings("http://hub:7740", cfg.server.?);
    try testing.expectEqualStrings("/nowhere/state", cfg.state_dir);
    try testing.expectEqual(@as(u16, 8000), cfg.hook_port);
    try testing.expectEqualStrings("codex", cfg.codex_bin);
    try testing.expect(!cfg.run_plugins);
    try testing.expectEqualStrings("/nowhere/home/.local/share/gasho/reactions", cfg.reactions_dir);
    try testing.expectEqualStrings("/nowhere/home/.cache/gasho/daemon-plugins", cfg.plugin_cache_dir);
    try testing.expectStringStartsWith(cfg.claude_tmp_dir, "/nowhere/home/.cache/gasho/claude-tmp/");
    try testing.expectEqual(@as(?i64, 90 * 60_000), cfg.hibernate_after_ms);
    try testing.expectEqualStrings("/nowhere/state/reactions", try cfg.oldReactionsDir(a));

    try env.set(a, "GASHO_HOOK_PORT", "x");
    try testing.expectError(error.Failed, loadConfig(a, testCredentials("t"), &why));
    try testing.expectEqualStrings("GASHO_HOOK_PORT is not a port: x", why.text);

    try env.set(a, "GASHO_CODE", "123");
    try testing.expectEqualStrings("123", (try takeCode(a)).?);
    try testing.expectEqual(@as(?[]const u8, null), try takeCode(a));
}

/// Answers one request with `reply` (a whole response).
fn answerOnce(io: Io, listener: *Io.net.Server, reply: []const u8) !void {
    const stream = try listener.accept(io);
    defer stream.close(io);
    var in_buffer: [4096]u8 = undefined;
    var out_buffer: [1024]u8 = undefined;
    var in = stream.reader(io, &in_buffer);
    var out = stream.writer(io, &out_buffer);
    var server: std.http.Server = .init(&in.interface, &out.interface);
    var req = try server.receiveHead();
    // The body is read before the answer, so that the close does not reset the connection.
    if (req.head.content_length) |len| if (len > 0) {
        var body_buffer: [256]u8 = undefined;
        _ = try req.readerExpectNone(&body_buffer).discardRemaining();
    };
    try out.interface.writeAll(reply);
    try out.interface.flush();
}

test "register and discover over a socket" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    const url = try std.fmt.allocPrint(a, "http://127.0.0.1:{d}", .{listener.socket.address.getPort()});
    var why: Why = .{};

    var serving = try io.concurrent(answerOnce, .{ io, &listener, "HTTP/1.1 200 OK\r\ncontent-length: 42\r\n\r\n{\"deviceId\":\"d1\",\"name\":\"\",\"token\":\"tok\"}\n" });
    const c = try register(a, io, url, "123456", "box", false, &why);
    try serving.await(io);
    try expectCredentials(.{ .server = url, .machine_id = "d1", .token = "tok", .name = "box" }, c);

    serving = try io.concurrent(answerOnce, .{ io, &listener, "HTTP/1.1 400 Bad Request\r\ncontent-length: 16\r\n\r\n{\"error\":\"nope\"}" });
    try testing.expectError(error.Failed, register(a, io, url, "1", "box", false, &why));
    try serving.await(io);
    try testing.expectEqualStrings("registration failed (400): nope", why.text);

    serving = try io.concurrent(answerOnce, .{ io, &listener, "HTTP/1.1 302 Found\r\nlocation: https://elsewhere/x\r\ncontent-length: 0\r\n\r\n" });
    const found = try discoverHub(a, io, url);
    try serving.await(io);
    try expectNotFollowed(found, "https://elsewhere", .other_host);
}
